//! Plays one clip through capture and vision and keeps what came out.
use anyhow::{Context, Result, ensure};
use cctv_capture::replay::{self, Pace, Replay, TimestampReader};
use cctv_core::{
    Config, Direction, NormRect, SegmentClosed, VisionEvent,
    config::{BootConfig, Database, EncoderKind, Models, RecordingMode, Server, Settings},
};
use cctv_vision::{Engine, geom::Rect, offline::Stepper};
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{
    manifest::Clip,
    truth::{self, Truth},
};

pub struct Options {
    pub footage: PathBuf,
    pub models: PathBuf,
    pub out: PathBuf,
    pub real_time: bool,
    pub threads: usize,
    pub software: bool,
    /// Keep the recordings and the face crops for a closer look.
    pub keep: bool,
    /// Person boxes of earlier runs with the same model.
    pub cache: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Seen {
    pub frame: u64,
    pub body: NormRect,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Face {
    pub embedding: Vec<f32>,
    pub quality: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    pub id: u64,
    pub seen: Vec<Seen>,
    /// Went into the log. Otherwise it was dismissed as no person.
    pub logged: bool,
    pub direction: Direction,
    pub start_s: f64,
    pub end_s: f64,
    pub faces: Vec<Face>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Stamps {
    pub checked: u32,
    pub wrong: u32,
    /// Lowest agreement of a picture with the timestamp it should carry.
    pub weakest: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Load {
    /// Median and 95th percentile of a step, in milliseconds.
    pub step_ms: [f32; 2],
    pub persons_ms: [f32; 2],
    pub faces_ms: [f32; 2],
    pub rest_ms: [f32; 2],
    pub steps: usize,
    pub wall_s: f64,
    /// Of this process and its encoder, in cores. Only from single runs.
    pub cores: Option<f64>,
    pub dropped: u64,
    pub encoder: String,
    pub peak_rss_mb: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outcome {
    pub clip: Clip,
    pub seconds: f64,
    pub truth: Truth,
    pub tracks: Vec<Track>,
    /// Frames that were analysed.
    pub steps: Vec<u64>,
    /// Seconds between which motion was reported.
    pub motion: Vec<[f64; 2]>,
    /// Seconds covered by recording files.
    pub recorded: Vec<[f64; 2]>,
    pub stamps: Stamps,
    pub load: Load,
}

/// A fixed day, in summer time and across no change of it.
pub fn start_time() -> DateTime<Utc> {
    Utc.timestamp_millis_opt(1_780_000_000_250)
        .single()
        .unwrap_or_default()
}

pub fn config(clip: &Clip, o: &Options, data: &Path) -> Result<Config> {
    let boot = BootConfig {
        database: Database {
            url: "postgresql:///unused".into(),
        },
        models: Models {
            dir: o.models.clone(),
        },
        key_file: "/unused".into(),
        storage_roots: vec![],
        server: Server::default(),
        ffmpeg: "ffmpeg".into(),
    };
    let mut s = Settings::default();
    s.camera.device = Some("/dev/null".into());
    s.camera.name = "TEST".into();
    (s.camera.width, s.camera.height, s.camera.fps) = (clip.size[0], clip.size[1], clip.fps);
    s.camera.timezone = Some(chrono_tz::Asia::Seoul);
    s.camera.door = clip.door_rect();
    s.storage.data_dir = Some(data.to_owned());
    s.recording.mode = RecordingMode::Motion;
    s.vision.threads = o.threads;
    if o.software {
        s.video.encoder = EncoderKind::Software;
    }
    Config::assemble(&boot, &s).context("incomplete settings")
}

#[derive(Default)]
struct Notes {
    tracks: HashMap<u64, Vec<Seen>>,
    passages: HashMap<u64, (Direction, DateTime<Utc>, DateTime<Utc>)>,
    steps: Vec<u64>,
    spent: Vec<[f32; 4]>,
    motion: Vec<[f64; 2]>,
    active: bool,
    last_s: f64,
}

impl Notes {
    fn events(&mut self, events: Vec<VisionEvent>) {
        for e in events {
            match e {
                VisionEvent::Tracks(u) => {
                    for t in u.tracks {
                        if let Some(body) = t.body {
                            self.tracks.entry(t.track_id).or_default().push(Seen {
                                frame: u.seq - 1,
                                body,
                            });
                        }
                    }
                }
                VisionEvent::Passage(p) => {
                    self.passages
                        .insert(p.track_id, (p.direction, p.started_at, p.ended_at));
                }
            }
        }
    }
    fn motion(&mut self, s: f64, active: bool) {
        self.last_s = s;
        if active != self.active {
            self.active = active;
            match (active, self.motion.last_mut()) {
                (true, _) => self.motion.push([s, s]),
                (false, Some(m)) => m[1] = s,
                _ => {}
            }
        }
    }
}

pub async fn clip(clip: &Clip, engine: Arc<Engine>, o: &Options) -> Result<Outcome> {
    let truth = truth::load(clip, &o.footage)?;
    let name = clip.id.replace('/', "_");
    let data = o.out.join("data").join(&name);
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data)?;
    let cfg = config(clip, o, &data)?;
    let start_at = start_time();
    let since = move |t: DateTime<Utc>| (t - start_at).num_microseconds().unwrap_or(0) as f64 / 1e6;

    let gallery = cctv_core::Gallery::default();
    let cache_file = o.cache.as_ref().map(|c| c.join(format!("{name}.json")));
    let notes = Arc::new(Mutex::new(Notes::default()));
    let mut input: Vec<std::ffi::OsString> = vec![];
    if let Some(n) = clip.repeat.filter(|n| *n > 1) {
        input.extend(["-stream_loop".into(), (n - 1).to_string().into()]);
    }
    input.extend(["-i".into(), o.footage.join(&clip.file).into()]);
    let stepper = Arc::new(Mutex::new(Stepper::new(
        engine.clone(),
        &cfg,
        gallery.clone(),
    )));
    if let Some(f) = cache_file.as_ref().filter(|f| f.exists())
        && let Some(p) = lock(&stepper)?.pipeline.probe.as_mut()
    {
        let rows: Vec<(u64, Vec<[f32; 5]>)> = serde_json::from_slice(&std::fs::read(f)?)?;
        let rect = |v: [f32; 5]| (Rect::new(v[0], v[1], v[2], v[3]), v[4]);
        p.persons = rows
            .into_iter()
            .map(|(n, v)| (n, v.into_iter().map(rect).collect()))
            .collect();
    }
    let on_frame: replay::OnFrame = {
        let (notes, stepper, real) = (notes.clone(), stepper.clone(), o.real_time);
        Box::new(move |frame, motion| {
            let (Ok(mut n), Ok(mut s)) = (notes.lock(), stepper.lock()) else {
                return;
            };
            n.motion(since(frame.captured_at), motion.active);
            if real {
                return;
            }
            let t = Instant::now();
            if let Some(events) = s.offer(frame, motion) {
                let spent = s
                    .pipeline
                    .probe
                    .as_ref()
                    .map(|p| p.spent)
                    .unwrap_or_default();
                n.spent.push([
                    t.elapsed().as_secs_f32() * 1e3,
                    spent[0],
                    spent[1],
                    spent[2],
                ]);
                n.steps.push(frame.seq - 1);
                n.events(events);
            }
        })
    };
    let lose = clip
        .lose_every
        .map(|k| Box::new(move |n: u64| n % k == k - 1) as Box<dyn FnMut(u64) -> bool + Send>);
    let replay = Replay {
        input,
        filter: clip.filter.clone(),
        pace: if o.real_time {
            Pace::RealTime
        } else {
            Pace::Fast
        },
        start_at,
        clock_steps: vec![],
        lose,
        on_frame: Some(on_frame),
    };

    let (seg_tx, mut seg_rx) = mpsc::channel::<SegmentClosed>(256);
    let cancel = CancellationToken::new();
    let (began, cpu) = (Instant::now(), cpu_seconds());
    let handle = replay::start(&cfg, replay, seg_tx, cancel.clone())?;
    let stats = handle.stats.clone();
    let mut vision = None;
    if o.real_time {
        // The very worker the server runs, on live channels.
        let (tx, mut rx) = mpsc::channel(256);
        let stop = CancellationToken::new();
        let task = cctv_vision::start(
            engine,
            &cfg,
            handle.frames.clone(),
            handle.motion.clone(),
            gallery,
            tx,
            stop.clone(),
        );
        let notes = notes.clone();
        let listen = tokio::spawn(async move {
            while let Some(e) = rx.recv().await {
                if let Ok(mut n) = notes.lock() {
                    if let VisionEvent::Tracks(u) = &e {
                        n.steps.push(u.seq - 1);
                        // How old the picture is when its boxes are out.
                        let late = n.last_s - since(u.captured_at);
                        n.spent.push([late as f32 * 1e3, 0.0, 0.0, 0.0]);
                    }
                    n.events(vec![e]);
                }
            }
        });
        vision = Some((stop, task, listen));
    }
    handle.join().await;
    let encoder = stats.borrow().encoder.clone();
    let dropped = stats.borrow().dropped;
    if let Some((stop, task, listen)) = vision {
        stop.cancel();
        task.await?;
        listen.await?;
    }
    let wall_s = began.elapsed().as_secs_f64();
    let cores = o.real_time.then(|| (cpu_seconds() - cpu) / wall_s);
    let mut segments = vec![];
    while let Some(s) = seg_rx.recv().await {
        segments.push(s);
    }

    let mut n = std::mem::take(&mut *lock(&notes)?);
    let mut s = lock(&stepper)?;
    if !o.real_time {
        let last = s.finish();
        n.events(last);
    }
    let seconds = n.last_s;
    ensure!(seconds > 0.0, "no pictures came out of {}", clip.file);
    n.motion(seconds, false);
    let mut finished: HashMap<u64, (bool, Vec<Face>)> = HashMap::new();
    if let Some(p) = &mut s.pipeline.probe {
        if let Some(f) = cache_file.filter(|f| !f.exists() && !o.real_time) {
            std::fs::create_dir_all(f.parent().context("cache")?)?;
            let mut rows: Vec<(u64, Vec<[f32; 5]>)> = p
                .persons
                .iter()
                .map(|(n, v)| {
                    (
                        *n,
                        v.iter().map(|(r, s)| [r.x, r.y, r.w, r.h, *s]).collect(),
                    )
                })
                .collect();
            rows.sort_by_key(|r| r.0);
            std::fs::write(f, serde_json::to_vec(&rows)?)?;
        }
        for f in p.finished.drain(..) {
            if o.keep {
                keep_crops(&o.out.join("crops").join(&name), f.track_id, &f.faces.items)?;
            }
            let faces = f
                .faces
                .items
                .iter()
                .map(|x| Face {
                    embedding: x.embedding.to_vec(),
                    quality: x.quality,
                })
                .collect();
            finished.insert(f.track_id, (f.real, faces));
        }
    }
    let mut ids: Vec<u64> = n.tracks.keys().chain(n.passages.keys()).copied().collect();
    ids.sort_unstable();
    ids.dedup();
    let tracks = ids
        .into_iter()
        .map(|id| {
            let seen = n.tracks.remove(&id).unwrap_or_default();
            let passage = n.passages.get(&id);
            let ends = |f: Option<&Seen>| f.map_or(0.0, |s| s.frame as f64 / f64::from(clip.fps));
            Track {
                id,
                logged: passage.is_some(),
                direction: passage.map_or(Direction::Unknown, |p| p.0),
                start_s: passage.map_or(ends(seen.first()), |p| since(p.1)),
                end_s: passage.map_or(ends(seen.last()), |p| since(p.2)),
                faces: finished.remove(&id).map(|f| f.1).unwrap_or_default(),
                seen,
            }
        })
        .collect();
    let stamps = check_stamps(&cfg, &segments, start_at)?;
    let recorded = segments
        .iter()
        .map(|s| [since(s.started_at), since(s.ended_at)])
        .collect();
    if !o.keep {
        let _ = std::fs::remove_dir_all(&data);
    }
    let two = |k: usize| {
        let mut v: Vec<f32> = n.spent.iter().map(|s| s[k]).collect();
        v.sort_by(f32::total_cmp);
        if v.is_empty() {
            [0.0; 2]
        } else {
            [v[v.len() / 2], v[v.len() * 95 / 100]]
        }
    };
    let load = Load {
        step_ms: two(0),
        persons_ms: two(1),
        faces_ms: two(2),
        rest_ms: two(3),
        steps: n.steps.len(),
        wall_s,
        cores,
        dropped,
        encoder,
        peak_rss_mb: peak_rss_mb(),
    };
    Ok(Outcome {
        clip: clip.clone(),
        seconds,
        truth,
        tracks,
        steps: n.steps,
        motion: n.motion,
        recorded,
        stamps,
        load,
    })
}

fn lock<T>(m: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>> {
    m.lock()
        .map_err(|_| anyhow::anyhow!("an earlier step panicked"))
}

/// Raw 112x112 BGR faces one after another, best kept order.
fn keep_crops(dir: &Path, track: u64, faces: &[cctv_vision::identity::Observation]) -> Result<()> {
    if faces.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(dir)?;
    let all: Vec<u8> = faces
        .iter()
        .flat_map(|f| f.aligned.data.iter().copied())
        .collect();
    std::fs::write(dir.join(format!("{track}.bgr")), all)?;
    Ok(())
}

/// Reads the burned-in time of recorded frames and compares it with their
/// place in the file: about one frame per second.
fn check_stamps(cfg: &Config, segments: &[SegmentClosed], start: DateTime<Utc>) -> Result<Stamps> {
    let (w, h, fps) = (
        cfg.camera.width as usize,
        cfg.camera.height as usize,
        i64::from(cfg.camera.fps),
    );
    let mut reader = TimestampReader::new(cfg)?;
    let mut stamps = Stamps {
        weakest: 1.0,
        ..Default::default()
    };
    let every = fps.unsigned_abs() as usize + 1;
    for s in segments {
        let out = Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "packet=pts_time",
                "-of",
                "csv=p=0",
            ])
            .arg(&s.path)
            .output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut times: Vec<f64> = text
            .lines()
            .filter_map(|l| l.trim_end_matches(',').parse().ok())
            .collect();
        times.sort_by(f64::total_cmp);
        let mut child = Command::new("ffmpeg")
            .args(["-nostdin", "-loglevel", "error", "-i"])
            .arg(&s.path)
            .args([
                "-vf",
                &format!("select=not(mod(n\\,{every})),format=nv12"),
                "-fps_mode",
                "passthrough",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdout(Stdio::piped())
            .spawn()?;
        let mut pixels = child.stdout.take().context("no stdout")?;
        let mut picture = vec![0; w * h * 3 / 2];
        for t in times.iter().step_by(every) {
            pixels
                .read_exact(&mut picture)
                .with_context(|| format!("decoding {}", s.path.display()))?;
            let at = s.started_at + chrono::TimeDelta::microseconds((t * 1e6).round() as i64);
            let us = (at - start).num_microseconds().unwrap_or(0);
            let n = (us * fps + 500_000).div_euclid(1_000_000);
            // As capture computes it: whole microseconds since the start.
            let candidate = |k: i64| {
                let us = (n + k) * 1_000_000 / fps;
                (
                    start + chrono::TimeDelta::microseconds(us),
                    (n + k + 1).unsigned_abs(),
                )
            };
            let candidates: Vec<_> = (-2..=2).filter(|k| n + k >= 0).map(candidate).collect();
            let right = candidates
                .iter()
                .position(|c| c.1 == (n + 1).unsigned_abs());
            let best = reader.best(&picture[..w * h], &candidates)?;
            stamps.checked += 1;
            if best.map(|b| b.0) != right {
                stamps.wrong += 1;
            }
            stamps.weakest = stamps.weakest.min(best.map_or(0.0, |b| b.1));
        }
        drop(pixels);
        ensure!(
            child.wait()?.success(),
            "ffmpeg cannot decode {}",
            s.path.display()
        );
    }
    Ok(stamps)
}

/// User and system time of this process and its finished children.
pub fn cpu_seconds() -> f64 {
    let of = |who| {
        // SAFETY: `u` is a valid out pointer of the right type.
        let u = unsafe {
            let mut u: libc::rusage = std::mem::zeroed();
            libc::getrusage(who, &mut u);
            u
        };
        let t = |v: libc::timeval| v.tv_sec as f64 + v.tv_usec as f64 / 1e6;
        t(u.ru_utime) + t(u.ru_stime)
    };
    of(libc::RUSAGE_SELF) + of(libc::RUSAGE_CHILDREN)
}

pub fn peak_rss_mb() -> u64 {
    status("VmHWM:")
}

pub fn status(field: &str) -> u64 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let kb = text.lines().find_map(|l| {
        l.strip_prefix(field)?
            .trim()
            .trim_end_matches(" kB")
            .parse::<u64>()
            .ok()
    });
    kb.unwrap_or(0) / 1024
}

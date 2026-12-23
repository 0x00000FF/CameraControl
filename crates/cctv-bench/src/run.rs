//! Plays one clip through capture and vision and keeps what came out.
use anyhow::{Context, Result, ensure};
use cctv_capture::replay::{self, Pace, Replay, TimestampReader};
use cctv_core::{
    Config, Direction, GalleryEntry, NormRect, SegmentClosed, TrackUpdate, VisionEvent,
    config::{BootConfig, Database, EncoderKind, Models, RecordingMode, Server, Settings},
};
use cctv_vision::{Engine, offline::Stepper};
use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};
use tokio::sync::{mpsc, watch};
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
    /// Analysis rate, if not the default.
    pub fps: Option<u32>,
    /// Keep the recordings and the face crops for a closer look.
    pub keep: bool,
    /// Known people, for real-time runs.
    pub gallery: Vec<GalleryEntry>,
    /// Only for `again`, see `Stepper::jitter`.
    pub jitter: u64,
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
    #[serde(default)]
    pub at: Option<f64>,
    /// It looked like none of the others of its track.
    #[serde(default)]
    pub other: bool,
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
    /// From the arrival of a decoded frame to its boxes leaving vision, in
    /// milliseconds, with the number of people in view. Real time only.
    #[serde(default)]
    pub boxes: Vec<(f32, u32)>,
    /// From the arrival of the first frame in which a person's face is large
    /// enough for a name to that name leaving vision.
    #[serde(default)]
    pub names: Vec<f32>,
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
    s.vision.fps = o.fps.unwrap_or(s.vision.fps);
    if o.software {
        s.video.encoder = EncoderKind::Software;
    }
    Config::assemble(&boot, &s).context("incomplete settings")
}

/// What the server does with it: capture keeps recording.
fn follow(events: &[VisionEvent], capture: Option<&watch::Sender<u64>>) {
    for e in events {
        if let (VisionEvent::Following(seq), Some(c)) = (e, capture) {
            c.send_replace(*seq);
        }
    }
}

#[derive(Default)]
pub struct Notes {
    tracks: HashMap<u64, Vec<Seen>>,
    passages: HashMap<u64, (Direction, DateTime<Utc>, DateTime<Utc>)>,
    pub steps: Vec<u64>,
    spent: Vec<[f32; 4]>,
    motion: Vec<[f64; 2]>,
    active: bool,
    last_s: f64,
    boxes: Vec<(f32, u32)>,
    names: Vec<f32>,
    faced: HashMap<u64, Instant>,
    named: HashSet<u64>,
}

impl Notes {
    /// Times one event of a real-time run.
    fn live(&mut self, u: &TrackUpdate, usable: f32, arrived: &Mutex<HashMap<u64, Instant>>) {
        let Ok(arrived) = arrived.lock() else { return };
        let Some(at) = arrived.get(&u.seq) else {
            return;
        };
        let late = |t: &Instant| t.elapsed().as_secs_f32() * 1e3;
        // Boxes go out before faces are looked for, so the faces shown with
        // them are from the look before.
        let mut faced = *at;
        // A second event for the same frame only brings names.
        if self.steps.last() != Some(&(u.seq - 1)) {
            if let Some(t) = self.steps.last().and_then(|s| arrived.get(&(s + 1))) {
                faced = *t;
            }
            self.steps.push(u.seq - 1);
            if !u.tracks.is_empty() {
                self.boxes.push((late(at), u.tracks.len() as u32));
            }
        }
        for t in &u.tracks {
            let large = t.face.is_some_and(|f| f.h >= usable);
            if large || t.person_id.is_some() {
                self.faced.entry(t.track_id).or_insert(faced);
            }
            if t.person_id.is_some() && self.named.insert(t.track_id) {
                self.names.push(late(&self.faced[&t.track_id]));
            }
        }
    }
    pub fn events(&mut self, events: Vec<VisionEvent>) {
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
                VisionEvent::Following(_) => {}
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
    gallery.store(Arc::new(o.gallery.clone()));
    // Smallest face the product takes, as a part of the height.
    let usable = cfg.vision.min_face_px as f32 / clip.size[1] as f32;
    let arrived = Arc::new(Mutex::new(HashMap::<u64, Instant>::new()));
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
    // Known once capture runs.
    let followed = Arc::new(OnceLock::<watch::Sender<u64>>::new());
    let on_frame: replay::OnFrame = {
        let followed = followed.clone();
        let (notes, stepper, real) = (notes.clone(), stepper.clone(), o.real_time);
        let arrived = arrived.clone();
        Box::new(move |frame, motion| {
            if real && let Ok(mut a) = arrived.lock() {
                a.insert(frame.seq, Instant::now());
            }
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
                follow(&events, followed.get());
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
    let _ = followed.set(handle.followed.clone());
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
                follow(std::slice::from_ref(&e), followed.get());
                if let Ok(mut n) = notes.lock() {
                    if let VisionEvent::Tracks(u) = &e {
                        n.live(u, usable, &arrived);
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
    if o.keep
        && let Some(p) = &s.pipeline.probe
    {
        for f in &p.finished {
            keep_crops(&o.out.join("crops").join(&name), f.track_id, &f.faces.items)?;
        }
    }
    let mut faces = faces_of(&mut s, &mut n);
    let tracks = tracks(&mut n, &mut faces, clip);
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
        boxes: std::mem::take(&mut n.boxes),
        names: std::mem::take(&mut n.names),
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

/// The faces of every track that ended.
pub fn faces_of(s: &mut Stepper, n: &mut Notes) -> HashMap<u64, Vec<Face>> {
    let finished: Vec<_> = s
        .pipeline
        .probe
        .iter_mut()
        .flat_map(|p| p.finished.drain(..))
        .collect();
    for f in &finished {
        // What was joined counts for the passage, or two people joined by
        // mistake would look like one found and one missed.
        for part in &f.parts {
            let seen = n.tracks.remove(part).unwrap_or_default();
            n.tracks.entry(f.track_id).or_default().extend(seen);
        }
        if !f.parts.is_empty()
            && let Some(seen) = n.tracks.get_mut(&f.track_id)
        {
            seen.sort_by_key(|s| s.frame);
        }
    }
    finished
        .into_iter()
        .map(|f| {
            let face = |x: &cctv_vision::identity::Observation| Face {
                embedding: x.embedding.to_vec(),
                quality: x.quality,
                at: Some(x.at),
                other: false,
            };
            let other = |x: &(f64, cctv_core::Embedding)| Face {
                embedding: x.1.to_vec(),
                quality: 0.0,
                at: Some(x.0),
                other: true,
            };
            let own = f.faces.items.iter().map(face);
            let all = own.chain(f.faces.others.iter().map(other)).collect();
            (f.track_id, all)
        })
        .collect()
}

pub fn tracks(n: &mut Notes, faces: &mut HashMap<u64, Vec<Face>>, clip: &Clip) -> Vec<Track> {
    let start_at = start_time();
    let since = |t: DateTime<Utc>| (t - start_at).num_microseconds().unwrap_or(0) as f64 / 1e6;
    let mut ids: Vec<u64> = n.tracks.keys().chain(n.passages.keys()).copied().collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter()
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
                faces: faces.remove(&id).unwrap_or_default(),
                seen,
            }
        })
        .collect()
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

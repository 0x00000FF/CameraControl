//! Synthetic camera and recognition. Everything follows from the clock, so
//! footage, boxes and passages agree: in every cycle one person crosses the
//! picture, and now and then the camera fails for a while.
use super::{
    devices::{Capture, Devices, Frames, Recognizer},
    evidence::{Attest, FakeAttest},
};
use anyhow::{Context, Result, bail, ensure};
use bytes::{Bytes, BytesMut};
use cctv_capture::{CameraFormat, CameraInfo, EncoderInfo};
use cctv_core::{
    CaptureStats, Config, Direction, EMBEDDING_DIM, Embedding, FaceSample, Frame, Gallery,
    LiveChunk, LiveFeed, MotionState, NormRect, Passage, SegmentClosed, TrackBox, TrackUpdate,
    VisionEvent,
    config::{BootConfig, EncoderKind, RecordingMode, VideoCodec},
};
use chrono::{DateTime, Duration as Span, Utc};
use image::{Rgb, RgbImage};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::{broadcast, mpsc, watch},
    task::JoinHandle,
    time::{interval, sleep},
};
use tokio_util::sync::CancellationToken;

/// Works.
pub const CAMERA: &str = "/dev/fake-camera";
/// Is listed, but never delivers a picture.
pub const DEAD_CAMERA: &str = "/dev/fake-camera-dead";

const COLORS: [[u8; 3]; 6] = [
    [220, 60, 60],
    [60, 160, 70],
    [60, 90, 220],
    [220, 180, 40],
    [170, 70, 190],
    [40, 180, 190],
];
/// Has their back to the camera.
const FACELESS: usize = 5;
/// Seconds from start to end of the walk through the picture.
const WALK: std::ops::Range<f64> = 8.0..16.0;

pub struct Fake {
    /// Seconds between visits, at least 20.
    pub cycle: i64,
    /// Every so many seconds the camera fails for the last 15 of them.
    pub outage_every: i64,
    pub attest: Arc<FakeAttest>,
    controls: Mutex<BTreeMap<String, i64>>,
}

impl Default for Fake {
    fn default() -> Self {
        let env = |k: &str, d: i64| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(d)
        };
        Self::new(
            env("FAKE_CYCLE_SECONDS", 40),
            env("FAKE_OUTAGE_EVERY_SECONDS", 300),
        )
    }
}

#[derive(Clone, Copy)]
struct Clock {
    cycle: i64,
    outage_every: i64,
}

#[derive(Clone, Copy)]
struct Visit {
    no: i64,
    /// 0 to 1.
    progress: f64,
    entering: bool,
    who: usize,
}

impl Clock {
    fn is_down(&self, t: DateTime<Utc>) -> bool {
        self.outage_every > 0
            && t.timestamp().rem_euclid(self.outage_every) >= self.outage_every - 15
    }
    fn visit(&self, t: DateTime<Utc>) -> Option<Visit> {
        let ms = t.timestamp_millis();
        let no = ms.div_euclid(self.cycle * 1000);
        let at = ms.rem_euclid(self.cycle * 1000) as f64 / 1000.0;
        WALK.contains(&at).then(|| Visit {
            no,
            progress: (at - WALK.start) / (WALK.end - WALK.start),
            entering: no % 2 == 0,
            who: (no / 2).rem_euclid(COLORS.len() as i64) as usize,
        })
    }
}

const BODY: (f64, f64, f64) = (0.14, 0.62, 0.3);
impl Visit {
    /// Left to right means in.
    fn body(&self) -> NormRect {
        let p = if self.entering {
            self.progress
        } else {
            1.0 - self.progress
        };
        NormRect {
            x: (p * (1.0 - BODY.0)) as f32,
            y: BODY.2 as f32,
            w: BODY.0 as f32,
            h: BODY.1 as f32,
        }
    }
    fn face(&self) -> Option<NormRect> {
        let b = self.body();
        (self.who != FACELESS).then_some(NormRect {
            x: b.x + b.w * 0.25,
            y: b.y + 0.02,
            w: b.w * 0.5,
            h: 0.16,
        })
    }
}

/// Vectors of different people are orthogonal.
fn embedding(who: usize) -> Embedding {
    let mut e = [0.0; EMBEDDING_DIM];
    e[who * 3] = 0.8;
    e[who * 3 + 1] = 0.6;
    e
}

/// A picture of the scene.
fn draw(w: u32, h: u32, v: Option<Visit>) -> RgbImage {
    let mut img = RgbImage::from_fn(w, h, |x, y| {
        let door = x * 10 > w * 8 && y * 10 > h * 2;
        if door {
            Rgb([120, 90, 60])
        } else {
            Rgb([90 + (x * 60 / w) as u8, 100 + (y * 50 / h) as u8, 120])
        }
    });
    let mut fill = |r: NormRect, c: [u8; 3]| {
        let at = |v: f32, n: u32| ((v * n as f32) as u32).min(n);
        for y in at(r.y, h)..at(r.y + r.h, h) {
            for x in at(r.x, w)..at(r.x + r.w, w) {
                img.put_pixel(x, y, Rgb(c));
            }
        }
    };
    if let Some(v) = v {
        fill(v.body(), COLORS[v.who]);
        if let Some(f) = v.face() {
            fill(f, [235, 200, 170]);
        }
    }
    img
}

fn nv12(img: &RgbImage) -> Vec<u8> {
    let (w, h) = img.dimensions();
    let yuv = |p: &Rgb<u8>| {
        let [r, g, b] = p.0.map(f32::from);
        [
            16.0 + 0.257 * r + 0.504 * g + 0.098 * b,
            128.0 - 0.148 * r - 0.291 * g + 0.439 * b,
            128.0 + 0.439 * r - 0.368 * g - 0.071 * b,
        ]
        .map(|v| v as u8)
    };
    let mut out: Vec<u8> = img.pixels().map(|p| yuv(p)[0]).collect();
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            out.extend(&yuv(img.get_pixel(x, y))[1..]);
        }
    }
    out
}

impl Fake {
    pub fn new(cycle: i64, outage_every: i64) -> Self {
        let controls = BTreeMap::from([
            ("brightness".into(), 128),
            ("white_balance_automatic".into(), 1),
        ]);
        Self {
            cycle: cycle.max(20),
            outage_every,
            attest: Default::default(),
            controls: Mutex::new(controls),
        }
    }
    fn clock(&self) -> Clock {
        Clock {
            cycle: self.cycle,
            outage_every: self.outage_every,
        }
    }
}

impl Devices for Fake {
    fn start_capture(
        &self,
        cfg: &Config,
        segments: mpsc::Sender<SegmentClosed>,
        cancel: CancellationToken,
    ) -> Result<Capture> {
        let device = cfg.camera.device.to_str().unwrap_or_default();
        ensure!(
            device.starts_with("/dev/fake-camera"),
            "{device}: no such camera"
        );
        let (frames, frames_rx) = watch::channel(None);
        let (motion, motion_rx) = watch::channel(MotionState::default());
        let (stats, stats_rx) = watch::channel(CaptureStats {
            encoder: "fake".into(),
            ..Default::default()
        });
        let (init, init_rx) = watch::channel(None);
        let (followed, followed_rx) = watch::channel(0);
        let chunks = broadcast::channel(512).0;
        let live = LiveFeed {
            init: init_rx,
            chunks: chunks.clone(),
        };
        let out = Outputs {
            frames,
            motion,
            stats,
            followed: followed_rx,
            init,
            chunks,
            segments,
        };
        let (clock, cfg, dead) = (self.clock(), cfg.clone(), device == DEAD_CAMERA);
        let task = tokio::spawn(async move {
            if dead {
                return cancel.cancelled().await;
            }
            while !cancel.is_cancelled() {
                if !clock.is_down(Utc::now())
                    && let Err(e) = film(&cfg, clock, &out, &cancel).await
                {
                    tracing::error!("fake camera: {e:#}");
                }
                out.offline();
                tokio::select! { () = sleep(Duration::from_secs(1)) => {}, () = cancel.cancelled() => {} }
            }
        });
        let join = Box::pin(async move { drop(task.await) });
        Ok(Capture {
            frames: frames_rx,
            motion: motion_rx,
            live,
            stats: stats_rx,
            followed,
            join,
        })
    }

    fn load_vision(&self, _: &Config) -> Result<Arc<dyn Recognizer>> {
        Ok(Arc::new(FakeVision(self.clock())))
    }

    fn cameras(&self) -> Vec<CameraInfo> {
        let format = |width, height, fps: &[u32]| CameraFormat {
            format: "MJPG".into(),
            width,
            height,
            fps: fps.into(),
        };
        let camera = |device: &str, name: &str| CameraInfo {
            device: device.into(),
            name: name.into(),
            in_use: false,
            formats: vec![
                format(1920, 1080, &[30, 15]),
                format(1280, 720, &[30, 15]),
                format(640, 360, &[30, 15, 5]),
            ],
        };
        vec![
            camera(CAMERA, "Fake Camera"),
            camera(DEAD_CAMERA, "Broken Fake Camera"),
        ]
    }

    fn controls(&self, _: &Path) -> Result<Value> {
        let v = self.controls.lock().unwrap_or_else(|e| e.into_inner());
        Ok(json!([
            {"name": "brightness", "label": "Brightness", "type": "int", "min": 0, "max": 255, "step": 1, "default": 128,
             "value": v["brightness"], "inactive": false, "menu": []},
            {"name": "white_balance_automatic", "label": "White Balance, Automatic", "type": "bool", "min": 0, "max": 1,
             "step": 1, "default": 1, "value": v["white_balance_automatic"], "inactive": false, "menu": []},
        ]))
    }

    fn set_controls(&self, _: &Path, values: &BTreeMap<String, i64>) -> Result<()> {
        let mut v = self.controls.lock().unwrap_or_else(|e| e.into_inner());
        for (k, x) in values {
            match v.get_mut(k) {
                Some(old) => *old = *x,
                None => bail!("{k}: no such control"),
            }
        }
        Ok(())
    }

    fn attest(&self) -> Result<Arc<dyn Attest>> {
        Ok(self.attest.clone())
    }

    fn encoders(&self, _: &BootConfig) -> Vec<EncoderInfo> {
        let all = [EncoderKind::Vaapi, EncoderKind::Software].into_iter();
        all.flat_map(|e| [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1].map(|c| (e, c)))
            .map(|(encoder, codec)| {
                let available = codec == VideoCodec::H264 && encoder == EncoderKind::Software;
                EncoderInfo {
                    encoder,
                    codec,
                    available,
                    reason: (!available).then(|| "not in fake mode".into()),
                }
            })
            .collect()
    }
}

struct Outputs {
    frames: watch::Sender<Option<Arc<Frame>>>,
    motion: watch::Sender<MotionState>,
    stats: watch::Sender<CaptureStats>,
    followed: watch::Receiver<u64>,
    init: watch::Sender<Option<Bytes>>,
    chunks: broadcast::Sender<LiveChunk>,
    segments: mpsc::Sender<SegmentClosed>,
}

impl Outputs {
    fn offline(&self) {
        self.stats
            .send_modify(|s| (s.online, s.recording, s.fps) = (false, false, 0.0));
        self.motion.send_replace(MotionState::default());
        self.init.send_replace(None);
    }
}

/// Films until the next outage or until told to stop.
async fn film(cfg: &Config, clock: Clock, out: &Outputs, cancel: &CancellationToken) -> Result<()> {
    let (w, h) = if cfg.camera.width > 1280 {
        (1280, 720)
    } else {
        (cfg.camera.width, cfg.camera.height)
    };
    let fps = cfg.camera.fps.min(15);
    let began = Utc::now();
    // The same walk as in `Visit::body`, in ffmpeg's words.
    let cycle = clock.cycle;
    let zero = began.timestamp_millis().rem_euclid(cycle * 2000) as f64 / 1000.0;
    let who = |t: f64| {
        ((began.timestamp_millis() as f64 / 1000.0 + t) as i64)
            .div_euclid(cycle * 2)
            .rem_euclid(6) as usize
    };
    let at = format!("mod(t+{zero},{cycle})");
    let p = format!("(({at}-{})/{})", WALK.start, WALK.end - WALK.start);
    let x = format!(
        "if(between({at},{},{}),if(lt(mod(t+{zero},{}),{cycle}),{p},1-{p})*(W-w),-w)",
        WALK.start,
        WALK.end,
        cycle * 2
    );
    let mut graph = format!("testsrc2=size={w}x{h}:rate={fps}[bg]");
    let mut last = "bg".to_owned();
    // People in the order they come, each for the two cycles they take.
    for i in 0..COLORS.len() {
        let mine = who(0.0) + i;
        let [r, g, b] = COLORS[mine % 6];
        let turn = format!("eq(mod(floor((t+{zero})/{}),6),{i})", cycle * 2);
        let (pw, ph) = (
            (f64::from(w) * BODY.0) as u32,
            (f64::from(h) * BODY.1) as u32,
        );
        graph += &format!(
            ";color=c=0x{r:02x}{g:02x}{b:02x}:s={pw}x{ph}:r={fps},format=rgb24[p{i}];\
             [{last}][p{i}]overlay=x='if({turn},{x},-w)':y={}[v{i}]",
            (f64::from(h) * BODY.2) as u32
        );
        last = format!("v{i}");
    }
    graph += &format!(";[{last}]realtime[out]");
    let mut child = Command::new(&cfg.encoder.ffmpeg)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-filter_complex",
            &graph,
            "-map",
            "[out]",
        ])
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-pix_fmt",
            "yuv420p",
            "-threads",
            "2",
        ])
        .args([
            "-g",
            &fps.to_string(),
            "-keyint_min",
            &fps.to_string(),
            "-sc_threshold",
            "0",
            "-b:v",
            "1500k",
        ])
        .args([
            "-f",
            "mp4",
            "-movflags",
            "empty_moov+default_base_moof+frag_every_frame",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .context("starting ffmpeg")?;
    let mut video = child.stdout.take().context("no stdout")?;
    let mut buf = BytesMut::new();
    let mut init = BytesMut::new();
    let mut part = BytesMut::new();
    let mut n = 0u64;
    let mut recorder = Recorder::new(cfg, out.segments.clone());
    let result = loop {
        let got = tokio::select! {
            r = video.read_buf(&mut buf) => r.context("reading ffmpeg's output")?,
            () = cancel.cancelled() => break Ok(()),
        };
        if got == 0 {
            break Err(anyhow::anyhow!("ffmpeg ended"));
        }
        while let Some((kind, b)) = next_box(&mut buf) {
            match &kind {
                b"ftyp" => init.extend_from_slice(&b),
                b"moov" => {
                    init.extend_from_slice(&b);
                    recorder.init = init.clone().freeze();
                    out.init.send_replace(Some(recorder.init.clone()));
                }
                b"moof" => part.extend_from_slice(&b),
                b"mdat" => {
                    part.extend_from_slice(&b);
                    let c = LiveChunk {
                        keyframe: n.is_multiple_of(fps.into()),
                        data: part.split().freeze(),
                    };
                    let t = began + Span::milliseconds((n * 1000 / u64::from(fps)) as i64);
                    let visit = clock.visit(t);
                    if n.is_multiple_of(3) {
                        let img = draw(640, 360, visit);
                        let f = Frame {
                            seq: n,
                            captured_at: t,
                            width: 640,
                            height: 360,
                            nv12: nv12(&img),
                        };
                        out.frames.send_replace(Some(Arc::new(f)));
                        let score = if visit.is_some() { 0.05 } else { 0.0 };
                        let regions = visit.map(|v| v.body()).into_iter().collect();
                        out.motion.send_replace(MotionState {
                            active: visit.is_some(),
                            person: {
                                let seen = *out.followed.borrow();
                                seen > 0 && (seen..=seen + 3 * fps as u64 / 2).contains(&n)
                            },
                            score,
                            regions,
                        });
                    }
                    recorder.push(t, c.clone(), visit.is_some()).await;
                    let _ = out.chunks.send(c);
                    n += 1;
                    let recording = recorder.open.is_some();
                    out.stats.send_modify(|s| {
                        (s.online, s.recording, s.fps) = (true, recording, fps as f32);
                        s.frames += 1;
                    });
                }
                _ => {}
            }
        }
        if clock.is_down(Utc::now()) {
            break Ok(());
        }
    };
    recorder.finish().await;
    let _ = child.kill().await;
    result
}

fn next_box(b: &mut BytesMut) -> Option<([u8; 4], Bytes)> {
    let head = b.first_chunk::<8>()?;
    let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
    let kind = [head[4], head[5], head[6], head[7]];
    (b.len() >= len.max(8)).then(|| (kind, b.split_to(len.max(8)).freeze()))
}

struct Open {
    started: DateTime<Utc>,
    chunks: Vec<LiveChunk>,
    had_motion: bool,
}

struct Recorder {
    init: Bytes,
    dir: PathBuf,
    cfg: Config,
    /// Pre-roll, beginning with a keyframe.
    recent: VecDeque<(DateTime<Utc>, LiveChunk)>,
    open: Option<Open>,
    last_motion: Option<DateTime<Utc>>,
    end: DateTime<Utc>,
    segments: mpsc::Sender<SegmentClosed>,
}

impl Recorder {
    fn new(cfg: &Config, segments: mpsc::Sender<SegmentClosed>) -> Self {
        let dir = cfg.storage.data_dir.join("recordings");
        let end = DateTime::UNIX_EPOCH;
        Self {
            init: Bytes::new(),
            dir,
            cfg: cfg.clone(),
            recent: VecDeque::new(),
            open: None,
            last_motion: None,
            end,
            segments,
        }
    }

    async fn push(&mut self, t: DateTime<Utc>, c: LiveChunk, motion: bool) {
        let r = self.cfg.recording.clone();
        if motion {
            self.last_motion = Some(t);
        }
        let after = Span::seconds(r.post_roll_seconds.into());
        let wanted =
            r.mode == RecordingMode::Continuous || self.last_motion.is_some_and(|m| t - m <= after);
        let long = Span::seconds(self.cfg.encoder.segment_seconds.into());
        if self
            .open
            .as_ref()
            .is_some_and(|o| !wanted || (c.keyframe && t - o.started >= long))
        {
            self.finish().await;
        }
        let pre = Span::seconds(r.pre_roll_seconds.into());
        self.end = t + Span::milliseconds(1000 / i64::from(self.cfg.camera.fps.clamp(1, 15)));
        self.recent.push_back((t, c.clone()));
        if let Some(o) = &mut self.open {
            o.chunks.push(c);
            o.had_motion |= motion;
        } else if wanted && let Some(first) = self.recent.iter().position(|c| c.1.keyframe) {
            self.recent.drain(..first);
            let started = self.recent[0].0;
            self.open = Some(Open {
                started,
                chunks: self.recent.iter().map(|c| c.1.clone()).collect(),
                had_motion: motion,
            });
        }
        // What is in a file is not pre-roll for the next.
        if self.open.is_some() {
            self.recent.clear();
        }
        while let Some(second) = self.recent.iter().skip(1).position(|c| c.1.keyframe)
            && t - self.recent[second + 1].0 >= pre
        {
            self.recent.drain(..=second);
        }
    }

    async fn finish(&mut self) {
        if let Some(o) = self.open.take()
            && let Err(e) = self.write(o).await
        {
            tracing::error!("fake recording: {e:#}");
        }
    }

    async fn write(&self, o: Open) -> Result<()> {
        let local = o.started.with_timezone(&self.cfg.camera.timezone);
        let dir = self.dir.join(local.format("%Y/%m/%d").to_string());
        // The store makes this one; without it the disk is gone.
        ensure!(self.dir.is_dir(), "{} is missing", self.dir.display());
        tokio::fs::create_dir_all(&dir).await?;
        let path = dir.join(local.format("%Y-%m-%dT%H-%M-%S%.3f%z.mp4").to_string());
        let (raw, part) = (
            path.with_extension("raw.part"),
            path.with_extension("mp4.part"),
        );
        let data: Vec<u8> = self
            .init
            .iter()
            .chain(o.chunks.iter().flat_map(|c| c.data.iter()))
            .copied()
            .collect();
        tokio::fs::write(&raw, data).await?;
        let done = Command::new(&self.cfg.encoder.ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
            .arg(&raw)
            .args(["-c", "copy", "-movflags", "+faststart", "-f", "mp4"])
            .arg(&part)
            .status()
            .await?;
        tokio::fs::remove_file(&raw).await?;
        ensure!(done.success(), "ffmpeg: {done}");
        tokio::fs::rename(&part, &path).await?;
        let bytes = tokio::fs::metadata(&path).await?.len();
        let s = SegmentClosed {
            path,
            started_at: o.started,
            ended_at: self.end,
            bytes,
            had_motion: o.had_motion,
        };
        self.segments
            .send(s)
            .await
            .context("nobody takes the recording")
    }
}

struct FakeVision(Clock);

impl Recognizer for FakeVision {
    /// The person whose colour the picture has. Small pictures have no face,
    /// wide ones two, and dark ones a bad one.
    fn analyze_image(&self, image: &[u8]) -> Result<Vec<FaceSample>> {
        let img = image::load_from_memory(image)?.into_rgb8();
        let (w, h) = img.dimensions();
        if w.min(h) < 64 {
            return Ok(vec![]);
        }
        let n = f64::from(w) * f64::from(h);
        let mean = [0, 1, 2].map(|c| img.pixels().map(|p| f64::from(p.0[c])).sum::<f64>() / n);
        let distance = |c: &[u8; 3]| {
            (0..3)
                .map(|i| (mean[i] - f64::from(c[i])).powi(2))
                .sum::<f64>()
        };
        let who = (0..COLORS.len())
            .min_by(|a, b| distance(&COLORS[*a]).total_cmp(&distance(&COLORS[*b])))
            .unwrap_or(0);
        let quality = if mean.iter().sum::<f64>() < 90.0 {
            0.2
        } else {
            0.9
        };
        let face = || FaceSample {
            embedding: embedding(who),
            quality,
            crop_jpeg: image.to_vec(),
        };
        Ok(if w >= h * 2 {
            vec![face(), face()]
        } else {
            vec![face()]
        })
    }

    fn start(
        self: Arc<Self>,
        cfg: &Config,
        frames: Frames,
        _: watch::Receiver<MotionState>,
        gallery: Gallery,
        events: mpsc::Sender<VisionEvent>,
        cancel: CancellationToken,
    ) -> JoinHandle<()> {
        let threshold = cfg.vision.match_threshold;
        tokio::spawn(async move {
            let mut tick = interval(Duration::from_millis(100));
            let mut open: Option<Track> = None;
            let (mut next_id, mut seen) = (1, 0);
            loop {
                tokio::select! { _ = tick.tick() => {}, () = cancel.cancelled() => break }
                let frame = frames
                    .borrow()
                    .clone()
                    .filter(|f| Utc::now() - f.captured_at < Span::seconds(3));
                if frame.as_ref().is_some_and(|f| f.seq == seen) {
                    continue;
                }
                let visit = frame.as_ref().and_then(|f| self.0.visit(f.captured_at));
                if let Some(t) = open.take_if(|t| visit.is_none_or(|v| v.no != t.visit.no))
                    && events
                        .send(VisionEvent::Passage(Box::new(
                            t.passage(threshold, &gallery),
                        )))
                        .await
                        .is_err()
                {
                    return;
                }
                let Some(f) = frame else { continue };
                seen = f.seq;
                let mut tracks = vec![];
                if let Some(visit) = visit {
                    let t = open.get_or_insert_with(|| {
                        next_id += 1;
                        Track {
                            id: next_id - 1,
                            visit,
                            started: f.captured_at,
                            ended: f.captured_at,
                        }
                    });
                    (t.visit, t.ended) = (visit, f.captured_at);
                    // Recognised once near enough.
                    let who = (visit.progress > 0.3)
                        .then(|| t.identify(threshold, &gallery))
                        .flatten();
                    let (person_id, similarity) = who.unzip();
                    tracks.push(TrackBox {
                        track_id: t.id,
                        body: Some(visit.body()),
                        face: visit.face(),
                        person_id,
                        similarity,
                    });
                }
                if !tracks.is_empty() {
                    let _ = events.try_send(VisionEvent::Following(f.seq));
                }
                let update = TrackUpdate {
                    seq: f.seq,
                    captured_at: f.captured_at,
                    tracks,
                };
                // Boxes may be dropped, passages not.
                let _ = events.try_send(VisionEvent::Tracks(update));
            }
            if let Some(t) = open {
                let _ = events
                    .send(VisionEvent::Passage(Box::new(
                        t.passage(threshold, &gallery),
                    )))
                    .await;
            }
        })
    }
}

struct Track {
    id: u64,
    visit: Visit,
    started: DateTime<Utc>,
    ended: DateTime<Utc>,
}

impl Track {
    fn identify(&self, threshold: f32, gallery: &Gallery) -> Option<(i64, f32)> {
        let e = (self.visit.who != FACELESS).then(|| embedding(self.visit.who))?;
        let dot = |o: &Embedding| e.iter().zip(o).map(|(a, b)| a * b).sum::<f32>();
        let g = gallery.load();
        let best = g
            .iter()
            .map(|g| (g.person_id, dot(&g.embedding)))
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        (best.1 >= threshold).then_some(best)
    }

    fn passage(self, threshold: f32, gallery: &Gallery) -> Passage {
        let v = self.visit;
        let (person_id, similarity) = self.identify(threshold, gallery).unzip();
        let jpeg = |img: &RgbImage| super::picture::encode(img, 85).unwrap_or_default();
        let face = (v.who != FACELESS).then(|| FaceSample {
            embedding: embedding(v.who),
            quality: 0.8,
            crop_jpeg: jpeg(&RgbImage::from_pixel(160, 160, Rgb(COLORS[v.who]))),
        });
        let middle = Visit { progress: 0.5, ..v };
        Passage {
            track_id: self.id,
            joined_track_ids: vec![],
            started_at: self.started,
            ended_at: self.ended,
            direction: if v.entering {
                Direction::In
            } else {
                Direction::Out
            },
            person_id,
            similarity,
            face,
            snapshot_jpeg: jpeg(&draw(1280, 720, Some(middle))),
        }
    }
}

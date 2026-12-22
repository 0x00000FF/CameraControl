//! Camera capture, burned-in timestamp, motion detection, encoding, recording
//! and the live feed. See docs/ARCHITECTURE.md.
//!
//! Threads: capture (camera to `Frame`), encoder (feeds ffmpeg, with a reader
//! for its output) and recorder (files). Capture hands frames over with
//! `try_send` and never waits for anybody.
mod clock;
mod device;
mod encoder;
mod jpeg;
mod mkv;
mod motion;
mod mp4;
mod overlay;
mod person;
mod recorder;
#[cfg(feature = "replay")]
pub mod replay;
mod v4l2;

pub use device::{
    CameraControl, CameraFormat, CameraInfo, ControlKind, MenuItem, controls, list_cameras,
    set_controls,
};
pub use encoder::{EncoderInfo, probe_encoders};

use anyhow::{Context, Result, anyhow, ensure};
use cctv_core::{CaptureStats, Config, Frame, LiveFeed, MotionState, SegmentClosed};
use encoder::{Encoder, Input, Shared};
use recorder::Recorder;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, PoisonError,
        atomic::Ordering::Relaxed,
        mpsc::{SyncSender, TrySendError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

/// No frame for this long and the camera is reopened.
const CAMERA_STALL: Duration = Duration::from_secs(3);
const MAX_BACKOFF: Duration = Duration::from_secs(10);
/// So many undecodable frames in a row and the camera is reopened.
const MAX_BAD_FRAMES: u32 = 30;
/// Live chunks buffered per viewer, about eight seconds.
const LIVE_BACKLOG: usize = 256;

pub struct CaptureHandle {
    /// Latest frame; `None` until the first one and while the camera is gone.
    pub frames: watch::Receiver<Option<Arc<Frame>>>,
    pub motion: watch::Receiver<MotionState>,
    pub live: LiveFeed,
    pub stats: watch::Receiver<CaptureStats>,
    /// `Frame::seq` of the latest frame in which somebody is being followed.
    /// Recording goes on while this keeps coming.
    pub followed: watch::Sender<u64>,
    threads: Vec<JoinHandle<()>>,
}

impl CaptureHandle {
    /// Waits for the open recording to be finished and ffmpeg to be gone.
    /// Cancel the token first.
    pub async fn join(self) {
        let threads = self.threads;
        let joined = tokio::task::spawn_blocking(move || {
            for t in threads {
                let name = t.thread().name().unwrap_or("").to_owned();
                if t.join().is_err() {
                    error!("thread {name} panicked");
                }
            }
        });
        if let Err(e) = joined.await {
            error!("waiting for capture threads: {e}");
        }
    }
}

/// Starts capture. A missing camera or a failing encoder is not an error here:
/// both are retried and reported in `stats`. A size or rate that the camera
/// does not have, or an unusable storage directory, is.
pub fn start(
    cfg: &Config,
    segments: mpsc::Sender<SegmentClosed>,
    cancel: CancellationToken,
) -> Result<CaptureHandle> {
    device::check_mode(&cfg.camera)?;
    start_with(cfg, Source::Camera, segments, cancel)
}

/// Where frames come from. Everything after the decoded frame is shared.
enum Source {
    Camera,
    #[cfg(feature = "replay")]
    Replay(Box<replay::Player>),
}

fn start_with(
    cfg: &Config,
    source: Source,
    segments: mpsc::Sender<SegmentClosed>,
    cancel: CancellationToken,
) -> Result<CaptureHandle> {
    let root = cfg.storage.recordings_dir();
    // Not created: if it is missing, its disk is probably not mounted.
    ensure!(
        cfg.storage.data_dir.is_dir(),
        "storage directory {} does not exist",
        cfg.storage.data_dir.display()
    );
    std::fs::create_dir_all(&root).with_context(|| format!("creating {}", root.display()))?;
    // Checked here so that a name that cannot be drawn is reported at once.
    let (width, height) = (cfg.camera.width, cfg.camera.height);
    let overlay = overlay::Overlay::new(&cfg.camera.name, cfg.camera.timezone, width, height)?;

    let shared = Arc::new(Shared::default());
    let (frames_tx, frames) = watch::channel(None);
    let (motion_tx, motion) = watch::channel(MotionState::default());
    let (stats_tx, stats) = watch::channel(CaptureStats::default());
    let (init_tx, init) = watch::channel(None);
    let (followed, followed_rx) = watch::channel(0);
    let (chunks, _) = broadcast::channel(LIVE_BACKLOG);
    // One second of frames bridges an encoder restart.
    let queue = cfg.camera.fps.clamp(15, 60) as usize;
    let (enc_tx, enc_rx) = sync_channel(queue);
    let (rec_tx, rec_rx) = sync_channel(1024);

    let recorder = Recorder::new(cfg, shared.clone(), segments);
    let encoder = Encoder::new(cfg, shared.clone(), init_tx, chunks.clone(), rec_tx);
    let capture = Capture {
        cfg: cfg.clone(),
        source,
        shared,
        cancel: cancel.clone(),
        frames: frames_tx,
        motion_out: motion_tx,
        stats_out: stats_tx,
        encoder: enc_tx,
        decoder: jpeg::Decoder::default(),
        overlay,
        overlay_size: (width, height),
        person: person::Person::new(followed_rx, cfg.camera.fps),
        motion: motion::Motion::new(cfg.motion.threshold, cfg.motion.hold_ms),
        pool: Pool {
            frames: vec![],
            max: queue + 4,
        },
        stats: CaptureStats::default(),
        seq: 0,
        clock_offset: None,
        rate: (Instant::now(), 0, 0),
        idle_motion_at: Instant::now(),
        last_us: 0,
    };
    let spawn = |name: &str, f: Box<dyn FnOnce() + Send>| {
        thread::Builder::new()
            .name(name.into())
            .spawn(f)
            .with_context(|| format!("starting thread {name}"))
    };
    let threads = vec![
        spawn("cctv-recorder", Box::new(move || recorder.run(rec_rx)))?,
        spawn(
            "cctv-encoder",
            Box::new(move || encoder.run(enc_rx, cancel)),
        )?,
        spawn("cctv-capture", Box::new(move || capture.run()))?,
    ];
    Ok(CaptureHandle {
        frames,
        motion,
        live: LiveFeed { init, chunks },
        stats,
        followed,
        threads,
    })
}

/// Frame buffers are reused once every consumer has let go of them.
struct Pool {
    frames: Vec<Arc<Frame>>,
    max: usize,
}
impl Pool {
    fn take(&mut self) -> Arc<Frame> {
        match self
            .frames
            .iter_mut()
            .position(|f| Arc::get_mut(f).is_some())
        {
            Some(i) => self.frames.swap_remove(i),
            None => Arc::new(Frame {
                seq: 0,
                captured_at: Default::default(),
                width: 0,
                height: 0,
                nv12: vec![],
            }),
        }
    }
    fn put(&mut self, f: Arc<Frame>) {
        if self.frames.len() < self.max {
            self.frames.push(f);
        }
    }
}

struct Capture {
    cfg: Config,
    source: Source,
    shared: Arc<Shared>,
    cancel: CancellationToken,
    frames: watch::Sender<Option<Arc<Frame>>>,
    motion_out: watch::Sender<MotionState>,
    stats_out: watch::Sender<CaptureStats>,
    encoder: SyncSender<Input>,
    decoder: jpeg::Decoder,
    overlay: overlay::Overlay,
    overlay_size: (u32, u32),
    motion: motion::Motion,
    person: person::Person,
    pool: Pool,
    stats: CaptureStats,
    /// Counts lost frames too, so gaps are visible in the burned-in number.
    seq: u64,
    clock_offset: Option<i64>,
    /// Start of the current fps window: now, capture time and frame count.
    rate: (Instant, i64, u64),
    idle_motion_at: Instant,
    last_us: i64,
}

impl Capture {
    fn run(mut self) {
        let mut failures = 0u32;
        while !self.cancel.is_cancelled() {
            let before = self.stats.frames;
            // A decoder bug on damaged input must not end surveillance.
            let result = catch_unwind(AssertUnwindSafe(|| self.stream()))
                .unwrap_or_else(|_| Err(anyhow!("capture panicked")));
            self.stats.online = false;
            self.frames.send_replace(None);
            self.motion.reset();
            self.person.reset();
            self.motion_out.send_replace(MotionState::default());
            self.publish_stats();
            let Err(e) = result else { break };
            failures = if self.stats.frames > before + 300 {
                1
            } else {
                failures + 1
            };
            self.shared.restarts.fetch_add(1, Relaxed);
            let wait = (Duration::from_millis(250) * 2u32.pow(failures.min(8))).min(MAX_BACKOFF);
            warn!(
                failures,
                retry_in_ms = wait.as_millis() as u64,
                "camera lost: {e:#}"
            );
            let until = Instant::now() + wait;
            while Instant::now() < until && !self.cancel.is_cancelled() {
                self.publish_stats();
                thread::sleep(Duration::from_millis(100));
            }
        }
    }

    fn stream(&mut self) -> Result<()> {
        match self.source {
            Source::Camera => self.stream_camera(),
            #[cfg(feature = "replay")]
            Source::Replay(_) => self.stream_replay(),
        }
    }

    /// One camera session. `Ok` only when cancelled.
    fn stream_camera(&mut self) -> Result<()> {
        let c = &self.cfg.camera;
        let mut cam = v4l2::Camera::open(&c.device, c.width, c.height, c.fps)?;
        info!(card = %cam.card, width = cam.width, height = cam.height, fps = c.fps, "camera opened");
        for problem in device::apply(&v4l2::open_node(&c.device)?, &c.controls) {
            warn!("camera control not applied: {problem}");
        }
        let mut expected: Option<u32> = None;
        let mut last_seen = Instant::now();
        let mut bad = 0u32;
        loop {
            if self.cancel.is_cancelled() {
                return Ok(());
            }
            let got = cam.next(Duration::from_millis(200), |info, data| {
                let lost = expected.map_or(0, |e| info.sequence.wrapping_sub(e));
                // A sequence that jumps backwards was restarted, not lost.
                let lost = if lost < 10_000 { lost as u64 } else { 0 };
                expected = Some(info.sequence.wrapping_add(1));
                self.seq += 1 + lost;
                self.shared.dropped.fetch_add(lost, Relaxed);
                self.process(&info, data)
            })?;
            match got {
                Some(Ok(())) => {
                    last_seen = Instant::now();
                    bad = 0;
                }
                Some(Err(e)) => {
                    last_seen = Instant::now();
                    bad += 1;
                    self.shared.dropped.fetch_add(1, Relaxed);
                    warn!(seq = self.seq, "frame discarded: {e:#}");
                    if bad >= MAX_BAD_FRAMES {
                        return Err(e.context("camera delivers only unusable frames"));
                    }
                }
                None if last_seen.elapsed() > CAMERA_STALL => {
                    return Err(anyhow!("no frame for {CAMERA_STALL:?}"));
                }
                None => {}
            }
            self.stats.online = last_seen.elapsed() < Duration::from_secs(1);
            self.publish_stats();
        }
    }

    fn process(&mut self, info: &v4l2::FrameInfo, jpeg: &[u8]) -> Result<()> {
        ensure!(!info.damaged, "damaged in transfer");
        let mono_us = info.monotonic_us.unwrap_or_else(clock::monotonic_us);
        self.publish(mono_us, clock::wall_offset_us(), |decoder, nv12| {
            decoder.decode(jpeg, nv12)
        })
    }

    /// Everything that happens to a frame from its decoded picture on.
    /// `offset` is wall minus monotonic time.
    fn publish(
        &mut self,
        mono_us: i64,
        offset: i64,
        decode: impl FnOnce(&mut jpeg::Decoder, &mut Vec<u8>) -> Result<(u32, u32)>,
    ) -> Result<()> {
        if let Some(step) = self.clock_offset.map(|old| offset - old)
            && step.abs() > 1000
        {
            warn!(
                step_ms = step as f64 / 1000.0,
                "system clock was stepped; captured_at and the burned-in time follow it from this frame on"
            );
        }
        self.clock_offset = Some(offset);
        // The one clock reading behind `Frame`, overlay and file times.
        let captured_at = clock::to_wall(mono_us, offset);

        let mut shared = self.pool.take();
        let frame = Arc::get_mut(&mut shared).context("frame buffer still in use")?;
        let (width, height) = decode(&mut self.decoder, &mut frame.nv12)?;
        (frame.seq, frame.captured_at, frame.width, frame.height) =
            (self.seq, captured_at, width, height);

        // Before drawing, so the changing digits are never seen as motion.
        let elapsed_ms = (mono_us - self.last_us) as f32 / 1000.0;
        self.last_us = mono_us;
        let luma = &frame.nv12[..(width * height) as usize];
        let motion = self.motion.update(luma, width, height, elapsed_ms);

        if self.overlay_size != (width, height) {
            self.overlay = overlay::Overlay::new(
                &self.cfg.camera.name,
                self.cfg.camera.timezone,
                width,
                height,
            )?;
            self.overlay_size = (width, height);
        }
        // A frame without its timestamp is never published or recorded.
        self.overlay
            .draw(&mut frame.nv12, width, height, captured_at, self.seq)
            .context("drawing timestamp")?;

        let active = motion.active;
        let mut state = MotionState {
            active,
            person: false,
            score: motion.score,
            regions: motion.regions,
        };
        #[cfg(feature = "replay")]
        let paced = self.hand_to_replay(&shared, &state);
        let person = self.person.in_view(self.seq, mono_us);
        state.person = person;
        // Every frame while something moves, twice a second otherwise.
        let shown = self.motion_out.borrow();
        let changed = shown.active || shown.person != person;
        drop(shown);
        if active || changed || self.idle_motion_at.elapsed() > Duration::from_millis(500) {
            self.idle_motion_at = Instant::now();
            self.motion_out.send_replace(state);
        }
        let input = Input {
            frame: shared.clone(),
            mono_us,
            motion: active || person,
        };
        #[cfg(feature = "replay")]
        let sent = if paced {
            self.encoder.try_send(input)
        } else {
            self.encoder
                .send(input)
                .map_err(|e| TrySendError::Disconnected(e.0))
        };
        #[cfg(not(feature = "replay"))]
        let sent = self.encoder.try_send(input);
        match sent {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.shared.dropped.fetch_add(1, Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {
                error!("encoder thread is gone, nothing is recorded")
            }
        }
        self.frames.send_replace(Some(shared.clone()));
        self.pool.put(shared);
        self.stats.frames += 1;
        Ok(())
    }

    /// Once a second, and at once when the online state changes.
    fn publish_stats(&mut self) {
        let window = self.rate.0.elapsed();
        let due = window >= Duration::from_secs(1);
        if due {
            let span_us = (self.last_us - self.rate.1).max(1);
            self.stats.fps = (self.stats.frames - self.rate.2) as f32 * 1e6 / span_us as f32;
            self.rate = (Instant::now(), self.last_us, self.stats.frames);
        }
        self.stats.recording = self.shared.recording.load(Relaxed);
        let shown = self.stats_out.borrow();
        if !due && shown.online == self.stats.online && shown.recording == self.stats.recording {
            return;
        }
        drop(shown);
        self.stats.dropped = self.shared.dropped.load(Relaxed);
        self.stats.restarts = self.shared.restarts.load(Relaxed);
        self.stats.encoder = self
            .shared
            .encoder
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        self.stats_out.send_replace(self.stats.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where the time between the camera's last byte and the consumer goes.
    #[test]
    #[ignore = "needs CCTV_JPEG, a camera picture; run with --release --nocapture"]
    fn hand_over_cost() {
        let jpeg = std::fs::read(std::env::var("CCTV_JPEG").expect("CCTV_JPEG")).unwrap();
        let (mut decoder, mut nv12) = (jpeg::Decoder::default(), vec![]);
        let (w, h) = decoder.decode(&jpeg, &mut nv12).unwrap();
        let mut motion = motion::Motion::new(0.02, 1000);
        let mut overlay = overlay::Overlay::new("Door", chrono_tz::Asia::Seoul, w, h).unwrap();
        let mut spent = [const { vec![] }; 3];
        for n in 0..200u64 {
            let t = Instant::now();
            decoder.decode(&jpeg, &mut nv12).unwrap();
            let a = t.elapsed();
            motion.update(&nv12[..(w * h) as usize], w, h, 33.3);
            let b = t.elapsed();
            overlay
                .draw(&mut nv12, w, h, clock::to_wall(n as i64 * 33_333, 0), n)
                .unwrap();
            let c = t.elapsed();
            for (s, v) in spent.iter_mut().zip([a, b - a, c - b]) {
                s.push(v.as_secs_f64() * 1e3);
            }
        }
        for (s, name) in spent.iter_mut().zip(["decode", "motion", "timestamp"]) {
            s.sort_by(f64::total_cmp);
            println!("{name}: p50 {:.2} ms, p95 {:.2} ms", s[100], s[190]);
        }
    }
}

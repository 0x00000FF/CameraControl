//! Owns capture and vision: starts, restarts and stops them to match the
//! settings and the state of the disk.
use super::{
    devices::{Capture, Recognizer},
    passages,
};
use crate::{
    App,
    error::{Problem, codes},
};
use cctv_core::{Config, SegmentClosed, config::Settings};
use cctv_store::{Error, StorageState};
use chrono::Utc;
use futures_util::future::BoxFuture;
use std::{
    path::Path,
    sync::{Arc, Mutex, RwLock, atomic::Ordering},
    time::{Duration, Instant},
};
use tokio::{
    sync::mpsc,
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

const CHECK_EVERY: Duration = Duration::from_secs(2);
const RETRY_CAPTURE: Duration = Duration::from_secs(5);
const RETRY_VISION: Duration = Duration::from_secs(30);
const STOP_WITHIN: Duration = Duration::from_secs(7);
/// How long new camera or video settings have to produce pictures.
pub const PROVE_WITHIN: Duration = Duration::from_secs(10);

struct RunningCapture {
    cancel: CancellationToken,
    join: BoxFuture<'static, ()>,
    _relays: JoinSet<()>,
}

struct RunningVision {
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

#[derive(Default)]
pub struct Running {
    capture: Option<RunningCapture>,
    vision: Option<RunningVision>,
    capture_retry: Option<Instant>,
    vision_retry: Option<Instant>,
}

#[derive(Default)]
pub struct Supervisor {
    /// Held while anything is started or stopped, so changes are serial.
    pub running: tokio::sync::Mutex<Running>,
    engine: RwLock<Option<Arc<dyn Recognizer>>>,
    /// None after shutdown began.
    segments: Mutex<Option<mpsc::Sender<SegmentClosed>>>,
    storage_error: Mutex<Option<Problem>>,
    capture_error: Mutex<Option<Problem>>,
}

fn set<T>(m: &Mutex<T>, v: T) {
    *m.lock().unwrap_or_else(|e| e.into_inner()) = v;
}
fn get<T: Clone>(m: &Mutex<T>) -> T {
    m.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// What a change of settings touches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Affected {
    pub capture: bool,
    pub vision: bool,
    /// Pictures must arrive for the change to be kept.
    pub prove: bool,
}

pub fn affected(old: &Settings, new: &Settings) -> Affected {
    // The door matters to recognition only.
    let (mut a, mut b) = (old.camera.clone(), new.camera.clone());
    (a.door, b.door) = (None, None);
    let camera = a != b;
    let video = old.video != new.video;
    let size = (old.camera.width, old.camera.height) != (new.camera.width, new.camera.height);
    Affected {
        capture: camera
            || video
            || old.recording != new.recording
            || old.motion != new.motion
            || old.storage.data_dir != new.storage.data_dir,
        vision: old.vision != new.vision || old.camera.door != new.camera.door || size,
        prove: camera || video,
    }
}

impl Supervisor {
    pub fn set_segments(&self, tx: mpsc::Sender<SegmentClosed>) {
        set(&self.segments, Some(tx));
    }
    pub fn storage_error(&self) -> Option<Problem> {
        get(&self.storage_error)
    }
    pub fn capture_error(&self) -> Option<Problem> {
        get(&self.capture_error)
    }
    /// The models, if they are loaded.
    pub fn engine(&self) -> Option<Arc<dyn Recognizer>> {
        self.engine
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    fn set_engine(&self, e: Option<Arc<dyn Recognizer>>) {
        *self.engine.write().unwrap_or_else(|e| e.into_inner()) = e;
    }
}

/// Keeps things running until shutdown.
pub async fn run(app: App) {
    loop {
        // Busy means settings are being applied, which does the same.
        if let Ok(mut r) = app.supervisor.running.try_lock() {
            r.follow_database(&app).await;
            let settings = app.settings.load().0.clone();
            r.converge(&app, &settings).await;
        }
        tokio::select! {
            () = sleep(CHECK_EVERY) => {}
            () = app.stop.cancelled() => return,
        }
    }
}

impl Running {
    /// `provision` changes settings from outside this process.
    async fn follow_database(&mut self, app: &App) {
        let Ok(Ok((new, version))) = timeout(Duration::from_secs(5), app.store.settings()).await
        else {
            return;
        };
        let old = app.settings.load_full();
        if version == old.1 {
            return;
        }
        tracing::info!(version, "settings were changed outside the server");
        if new.storage.data_dir != old.0.storage.data_dir
            && let Some(dir) = &new.storage.data_dir
            && let Err(e) = app.store.use_directory(dir).await
        {
            tracing::error!("storage directory: {e:#}");
        }
        app.store.configure(&new);
        app.settings.store(Arc::new((new.clone(), version)));
        self.switch(app, &new, affected(&old.0, &new)).await;
    }

    /// Starts what should run and does not, stops what must not.
    pub async fn converge(&mut self, app: &App, s: &Settings) {
        let sup = &app.supervisor;
        let Some(cfg) = Config::assemble(&app.boot, s) else {
            // Without a camera, earlier footage and backups still need it.
            let storage = match &s.storage.data_dir {
                Some(dir) => check_storage(app, dir, false).await,
                None => None,
            };
            set(&sup.storage_error, storage);
            self.stop_capture(app).await;
            self.stop_vision(app).await;
            return;
        };
        let storage = check_storage(app, &cfg.storage.data_dir, self.capture.is_some()).await;
        if storage.is_some() && self.capture.is_some() {
            tracing::error!(
                "recording stops: {}",
                storage.as_ref().map_or("", |p| &p.message)
            );
            self.stop_capture(app).await;
        }
        let usable = storage.is_none();
        if usable && sup.storage_error().is_some() {
            tracing::info!("the storage directory can be used again");
        }
        set(&sup.storage_error, storage);
        let due = |t: Option<Instant>| t.is_none_or(|t| Instant::now() >= t);
        if usable && self.capture.is_none() && due(self.capture_retry) {
            self.start_capture(app, &cfg);
        }
        if self.vision.as_ref().is_some_and(|v| v.task.is_finished()) {
            tracing::error!("recognition stopped unexpectedly");
            self.stop_vision(app).await;
            self.vision_retry = Some(Instant::now() + RETRY_CAPTURE);
        }
        if self.vision.is_none() && due(self.vision_retry) {
            self.start_vision(app, &cfg).await;
        }
    }

    fn start_capture(&mut self, app: &App, cfg: &Config) {
        let Some(segments) = get(&app.supervisor.segments) else {
            return;
        };
        let cancel = CancellationToken::new();
        match app.devices.start_capture(cfg, segments, cancel.clone()) {
            Ok(c) => {
                let relays = app.hub.attach(&c);
                let Capture { join, .. } = c;
                self.capture = Some(RunningCapture {
                    cancel,
                    join,
                    _relays: relays,
                });
                self.capture_retry = None;
                set(&app.supervisor.capture_error, None);
            }
            Err(e) => {
                tracing::error!("capture does not start: {e:#}");
                set(
                    &app.supervisor.capture_error,
                    Some(Problem::detail(codes::CAPTURE_FAILED, e)),
                );
                self.capture_retry = Some(Instant::now() + RETRY_CAPTURE);
            }
        }
    }

    pub async fn stop_capture(&mut self, app: &App) {
        self.capture_retry = None;
        let Some(c) = self.capture.take() else { return };
        c.cancel.cancel();
        if timeout(STOP_WITHIN, c.join).await.is_err() {
            tracing::error!("capture did not stop in time");
        }
        app.hub.capture_gone();
    }

    async fn start_vision(&mut self, app: &App, cfg: &Config) {
        let engine = match app.supervisor.engine() {
            Some(e) => e,
            None => {
                let (devices, c) = (app.devices.clone(), cfg.clone());
                match tokio::task::spawn_blocking(move || devices.load_vision(&c)).await {
                    Ok(Ok(e)) => {
                        app.supervisor.set_engine(Some(e.clone()));
                        e
                    }
                    failed => {
                        let why = match failed {
                            Ok(Err(e)) => format!("{e:#}"),
                            _ => "loading panicked".into(),
                        };
                        tracing::error!("recognition is not available: {why}");
                        self.vision_retry = Some(Instant::now() + RETRY_VISION);
                        return;
                    }
                }
            }
        };
        self.vision_retry = None;
        // The models stay loaded for enrolment.
        if !cfg.vision.enabled {
            return;
        }
        let cancel = CancellationToken::new();
        let (tx, rx) = mpsc::channel(64);
        // Unique also if vision restarts within a millisecond.
        let run = app
            .last_run
            .fetch_max(Utc::now().timestamp_millis(), Ordering::SeqCst);
        let run = run.max(Utc::now().timestamp_millis() - 1) + 1;
        app.last_run.fetch_max(run, Ordering::SeqCst);
        tokio::spawn(passages::listen(app.clone(), run, rx));
        let (frames, motion) = (app.hub.frames.subscribe(), app.hub.motion.subscribe());
        let task = engine.start(cfg, frames, motion, app.store.gallery(), tx, cancel.clone());
        self.vision = Some(RunningVision { cancel, task });
        app.hub.vision_ok.store(true, Ordering::Relaxed);
    }

    pub async fn stop_vision(&mut self, app: &App) {
        app.hub.vision_ok.store(false, Ordering::Relaxed);
        self.vision_retry = None;
        let Some(v) = self.vision.take() else { return };
        v.cancel.cancel();
        match timeout(STOP_WITHIN, v.task).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::error!("recognition: {e}"),
            Err(_) => tracing::error!("recognition did not stop in time"),
        }
    }

    /// Switches from one set of settings to another.
    pub async fn switch(&mut self, app: &App, new: &Settings, what: Affected) {
        if what.capture {
            self.stop_capture(app).await;
        }
        if what.vision {
            self.stop_vision(app).await;
            app.supervisor.set_engine(None);
        }
        self.converge(app, new).await;
    }

    /// Whether the camera delivers and the encoder works.
    pub async fn proves_itself(&mut self, app: &App) -> bool {
        let (mut frames, mut live) = (app.hub.frames.subscribe(), app.hub.live.is_ready());
        let both = async {
            let a = frames.wait_for(Option::is_some).await.is_ok();
            a && live.wait_for(|r| *r).await.is_ok()
        };
        timeout(PROVE_WITHIN, both).await.unwrap_or(false)
    }
}

/// None when footage can be written.
async fn check_storage(app: &App, dir: &Path, recording: bool) -> Option<Problem> {
    let state = match app.store.storage_state().await {
        // Not taken into use yet: at start, or the disk was away then.
        Ok(StorageState::Unset | StorageState::Missing(_)) => {
            match app.store.use_directory(dir).await {
                Ok(()) => return check_space(app, dir).await,
                Err(e) => Err(e),
            }
        }
        Ok(StorageState::Ready) => return check_space(app, dir).await,
        Err(e) => Err(e),
    };
    match state {
        Err(Error::StorageUnavailable(why)) => {
            tracing::debug!("{why}");
            Some(Problem::new(codes::STORAGE_MISSING).with("path", dir.display().to_string()))
        }
        // Says nothing about the disk. Recording goes on if it runs.
        Err(Error::Unavailable(_)) if recording => None,
        Err(e) => {
            tracing::debug!("storage: {e:#}");
            Some(Problem::detail(codes::STORAGE_FAILED, e).with("path", dir.display().to_string()))
        }
        Ok(()) => None,
    }
}

/// Stops recording while a file can still be finished, and lets it go on only
/// with some room, not to start and stop all the time.
async fn check_space(app: &App, dir: &Path) -> Option<Problem> {
    let s = match app.store.space().await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("free space unknown: {e:#}");
            return None;
        }
    };
    let was_full = app
        .supervisor
        .storage_error()
        .is_some_and(|p| p.code == codes::STORAGE_FULL.code);
    (s.free < if was_full { s.resume_at } else { s.stop_below }).then(|| {
        Problem::new(codes::STORAGE_FULL)
            .with("path", dir.display().to_string())
            .with("free_bytes", s.free)
            .with("resume_at_bytes", s.resume_at)
    })
}

/// Finishes the open recording and lets go of everything.
pub async fn shut_down(app: &App) {
    let mut r = app.supervisor.running.lock().await;
    let mut v = Running {
        vision: r.vision.take(),
        ..Default::default()
    };
    tokio::join!(r.stop_capture(app), v.stop_vision(app));
    // The indexer ends when it has seen everything.
    set(&app.supervisor.segments, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_affected() {
        let old = Settings::default();
        let check = |f: fn(&mut Settings), capture, vision, prove| {
            let mut new = old.clone();
            f(&mut new);
            assert_eq!(
                affected(&old, &new),
                Affected {
                    capture,
                    vision,
                    prove
                }
            );
        };
        check(|_| {}, false, false, false);
        check(|s| s.storage.retention_days = 5, false, false, false);
        check(
            |s| s.storage.data_dir = Some("/x".into()),
            true,
            false,
            false,
        );
        check(|s| s.recording.pre_roll_seconds = 1, true, false, false);
        check(|s| s.video.bitrate_kbps = 1000, true, false, true);
        check(
            |s| s.camera.timezone = Some(chrono_tz::UTC),
            true,
            false,
            true,
        );
        check(|s| s.camera.width = 1280, true, true, true);
        check(|s| s.vision.fps = 3, false, true, false);
        check(
            |s| {
                s.camera.door = Some(cctv_core::NormRect {
                    x: 0.,
                    y: 0.,
                    w: 1.,
                    h: 1.,
                })
            },
            false,
            true,
            false,
        );
    }
}

//! The vision thread: takes the newest frame at a bounded rate and sleeps
//! while nothing happens.
use cctv_core::{Config, Frame, Gallery, MotionState, VisionEvent};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    time::Duration,
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{Instant, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{Engine, pipeline::Pipeline};

/// Analysis rate for people who stand still.
pub(crate) const CALM_FPS: u32 = 2;
/// Looks start so much before they are due, to catch the frame that is.
const EARLY: Duration = Duration::from_millis(10);
/// Without video for this long, live tracks are closed.
const STALL: Duration = Duration::from_secs(5);
/// How long shutdown waits for the receiver to take the last passages.
const LAST_WORDS: Duration = Duration::from_secs(5);
const AFTER_PANIC: Duration = Duration::from_secs(5);

/// Starts analysis on its own blocking thread. Call it inside a Tokio
/// runtime. The task ends after `cancel`, once live tracks are reported, or
/// when capture or the event receiver is gone.
pub fn start(
    engine: Arc<Engine>,
    cfg: &Config,
    frames: watch::Receiver<Option<Arc<Frame>>>,
    motion: watch::Receiver<MotionState>,
    gallery: Gallery,
    events: mpsc::Sender<VisionEvent>,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    let enabled = cfg.vision.enabled;
    let fps = cfg.vision.fps.max(1);
    let mut worker = Worker {
        pipeline: Pipeline::new(engine.clone(), cfg, gallery.clone()),
        fresh: {
            let cfg = cfg.clone();
            Box::new(move || Pipeline::new(engine.clone(), &cfg, gallery.clone()))
        },
        busy: Duration::from_secs(1) / fps,
        calm: Duration::from_secs(1) / fps.min(CALM_FPS),
        frames,
        motion,
        events,
        cancel,
        next: Instant::now(),
        runtime: Handle::current(),
    };
    tokio::task::spawn_blocking(move || {
        if enabled {
            worker.run();
        }
    })
}

enum Wake {
    Frame(Arc<Frame>),
    Stalled,
    Stop,
}

struct Worker {
    pipeline: Pipeline,
    fresh: Box<dyn Fn() -> Pipeline + Send>,
    busy: Duration,
    calm: Duration,
    frames: watch::Receiver<Option<Arc<Frame>>>,
    motion: watch::Receiver<MotionState>,
    events: mpsc::Sender<VisionEvent>,
    cancel: CancellationToken,
    next: Instant,
    runtime: Handle,
}

impl Worker {
    fn run(&mut self) {
        loop {
            let runtime = self.runtime.clone();
            let wake = runtime.block_on(async {
                let cancel = self.cancel.clone();
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Wake::Stop,
                    w = self.wait() => w,
                }
            });
            let events = match wake {
                Wake::Stop => break,
                Wake::Stalled => self.guarded(|p| p.flush()),
                Wake::Frame(frame) => {
                    let motion = self.motion.borrow().clone();
                    let period = if motion.active { self.busy } else { self.calm };
                    // A little early, or timer jitter would skip frames.
                    self.next = Instant::now() + period - EARLY.min(period / 3);
                    let boxes = self.guarded(|p| p.see(&frame, &motion));
                    drop(frame);
                    if !self.send(boxes) {
                        return;
                    }
                    self.guarded(|p| p.study())
                }
            };
            if !self.send(events) {
                return;
            }
        }
        let last = self.guarded(|p| p.flush());
        self.send(last);
    }

    async fn wait(&mut self) -> Wake {
        if !self.pipeline.has_tracks() && self.motion.wait_for(|m| m.active).await.is_err() {
            return Wake::Stop;
        }
        // Motion starting again ends a calm period at once.
        let calm = !self.motion.borrow().active;
        let waiting = self.next > Instant::now();
        tokio::select! {
            _ = sleep_until(self.next), if waiting => {
                // What came meanwhile is old by now; the next one is not.
                self.frames.mark_unchanged();
            }
            _ = std::future::ready(()), if !waiting => {}
            r = self.motion.wait_for(|m| m.active), if calm => if r.is_err() { return Wake::Stop },
        }
        loop {
            match timeout(STALL, self.frames.changed()).await {
                Err(_) => return Wake::Stalled,
                Ok(Err(_)) => return Wake::Stop,
                Ok(Ok(())) => {}
            }
            if let Some(frame) = self.frames.borrow_and_update().clone() {
                return Wake::Frame(frame);
            }
        }
    }

    /// A bug in the analysis must not end the log: start over instead.
    fn guarded(&mut self, f: impl FnOnce(&mut Pipeline) -> Vec<VisionEvent>) -> Vec<VisionEvent> {
        catch_unwind(AssertUnwindSafe(|| f(&mut self.pipeline))).unwrap_or_else(|_| {
            tracing::error!("vision step panicked; restarting analysis in {AFTER_PANIC:?}");
            self.pipeline = (self.fresh)();
            self.next = Instant::now() + AFTER_PANIC;
            vec![]
        })
    }

    /// Passages wait for room, live boxes are dropped when the receiver is
    /// behind. False when nobody listens any more.
    fn send(&self, events: Vec<VisionEvent>) -> bool {
        for event in events {
            let lost = match event {
                VisionEvent::Tracks(_) | VisionEvent::Following(_) => {
                    matches!(
                        self.events.try_send(event),
                        Err(mpsc::error::TrySendError::Closed(_))
                    )
                }
                VisionEvent::Passage(_) => self.runtime.block_on(async {
                    let give_up = async {
                        self.cancel.cancelled().await;
                        tokio::time::sleep(LAST_WORDS).await;
                    };
                    tokio::select! {
                        biased;
                        r = self.events.send(event) => r.is_err(),
                        _ = give_up => {
                            tracing::error!("nobody took the last passages before shutdown");
                            true
                        }
                    }
                }),
            };
            if lost {
                return false;
            }
        }
        true
    }
}

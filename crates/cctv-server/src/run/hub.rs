//! Latest state of capture and vision, and the event stream. Owned by the
//! server, so readers need not care when either restarts.
use super::{devices::Capture, live::LiveHub};
use cctv_core::{CaptureStats, Frame, MotionState};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use tokio::{
    sync::{broadcast, watch},
    task::JoinSet,
};

pub struct Hub {
    pub frames: watch::Sender<Option<Arc<Frame>>>,
    pub motion: watch::Sender<MotionState>,
    pub stats: watch::Sender<CaptureStats>,
    /// From vision to capture: the latest frame with somebody in it.
    pub followed: watch::Sender<u64>,
    pub live: Arc<LiveHub>,
    /// Messages for `/api/events`, as JSON.
    pub events: broadcast::Sender<Arc<str>>,
    pub vision_ok: AtomicBool,
    vision_ms: AtomicU32,
}

impl Default for Hub {
    fn default() -> Self {
        Self {
            frames: watch::channel(None).0,
            motion: watch::channel(MotionState::default()).0,
            stats: watch::channel(CaptureStats::default()).0,
            followed: watch::channel(0).0,
            live: Default::default(),
            events: broadcast::channel(256).0,
            vision_ok: AtomicBool::new(false),
            vision_ms: AtomicU32::new(0),
        }
    }
}

fn relay<T: Clone + Send + Sync + 'static>(
    tasks: &mut JoinSet<()>,
    mut from: watch::Receiver<T>,
    to: watch::Sender<T>,
) {
    tasks.spawn(async move {
        loop {
            let v = from.borrow_and_update().clone();
            to.send_replace(v);
            if from.changed().await.is_err() {
                break;
            }
        }
    });
}

impl Hub {
    /// Relays until the returned set is dropped.
    pub fn attach(&self, c: &Capture) -> JoinSet<()> {
        let mut tasks = JoinSet::new();
        relay(&mut tasks, c.frames.clone(), self.frames.clone());
        relay(&mut tasks, c.motion.clone(), self.motion.clone());
        relay(&mut tasks, c.stats.clone(), self.stats.clone());
        // The only one towards capture, which never waits for it.
        relay(&mut tasks, self.followed.subscribe(), c.followed.clone());
        let (live, feed) = (self.live.clone(), c.live.clone());
        tasks.spawn(async move { live.follow(feed).await });
        tasks
    }

    pub fn capture_gone(&self) {
        self.frames.send_replace(None);
        self.motion.send_replace(MotionState::default());
        self.stats.send_replace(CaptureStats::default());
        self.followed.send_replace(0);
        self.live.reset(None);
    }

    pub fn publish(&self, message: String) {
        // Nobody listening is fine.
        let _ = self.events.send(message.into());
    }

    /// Moving average of the time from exposure to result.
    pub fn saw_analysis(&self, ms: f32) {
        let old = f32::from_bits(self.vision_ms.load(Ordering::Relaxed));
        let new = if old == 0.0 { ms } else { old * 0.9 + ms * 0.1 };
        self.vision_ms.store(new.to_bits(), Ordering::Relaxed);
    }
    pub fn vision_ms(&self) -> f32 {
        f32::from_bits(self.vision_ms.load(Ordering::Relaxed))
    }
}

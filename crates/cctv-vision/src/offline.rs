//! The worker's schedule driven by capture time instead of the clock on the
//! wall, so that clips can be analysed faster than real time and with the same
//! result every time. For crates/cctv-bench.
use cctv_core::{Config, Frame, Gallery, MotionState, VisionEvent};
use chrono::{DateTime, TimeDelta, Utc};
use std::sync::Arc;

use crate::{
    engine::Eyes,
    pipeline::{Pipeline, Probe},
    worker::CALM_FPS,
};

/// The worker takes the newest frame when its time has come, which is about as
/// often early as late.
const EARLY: TimeDelta = TimeDelta::milliseconds(15);

pub struct Stepper {
    pub pipeline: Pipeline,
    busy: TimeDelta,
    calm: TimeDelta,
    next: Option<DateTime<Utc>>,
    calmed: bool,
}

impl Stepper {
    pub fn new(engine: Arc<dyn Eyes>, cfg: &Config, gallery: Gallery) -> Self {
        let fps = cfg.vision.fps.max(1);
        let period = |fps: u32| TimeDelta::microseconds(1_000_000 / i64::from(fps));
        let mut pipeline = Pipeline::new(engine, cfg, gallery);
        pipeline.probe = Some(Box::<Probe>::default());
        Self {
            pipeline,
            busy: period(fps),
            calm: period(fps.min(CALM_FPS)),
            next: None,
            calmed: false,
        }
    }

    /// Analyses the frame if the worker would; `None` when it would sleep.
    pub fn offer(&mut self, frame: &Arc<Frame>, motion: &MotionState) -> Option<Vec<VisionEvent>> {
        if !self.pipeline.has_tracks() && !motion.active {
            return None;
        }
        let waiting = self.next.is_some_and(|t| frame.captured_at + EARLY < t);
        if waiting && !(self.calmed && motion.active) {
            return None;
        }
        self.calmed = !motion.active;
        self.next = Some(frame.captured_at + if motion.active { self.busy } else { self.calm });
        Some(self.pipeline.step(frame, motion))
    }

    pub fn finish(&mut self) -> Vec<VisionEvent> {
        self.pipeline.flush()
    }
}

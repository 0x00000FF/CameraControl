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
    /// Other than zero, looks come a frame early or late by chance, or a frame
    /// is left out at full rate. Which frames are looked at decides much, so
    /// rules are compared over several such seeds.
    pub jitter: u64,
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
            jitter: 0,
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
        let wait = if motion.active { self.busy } else { self.calm };
        self.next = Some(frame.captured_at + wait + self.chance(frame.seq, wait));
        Some(self.pipeline.step(frame, motion))
    }

    fn chance(&self, seq: u64, wait: TimeDelta) -> TimeDelta {
        const FRAME: TimeDelta = TimeDelta::milliseconds(33);
        let dice = (seq ^ (self.jitter << 32)).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40;
        match dice % 30 {
            _ if self.jitter == 0 => TimeDelta::zero(),
            0..3 if wait <= FRAME * 3 / 2 => FRAME,
            _ if wait <= FRAME * 3 / 2 => TimeDelta::zero(),
            0..10 => -FRAME,
            20.. => FRAME,
            _ => TimeDelta::zero(),
        }
    }

    pub fn finish(&mut self) -> Vec<VisionEvent> {
        self.pipeline.flush()
    }
}

//! The seam to the camera and the models, so that tests and fake mode can
//! stand in for both.
use super::evidence::Attest;
use anyhow::Result;
use cctv_capture::{CameraInfo, EncoderInfo};
use cctv_core::{
    CaptureStats, Config, FaceSample, Frame, Gallery, LiveFeed, MotionState, SegmentClosed,
    VisionEvent, config::BootConfig,
};
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, sync::Arc};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

pub struct Capture {
    pub frames: watch::Receiver<Option<Arc<Frame>>>,
    pub motion: watch::Receiver<MotionState>,
    pub live: LiveFeed,
    pub stats: watch::Receiver<CaptureStats>,
    /// Takes `VisionEvent::Following`.
    pub followed: watch::Sender<u64>,
    /// Resolves when the open recording is finished and the camera released.
    /// The token must be cancelled first.
    pub join: BoxFuture<'static, ()>,
}

pub type Frames = watch::Receiver<Option<Arc<Frame>>>;

pub trait Recognizer: Send + Sync {
    /// Blocks.
    fn analyze_image(&self, image: &[u8]) -> Result<Vec<FaceSample>>;
    fn start(
        self: Arc<Self>,
        cfg: &Config,
        frames: Frames,
        motion: watch::Receiver<MotionState>,
        gallery: Gallery,
        events: mpsc::Sender<VisionEvent>,
        cancel: CancellationToken,
    ) -> JoinHandle<()>;
}

/// All but `start_capture` may block.
pub trait Devices: Send + Sync {
    fn start_capture(
        &self,
        cfg: &Config,
        segments: mpsc::Sender<SegmentClosed>,
        cancel: CancellationToken,
    ) -> Result<Capture>;
    fn load_vision(&self, cfg: &Config) -> Result<Arc<dyn Recognizer>>;
    fn cameras(&self) -> Vec<CameraInfo>;
    /// As in docs/API.md.
    fn controls(&self, camera: &Path) -> Result<Value>;
    fn set_controls(&self, camera: &Path, values: &BTreeMap<String, i64>) -> Result<()>;
    fn encoders(&self, boot: &BootConfig) -> Vec<EncoderInfo>;
    fn attest(&self) -> Result<Arc<dyn Attest>>;
}

pub struct Real;

impl Recognizer for cctv_vision::Engine {
    fn analyze_image(&self, image: &[u8]) -> Result<Vec<FaceSample>> {
        cctv_vision::Engine::analyze_image(self, image)
    }
    fn start(
        self: Arc<Self>,
        cfg: &Config,
        frames: Frames,
        motion: watch::Receiver<MotionState>,
        gallery: Gallery,
        events: mpsc::Sender<VisionEvent>,
        cancel: CancellationToken,
    ) -> JoinHandle<()> {
        cctv_vision::start(self, cfg, frames, motion, gallery, events, cancel)
    }
}

impl Devices for Real {
    fn start_capture(
        &self,
        cfg: &Config,
        segments: mpsc::Sender<SegmentClosed>,
        cancel: CancellationToken,
    ) -> Result<Capture> {
        let h = cctv_capture::start(cfg, segments, cancel)?;
        Ok(Capture {
            frames: h.frames.clone(),
            motion: h.motion.clone(),
            live: h.live.clone(),
            stats: h.stats.clone(),
            followed: h.followed.clone(),
            join: Box::pin(h.join()),
        })
    }
    fn load_vision(&self, cfg: &Config) -> Result<Arc<dyn Recognizer>> {
        Ok(Arc::new(cctv_vision::Engine::new(cfg)?))
    }
    fn cameras(&self) -> Vec<CameraInfo> {
        cctv_capture::list_cameras()
    }
    fn controls(&self, camera: &Path) -> Result<Value> {
        Ok(serde_json::to_value(cctv_capture::controls(camera)?)?)
    }
    fn set_controls(&self, camera: &Path, values: &BTreeMap<String, i64>) -> Result<()> {
        cctv_capture::set_controls(camera, values)
    }
    fn encoders(&self, boot: &BootConfig) -> Vec<EncoderInfo> {
        cctv_capture::probe_encoders(boot)
    }
    fn attest(&self) -> Result<Arc<dyn Attest>> {
        super::evidence::real()
    }
}

use arc_swap::ArcSwap;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::{broadcast, watch};

pub const EMBEDDING_DIM: usize = 128;
/// L2-normalised SFace feature.
pub type Embedding = [f32; EMBEDDING_DIM];

/// Rectangle in 0..1 frame coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Decoded NV12 frame, timestamp already burned in. Tightly packed:
/// `width*height` luma bytes, then `width*height/2` interleaved CbCr.
/// Limited range BT.601 unless noted otherwise by capture.
pub struct Frame {
    pub seq: u64,
    /// Wall-clock time of exposure from the kernel buffer timestamp, not of processing.
    pub captured_at: DateTime<Utc>,
    pub width: u32,
    pub height: u32,
    pub nv12: Vec<u8>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MotionState {
    pub active: bool,
    /// Vision is following somebody, moving or not. Keeps recording going.
    pub person: bool,
    pub score: f32,
    pub regions: Vec<NormRect>,
}

/// One fMP4 fragment (moof+mdat). `keyframe` marks a safe join point.
#[derive(Clone)]
pub struct LiveChunk {
    pub keyframe: bool,
    pub data: Bytes,
}

/// Live fMP4. A viewer sends `init`, then chunks starting at a keyframe.
/// `init` is None until the encoder is up and changes if it restarts;
/// viewers must then be disconnected so they rejoin.
#[derive(Clone)]
pub struct LiveFeed {
    pub init: watch::Receiver<Option<Bytes>>,
    pub chunks: broadcast::Sender<LiveChunk>,
}

/// A finished recording file, playable on its own.
#[derive(Debug, Clone)]
pub struct SegmentClosed {
    pub path: PathBuf,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub bytes: u64,
    pub had_motion: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct CaptureStats {
    pub online: bool,
    /// Footage is being written to disk right now.
    pub recording: bool,
    pub fps: f32,
    pub frames: u64,
    pub dropped: u64,
    pub encoder: String,
    pub restarts: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrackBox {
    pub track_id: u64,
    pub body: Option<NormRect>,
    pub face: Option<NormRect>,
    pub person_id: Option<i64>,
    pub similarity: Option<f32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TrackUpdate {
    pub seq: u64,
    pub captured_at: DateTime<Utc>,
    pub tracks: Vec<TrackBox>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    In,
    Out,
    Unknown,
}

/// One person passing, emitted once when the track ends.
pub struct Passage {
    pub track_id: u64,
    /// Other tracks that turned out to be the same person, lost for a moment.
    /// Their boxes went out under these ids and belong to this passage.
    pub joined_track_ids: Vec<u64>,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub direction: Direction,
    pub person_id: Option<i64>,
    pub similarity: Option<f32>,
    /// Best-quality face; None when no usable face was seen.
    pub face: Option<FaceSample>,
    /// Full frame JPEG at the best moment.
    pub snapshot_jpeg: Vec<u8>,
}

pub struct FaceSample {
    pub embedding: Embedding,
    /// 0..1, combining size, sharpness, exposure, frontality and detector score.
    pub quality: f32,
    pub crop_jpeg: Vec<u8>,
}

pub enum VisionEvent {
    Tracks(TrackUpdate),
    /// Somebody is certainly in this frame (`Frame::seq`): keep recording.
    Following(u64),
    Passage(Box<Passage>),
}

#[derive(Clone)]
pub struct GalleryEntry {
    pub person_id: i64,
    pub embedding: Embedding,
}

/// Known and temporary people. Store replaces the whole vector on change;
/// vision reads it lock-free for every match.
pub type Gallery = Arc<ArcSwap<Vec<GalleryEntry>>>;

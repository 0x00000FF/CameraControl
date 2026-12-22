use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, path::{Path, PathBuf}};

use crate::types::NormRect;

/// Loaded from a TOML file. Paths have no defaults on purpose: the operator
/// must say where footage goes.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub storage: Storage,
    pub database: Database,
    pub models: Models,
    #[serde(default)]
    pub server: Server,
    pub camera: Camera,
    #[serde(default)]
    pub encoder: Encoder,
    #[serde(default)]
    pub recording: Recording,
    #[serde(default)]
    pub motion: Motion,
    #[serde(default)]
    pub vision: Vision,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Storage {
    /// Root for recordings and snapshots. Required.
    pub data_dir: PathBuf,
    /// 32-byte key file encrypting face embeddings. Required.
    /// Created with mode 0600 on first start if absent.
    pub key_file: PathBuf,
    #[serde(default = "d_retention")]
    pub retention_days: u32,
    /// Oldest footage is deleted early when free space drops below this.
    #[serde(default = "d_min_free")]
    pub min_free_gb: u64,
    /// Unregistered visitors' embeddings are erased after this long.
    #[serde(default = "d_unknown_ttl")]
    pub unknown_face_ttl_hours: u32,
}
fn d_retention() -> u32 { 30 }
fn d_min_free() -> u64 { 50 }
fn d_unknown_ttl() -> u32 { 24 }

impl Storage {
    pub fn recordings_dir(&self) -> PathBuf { self.data_dir.join("recordings") }
    pub fn snapshots_dir(&self) -> PathBuf { self.data_dir.join("snapshots") }
}

/// No Debug: the URL may hold a password.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Database {
    /// PostgreSQL URL. Required, or given by `CCTV_DATABASE_URL`, which wins.
    #[serde(default)]
    pub url: String,
}
impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("Database { url: <redacted> }") }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Models {
    /// Directory holding the ONNX files from scripts/fetch-models.sh. Required.
    pub dir: PathBuf,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Server {
    pub listen: SocketAddr,
    /// URL users open, e.g. "https://cctv.tailnet.ts.net". Its host is the
    /// WebAuthn RP ID; passkeys are off when unset. Changing the host
    /// invalidates registered passkeys.
    pub public_url: Option<String>,
    /// Extra allowed Origins, e.g. "https://cctv.tailnet.ts.net".
    pub allowed_origins: Vec<String>,
    pub secure_cookie: bool,
    pub session_hours: u32,
}
impl Default for Server {
    fn default() -> Self {
        Self {
            listen: ([127, 0, 0, 1], 8080).into(),
            public_url: None,
            allowed_origins: vec![],
            secure_cookie: false,
            session_hours: 12,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Camera {
    pub device: PathBuf,
    #[serde(default = "d_cam_name")]
    pub name: String,
    #[serde(default = "d_width")]
    pub width: u32,
    #[serde(default = "d_height")]
    pub height: u32,
    #[serde(default = "d_fps")]
    pub fps: u32,
    #[serde(default = "d_tz")]
    pub timezone: chrono_tz::Tz,
    /// Door area; decides entry versus exit.
    #[serde(default)]
    pub door: Option<NormRect>,
}
fn d_cam_name() -> String { "CAM-01".into() }
fn d_width() -> u32 { 1920 }
fn d_height() -> u32 { 1080 }
fn d_fps() -> u32 { 30 }
fn d_tz() -> chrono_tz::Tz { chrono_tz::Asia::Seoul }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EncoderKind { Auto, Vaapi, X264 }

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Encoder {
    pub kind: EncoderKind,
    pub vaapi_device: PathBuf,
    pub ffmpeg: PathBuf,
    pub bitrate_kbps: u32,
    pub segment_seconds: u32,
}
impl Default for Encoder {
    fn default() -> Self {
        Self {
            kind: EncoderKind::Auto,
            vaapi_device: "/dev/dri/renderD128".into(),
            ffmpeg: "ffmpeg".into(),
            bitrate_kbps: 4000,
            segment_seconds: 60,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordingMode {
    /// Record only around motion.
    Motion,
    /// Record around the clock.
    Continuous,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Recording {
    pub mode: RecordingMode,
    /// Footage kept from before motion began.
    pub pre_roll_seconds: u32,
    /// Recording goes on this long after motion ends.
    pub post_roll_seconds: u32,
}
impl Default for Recording {
    fn default() -> Self {
        Self { mode: RecordingMode::Motion, pre_roll_seconds: 5, post_roll_seconds: 10 }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Motion {
    /// Fraction of changed blocks that counts as motion.
    pub threshold: f32,
    pub hold_ms: u64,
}
impl Default for Motion {
    fn default() -> Self { Self { threshold: 0.004, hold_ms: 3000 } }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Vision {
    pub enabled: bool,
    /// Analysis rate while motion is active.
    pub fps: u32,
    pub threads: usize,
    /// Cosine similarity for SFace; 0.363 is the published operating point.
    pub match_threshold: f32,
    pub min_face_px: u32,
    /// A track unseen this long is finished and logged.
    pub track_timeout_ms: u64,
}
impl Default for Vision {
    fn default() -> Self {
        Self { enabled: true, fps: 10, threads: 4, match_threshold: 0.40, min_face_px: 48, track_timeout_ms: 2000 }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let s = std::fs::read_to_string(path).with_context(|| format!("reading config {}", path.display()))?;
        // Drop the source text from errors: it could quote the database URL.
        let mut c: Config = toml::from_str(&s)
            .map_err(|e| anyhow::anyhow!("{}", e.message()))
            .with_context(|| format!("parsing config {}", path.display()))?;
        if let Ok(url) = std::env::var("CCTV_DATABASE_URL") { c.database.url = url; }
        ensure!(!c.database.url.is_empty(), "database.url is required");
        ensure!(c.storage.data_dir.is_absolute(), "storage.data_dir must be absolute");
        ensure!(!c.storage.key_file.starts_with(&c.storage.data_dir), "storage.key_file must live outside storage.data_dir");
        ensure!(c.camera.width % 2 == 0 && c.camera.height % 2 == 0 && c.camera.fps > 0, "invalid camera geometry");
        Ok(c)
    }
}

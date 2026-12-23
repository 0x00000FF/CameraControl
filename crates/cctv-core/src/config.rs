use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
};

use crate::types::NormRect;

/// Everything the capture, vision and store crates need, assembled from
/// [`BootConfig`] and [`Settings`]. `load` reads it whole from one file, for
/// tests and development tools only.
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
fn d_retention() -> u32 {
    30
}
fn d_min_free() -> u64 {
    50
}
fn d_unknown_ttl() -> u32 {
    24
}

impl Storage {
    pub fn recordings_dir(&self) -> PathBuf {
        self.data_dir.join("recordings")
    }
    pub fn snapshots_dir(&self) -> PathBuf {
        self.data_dir.join("snapshots")
    }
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
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Database { url: <redacted> }")
    }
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
    /// V4L2 controls by v4l2-ctl name, e.g. brightness; applied on every open.
    #[serde(default)]
    pub controls: BTreeMap<String, i64>,
}
fn d_cam_name() -> String {
    "CAM-01".into()
}
fn d_width() -> u32 {
    1920
}
fn d_height() -> u32 {
    1080
}
fn d_fps() -> u32 {
    30
}
fn d_tz() -> chrono_tz::Tz {
    system_timezone()
}

/// The host's zone: `TZ`, then /etc/localtime, then /etc/timezone, else UTC.
pub fn system_timezone() -> chrono_tz::Tz {
    let parse = |s: &str| s.trim().trim_start_matches(':').parse().ok();
    std::env::var("TZ")
        .ok()
        .and_then(|s| parse(&s))
        .or_else(|| {
            let link = std::fs::canonicalize("/etc/localtime").ok()?;
            parse(link.to_str()?.split_once("zoneinfo/")?.1)
        })
        .or_else(|| parse(&std::fs::read_to_string("/etc/timezone").ok()?))
        .unwrap_or(chrono_tz::UTC)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EncoderKind {
    Auto,
    Vaapi,
    /// Software encoding: libx264, libx265 or SVT-AV1 by codec.
    #[serde(alias = "x264")]
    Software,
}

/// Container is always MP4, which browsers can play and seek.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Encoder {
    pub kind: EncoderKind,
    pub vaapi_device: PathBuf,
    /// Never settable through the API: it names a program to run.
    pub ffmpeg: PathBuf,
    pub codec: VideoCodec,
    pub bitrate_kbps: u32,
    pub segment_seconds: u32,
}
impl Default for Encoder {
    fn default() -> Self {
        Self {
            kind: EncoderKind::Auto,
            vaapi_device: "/dev/dri/renderD128".into(),
            ffmpeg: "ffmpeg".into(),
            codec: VideoCodec::H264,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
        Self {
            mode: RecordingMode::Motion,
            pre_roll_seconds: 5,
            post_roll_seconds: 10,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Motion {
    /// Fraction of changed blocks that counts as motion.
    pub threshold: f32,
    pub hold_ms: u64,
}
impl Default for Motion {
    fn default() -> Self {
        Self {
            threshold: 0.004,
            hold_ms: 3000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Vision {
    pub enabled: bool,
    /// Analysis rate while motion is active.
    pub fps: u32,
    pub threads: usize,
    /// Cosine similarity for SFace. The published operating point of 0.363
    /// names too many strangers for an entry log.
    pub match_threshold: f32,
    pub min_face_px: u32,
    /// A track unseen this long is finished and logged.
    pub track_timeout_ms: u64,
    /// Where nobody is ever followed or logged, such as glass that mirrors
    /// people or a screen that shows them. In 0..1 frame coordinates.
    pub ignore: Vec<NormRect>,
}
impl Default for Vision {
    fn default() -> Self {
        Self {
            enabled: true,
            fps: 15,
            threads: 4,
            match_threshold: 0.50,
            min_face_px: 48,
            track_timeout_ms: 2000,
            ignore: vec![],
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let s = std::fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        // Drop the source text from errors: it could quote the database URL.
        let mut c: Config = toml::from_str(&s)
            .map_err(|e| anyhow::anyhow!("{}", e.message()))
            .with_context(|| format!("parsing config {}", path.display()))?;
        if let Ok(url) = std::env::var("CCTV_DATABASE_URL") {
            c.database.url = url;
        }
        ensure!(!c.database.url.is_empty(), "database.url is required");
        ensure!(
            c.storage.data_dir.is_absolute(),
            "storage.data_dir must be absolute"
        );
        ensure!(
            !c.storage.key_file.starts_with(&c.storage.data_dir),
            "storage.key_file must live outside storage.data_dir"
        );
        ensure!(
            c.camera.width.is_multiple_of(2)
                && c.camera.height.is_multiple_of(2)
                && c.camera.fps > 0,
            "invalid camera geometry"
        );
        Ok(c)
    }
}

/// The config file: only what the server needs before it can reach the
/// database. Everything else is [`Settings`], edited in the admin screen.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BootConfig {
    pub database: Database,
    pub models: Models,
    /// See [`Storage::key_file`].
    pub key_file: PathBuf,
    /// Footage may only be placed below these directories. Limits what a
    /// signed-in administrator can make the server write to.
    pub storage_roots: Vec<PathBuf>,
    #[serde(default)]
    pub server: Server,
    #[serde(default = "d_ffmpeg")]
    pub ffmpeg: PathBuf,
}
fn d_ffmpeg() -> PathBuf {
    "ffmpeg".into()
}

impl BootConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let s = std::fs::read_to_string(path)
            .with_context(|| format!("reading config {}", path.display()))?;
        let mut c: BootConfig = toml::from_str(&s)
            .map_err(|e| anyhow::anyhow!("{}", e.message()))
            .with_context(|| format!("parsing config {}", path.display()))?;
        if let Ok(url) = std::env::var("CCTV_DATABASE_URL") {
            c.database.url = url;
        }
        ensure!(!c.database.url.is_empty(), "database.url is required");
        ensure!(!c.storage_roots.is_empty(), "storage_roots is required");
        ensure!(
            c.storage_roots.iter().all(|r| r.is_absolute()),
            "storage_roots must be absolute"
        );
        Ok(c)
    }
}

/// Operator settings, stored in the database and edited in the admin screen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub camera: CameraSettings,
    pub storage: StorageSettings,
    pub video: VideoSettings,
    pub recording: Recording,
    pub motion: Motion,
    pub vision: Vision,
    pub timestamping: Timestamping,
}

/// External proof of when a recording existed. Off by default: it is the one
/// feature that contacts outside services. Only a SHA-256 digest is sent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Timestamping {
    pub enabled: bool,
    /// Every enabled service stamps every recording.
    pub services: Vec<TimestampService>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimestampService {
    /// Stable identifier chosen on creation; proofs refer to it.
    pub id: String,
    pub name: String,
    pub kind: TimestampKind,
    /// TSA endpoint, or OpenTimestamps calendar.
    pub url: String,
    pub enabled: bool,
    /// PEM root for a TSA that public trust stores do not know.
    #[serde(default)]
    pub ca_pem: Option<String>,
    /// For a TSA that needs a login; only with `Rfc3161`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<TimestampAuth>,
}

/// Holds secrets: must not leave the server, and `Debug` does not show them.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TimestampAuth {
    /// HTTP Basic.
    Basic { username: String, password: String },
    /// TLS client certificate, chain included, and its unencrypted key.
    ClientCert { cert_pem: String, key_pem: String },
}
impl std::fmt::Debug for TimestampAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Basic { .. } => "Basic(<redacted>)",
            Self::ClientCert { .. } => "ClientCert(<redacted>)",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimestampKind {
    Rfc3161,
    OpenTimestamps,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CameraSettings {
    /// None until chosen; nothing is captured before that.
    pub device: Option<PathBuf>,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// None follows the system time zone.
    pub timezone: Option<chrono_tz::Tz>,
    pub door: Option<NormRect>,
    pub controls: BTreeMap<String, i64>,
}
impl Default for CameraSettings {
    fn default() -> Self {
        Self {
            device: None,
            name: d_cam_name(),
            width: d_width(),
            height: d_height(),
            fps: d_fps(),
            timezone: None,
            door: None,
            controls: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageSettings {
    /// None until chosen; nothing is recorded before that.
    pub data_dir: Option<PathBuf>,
    pub retention_days: u32,
    pub min_free_gb: u64,
    pub unknown_face_ttl_hours: u32,
}
impl Default for StorageSettings {
    fn default() -> Self {
        Self {
            data_dir: None,
            retention_days: d_retention(),
            min_free_gb: d_min_free(),
            unknown_face_ttl_hours: d_unknown_ttl(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VideoSettings {
    pub codec: VideoCodec,
    pub encoder: EncoderKind,
    pub vaapi_device: PathBuf,
    pub bitrate_kbps: u32,
    pub segment_seconds: u32,
}
impl Default for VideoSettings {
    fn default() -> Self {
        let e = Encoder::default();
        Self {
            codec: e.codec,
            encoder: e.kind,
            vaapi_device: e.vaapi_device,
            bitrate_kbps: e.bitrate_kbps,
            segment_seconds: e.segment_seconds,
        }
    }
}

impl Config {
    /// None while the camera or the storage directory is not chosen yet.
    pub fn assemble(boot: &BootConfig, s: &Settings) -> Option<Self> {
        let (device, data_dir) = (s.camera.device.clone()?, s.storage.data_dir.clone()?);
        let (cam, st, v) = (&s.camera, &s.storage, &s.video);
        Some(Self {
            storage: Storage {
                data_dir,
                key_file: boot.key_file.clone(),
                retention_days: st.retention_days,
                min_free_gb: st.min_free_gb,
                unknown_face_ttl_hours: st.unknown_face_ttl_hours,
            },
            database: boot.database.clone(),
            models: boot.models.clone(),
            server: boot.server.clone(),
            camera: Camera {
                device,
                name: cam.name.clone(),
                width: cam.width,
                height: cam.height,
                fps: cam.fps,
                timezone: cam.timezone.unwrap_or_else(system_timezone),
                door: cam.door,
                controls: cam.controls.clone(),
            },
            encoder: Encoder {
                kind: v.encoder,
                vaapi_device: v.vaapi_device.clone(),
                ffmpeg: boot.ffmpeg.clone(),
                codec: v.codec,
                bitrate_kbps: v.bitrate_kbps,
                segment_seconds: v.segment_seconds,
            },
            recording: s.recording.clone(),
            motion: s.motion.clone(),
            vision: s.vision.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TOML, as this crate has no JSON; the derived code is the same.
    #[test]
    fn timestamp_auth_is_optional_and_not_shown() {
        const OLD: &str =
            "id='a'\nname='A'\nkind='rfc3161'\nurl='https://tsa.example'\nenabled=true\n";
        let old: TimestampService = toml::from_str(OLD).unwrap();
        assert_eq!(old.auth, None);
        // So that an earlier version can still read it.
        assert!(!toml::to_string(&old).unwrap().contains("auth"));
        for (auth, secret) in [
            ("type='basic'\nusername='u'\npassword='hush'", "hush"),
            ("type='client_cert'\ncert_pem='c'\nkey_pem='hush'", "hush"),
        ] {
            let s: TimestampService = toml::from_str(&format!("{OLD}[auth]\n{auth}")).unwrap();
            assert!(!format!("{s:?}").contains(secret));
            assert_eq!(
                toml::from_str::<TimestampService>(&toml::to_string(&s).unwrap()).unwrap(),
                s
            );
        }
        assert!(
            toml::from_str::<TimestampService>(&format!("{OLD}[auth]\ntype='digest'")).is_err()
        );
    }

    #[test]
    fn timezone_follows_system_unless_set() {
        let boot: BootConfig = toml::from_str(
            "key_file='/k'\nstorage_roots=['/srv']\n[database]\nurl='postgresql:///x'\n[models]\ndir='/m'",
        )
        .unwrap();
        let mut s = Settings::default();
        assert!(Config::assemble(&boot, &s).is_none());
        s.camera.device = Some("/dev/video0".into());
        s.storage.data_dir = Some("/srv/x".into());
        assert_eq!(
            Config::assemble(&boot, &s).unwrap().camera.timezone,
            system_timezone()
        );
        s.camera.timezone = Some(chrono_tz::Asia::Seoul);
        assert_eq!(
            Config::assemble(&boot, &s).unwrap().camera.timezone,
            chrono_tz::Asia::Seoul
        );
    }
}

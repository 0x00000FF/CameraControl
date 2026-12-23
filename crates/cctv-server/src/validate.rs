//! Checks of settings from the admin screen. None of these values may reach
//! a command line unchecked, since programs read some as options.
use crate::{
    error::{Code, Fields, Problem, codes},
    run::devices::Devices,
};
use cctv_core::{
    NormRect,
    config::{EncoderKind, Settings, TimestampAuth, TimestampKind, TimestampService},
};
use cctv_store::{PathError, Roots};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    fmt::Display,
    path::Path,
};
use url::Url;

/// Areas without vision; more would be a sign of a wrong tool for the job.
pub const MAX_IGNORE: usize = 16;

#[derive(Default)]
struct Found(Fields);
impl Found {
    fn add(&mut self, field: impl Into<String>, p: Problem) {
        self.0.entry(field.into()).or_insert(p);
    }
    fn code(&mut self, field: impl Into<String>, c: Code) {
        self.add(field, Problem::new(c));
    }
    fn within<T: PartialOrd + Display + Into<Value>>(&mut self, field: &str, v: T, min: T, max: T) {
        // Also refuses NaN.
        if !(v >= min && v <= max) {
            self.add(
                field,
                Problem::new(codes::OUT_OF_RANGE)
                    .with("min", min)
                    .with("max", max),
            );
        }
    }
    /// Inside the frame and not empty; a little slack for rounding in the
    /// browser.
    fn rect(&mut self, field: &str, r: NormRect) {
        let inside = [r.x, r.y, r.w, r.h].iter().all(|v| (0.0..=1.0).contains(v))
            && r.w > 0.0
            && r.h > 0.0
            && r.x + r.w <= 1.001
            && r.y + r.h <= 1.001;
        if !inside {
            self.add(
                field,
                Problem::new(codes::OUT_OF_RANGE)
                    .with("min", 0)
                    .with("max", 1),
            );
        }
    }
    fn text(&mut self, field: &str, v: &str, max: usize) {
        if let Err(e) = crate::util::name(v, field, max) {
            self.add(field, e.into_problem());
        }
    }
}

/// f32 in JSON would show as 0.0005000000237.
fn f(v: f32) -> f64 {
    v.to_string().parse().unwrap_or(f64::NAN)
}

/// Blocks. What did not change is not checked against the hardware, so that
/// an unplugged camera does not stand in the way of other settings.
pub fn settings(devices: &dyn Devices, roots: &Roots, old: &Settings, new: &Settings) -> Fields {
    let mut e = Found::default();
    let (c, was) = (&new.camera, &old.camera);
    e.text("camera.name", &c.name, 40);
    let shape =
        |c: &cctv_core::config::CameraSettings| (c.device.clone(), c.width, c.height, c.fps);
    if let Some(device) = &c.device
        && shape(c) != shape(was)
    {
        let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_owned());
        let all = devices.cameras();
        match all
            .iter()
            .find(|x| x.device == *device || real(&x.device) == real(device))
        {
            // Plugged out, but not newly chosen.
            None if c.device == was.device => size_unknown(&mut e, new),
            None => e.code("camera.device", codes::UNKNOWN_CAMERA),
            Some(x) => {
                let sizes: Vec<_> = x
                    .formats
                    .iter()
                    .filter(|x| (x.width, x.height) == (c.width, c.height))
                    .collect();
                if sizes.is_empty() {
                    let offered: Vec<String> = x
                        .formats
                        .iter()
                        .map(|x| format!("{}x{}", x.width, x.height))
                        .collect();
                    e.add(
                        "camera.width",
                        Problem::new(codes::UNSUPPORTED_SIZE).with("sizes", offered),
                    );
                } else if !sizes.iter().any(|x| x.fps.contains(&c.fps)) {
                    let offered: Vec<u32> = sizes.iter().flat_map(|x| x.fps.clone()).collect();
                    e.add(
                        "camera.fps",
                        Problem::new(codes::UNSUPPORTED_FPS).with("fps", offered),
                    );
                }
            }
        }
    } else if c.device.is_none() {
        size_unknown(&mut e, new);
    }
    if c.controls != was.controls
        && let Some(device) = &c.device
        && !e.0.contains_key("camera.device")
        && let Ok(known) = devices.controls(device)
    {
        controls(&mut e, &c.controls, &known);
    }
    if let Some(d) = c.door {
        e.rect("camera.door", d);
    }

    let s = &new.storage;
    e.within("storage.retention_days", s.retention_days, 1, 3650);
    e.within(
        "storage.unknown_face_ttl_hours",
        s.unknown_face_ttl_hours,
        1,
        720,
    );
    e.within("storage.min_free_gb", s.min_free_gb, 1, 1_000_000);
    if let Some(dir) = &s.data_dir {
        let moved = s.data_dir != old.storage.data_dir;
        match roots.resolve(dir) {
            Err(p) if moved => e.add("storage.data_dir", path_problem(p)),
            Err(_) => {}
            Ok(_) if moved && let Err(p) = roots.check_storage(dir) => {
                e.add("storage.data_dir", path_problem(p))
            }
            Ok(real) => {
                if let Some(total) = disk_size(roots, &real)
                    && s.min_free_gb.saturating_mul(1_000_000_000) >= total
                {
                    let gb = total / 1_000_000_000;
                    e.add(
                        "storage.min_free_gb",
                        Problem::new(codes::DISK_TOO_SMALL).with("total_gb", gb),
                    );
                }
            }
        }
    }

    let v = &new.video;
    e.within("video.bitrate_kbps", v.bitrate_kbps, 500, 50_000);
    e.within("video.segment_seconds", v.segment_seconds, 10, 600);
    if v.vaapi_device != old.video.vaapi_device
        || (v.encoder == EncoderKind::Vaapi && old.video.encoder != v.encoder)
    {
        let number = v
            .vaapi_device
            .to_str()
            .and_then(|p| p.strip_prefix("/dev/dri/renderD"));
        let plain = number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if !(plain && v.vaapi_device.exists()) {
            e.code("video.vaapi_device", codes::UNKNOWN_DEVICE);
        }
    }

    e.within(
        "recording.pre_roll_seconds",
        new.recording.pre_roll_seconds,
        0,
        30,
    );
    e.within(
        "recording.post_roll_seconds",
        new.recording.post_roll_seconds,
        1,
        300,
    );
    e.within("motion.threshold", f(new.motion.threshold), 0.0005, 0.5);
    e.within("motion.hold_ms", new.motion.hold_ms, 500, 60_000);
    let v = &new.vision;
    e.within("vision.fps", v.fps, 1, 30);
    e.within("vision.threads", v.threads, 1, 64);
    e.within("vision.match_threshold", f(v.match_threshold), 0.3, 0.9);
    e.within("vision.min_face_px", v.min_face_px, 20, 400);
    e.within("vision.track_timeout_ms", v.track_timeout_ms, 500, 30_000);
    if v.ignore.len() > MAX_IGNORE {
        e.add(
            "vision.ignore",
            Problem::new(codes::OUT_OF_RANGE)
                .with("min", 0)
                .with("max", MAX_IGNORE),
        );
    }
    for (i, r) in v.ignore.iter().enumerate() {
        e.rect(&format!("vision.ignore.{i}"), *r);
    }

    let mut ids = HashSet::new();
    if new.timestamping.services.len() > 10 {
        e.add(
            "timestamping.services",
            Problem::new(codes::OUT_OF_RANGE)
                .with("min", 0)
                .with("max", 10),
        );
    }
    for (i, t) in new.timestamping.services.iter().enumerate() {
        let at = |name: &str| format!("timestamping.services.{i}.{name}");
        if !ids.insert(&t.id) {
            e.add(
                at("id"),
                Problem::new(codes::DUPLICATE_ID).with("id", t.id.as_str()),
            );
        }
        for (name, p) in service(t) {
            e.add(at(&name), p);
        }
    }
    e.0
}

fn disk_size(roots: &Roots, dir: &Path) -> Option<u64> {
    let all = roots.volumes();
    let holds = all.iter().filter(|v| dir.starts_with(&v.path));
    holds
        .max_by_key(|v| v.path.as_os_str().len())
        .map(|v| v.total)
}

/// Lowers the free space to keep to a tenth of a disk it does not fit on.
pub fn fit_free_space(roots: &Roots, s: &mut Settings) {
    let size = s
        .storage
        .data_dir
        .as_ref()
        .and_then(|d| disk_size(roots, &roots.resolve(d).ok()?));
    if let Some(size) = size
        && s.storage.min_free_gb.saturating_mul(1_000_000_000) >= size
    {
        s.storage.min_free_gb = (size / 10_000_000_000).max(1);
    }
}

/// One timestamp service, with fields named as in it.
pub fn service(t: &TimestampService) -> Fields {
    let mut e = Found::default();
    e.text("name", &t.name, 60);
    // Part of file names in the proof bundle.
    if t.id.is_empty()
        || t.id.len() > 40
        || !t
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        e.add(
            "id",
            Problem::detail(codes::INVALID_VALUE, "letters, digits, - and _, at most 40"),
        );
    }
    let good = Url::parse(&t.url).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.has_host()
            && u.username().is_empty()
            && u.password().is_none()
    });
    if !good || t.url.len() > 500 {
        e.code("url", codes::INVALID_URL);
    }
    if t.ca_pem
        .as_ref()
        .is_some_and(|p| p.len() > 50_000 || !p.contains("-----BEGIN CERTIFICATE-----"))
    {
        e.code("ca_pem", codes::INVALID_CERTIFICATE);
    }
    auth(&mut e, t);
    e.0
}

fn auth(e: &mut Found, t: &TimestampService) {
    if t.auth.is_some() && t.kind != TimestampKind::Rfc3161 {
        e.add(
            "auth",
            Problem::detail(codes::INVALID_VALUE, "only for RFC 3161 services"),
        );
        return;
    }
    match &t.auth {
        None => {}
        Some(TimestampAuth::Basic { username, password }) => {
            e.text("auth.username", username, 200);
            if username.contains(':') {
                e.add(
                    "auth.username",
                    Problem::detail(codes::INVALID_VALUE, "no colon is possible"),
                );
            }
            // Some give out a user name only.
            if !password.is_empty()
                && (password.chars().count() > 200 || password.chars().any(char::is_control))
            {
                let p = crate::util::invalid_text("auth.password", 0, 200);
                e.add("auth.password", p.into_problem());
            }
        }
        Some(TimestampAuth::ClientCert { .. }) => {
            use cctv_attest::Reason;
            match cctv_attest::check_auth(t) {
                Ok(()) => {}
                Err(Reason::HttpsRequired) => e.code("url", codes::HTTPS_REQUIRED),
                Err(Reason::InvalidClientKey { .. }) => {
                    e.code("auth.key_pem", codes::INVALID_PRIVATE_KEY);
                }
                Err(_) => e.code("auth.cert_pem", codes::INVALID_CERTIFICATE),
            }
        }
    }
}

/// For a camera that cannot be asked.
fn size_unknown(e: &mut Found, s: &Settings) {
    let c = &s.camera;
    e.within("camera.width", c.width, 160, 7680);
    e.within("camera.height", c.height, 120, 4320);
    e.within("camera.fps", c.fps, 1, 240);
    for (name, v) in [("camera.width", c.width), ("camera.height", c.height)] {
        if v % 2 != 0 {
            e.add(name, Problem::detail(codes::INVALID_VALUE, "must be even"));
        }
    }
}

fn controls(e: &mut Found, values: &BTreeMap<String, i64>, known: &Value) {
    for (name, v) in values {
        let field = format!("camera.controls.{name}");
        let k = known
            .as_array()
            .and_then(|a| a.iter().find(|k| k["name"] == name.as_str()));
        match k {
            None => e.add(
                field,
                Problem::new(codes::UNKNOWN_CONTROL).with("name", name.as_str()),
            ),
            Some(k) => {
                e.within(
                    &field,
                    *v,
                    k["min"].as_i64().unwrap_or(i64::MIN),
                    k["max"].as_i64().unwrap_or(i64::MAX),
                );
            }
        }
    }
}

pub fn path_problem(p: PathError) -> Problem {
    crate::error::ApiError::from(p).into_problem()
}

/// `a.b` to old and new value, for the audit log.
pub fn changes(old: &Settings, new: &Settings) -> Value {
    fn walk(at: String, a: &Value, b: &Value, out: &mut serde_json::Map<String, Value>) {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                let keys: std::collections::BTreeSet<&String> = x.keys().chain(y.keys()).collect();
                for k in keys {
                    let at = if at.is_empty() {
                        k.clone()
                    } else {
                        format!("{at}.{k}")
                    };
                    walk(
                        at,
                        x.get(k).unwrap_or(&Value::Null),
                        y.get(k).unwrap_or(&Value::Null),
                        out,
                    );
                }
            }
            _ if a != b => {
                out.insert(at, Value::Array(vec![a.clone(), b.clone()]));
            }
            _ => {}
        }
    }
    let value = |s: &Settings| {
        let mut v = crate::login::shown(s);
        for t in v["timestamping"]["services"]
            .as_array_mut()
            .into_iter()
            .flatten()
        {
            // Long, and of no use in the log.
            let short = |v: &mut Value| {
                if let Some(p) = v.as_str() {
                    let sum = data_encoding::HEXLOWER.encode(&crate::util::sha256(p));
                    *v = format!("sha256:{sum}").into();
                }
            };
            short(&mut t["ca_pem"]);
            if let Some(cert) = t.pointer_mut("/auth/cert_pem") {
                short(cert);
            }
        }
        v
    };
    let mut after = value(new);
    crate::login::mark_replaced(&mut after, old, new);
    let mut out = Default::default();
    walk(String::new(), &value(old), &after, &mut out);
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_changes() {
        let mut new = Settings::default();
        new.camera.fps = 15;
        new.camera.controls.insert("gain".into(), 3);
        assert_eq!(
            changes(&Settings::default(), &new),
            serde_json::json!({"camera.fps": [30, 15], "camera.controls.gain": [null, 3]})
        );
    }

    #[test]
    fn services() {
        let t = |id: &str, url: &str| TimestampService {
            id: id.into(),
            name: "x".into(),
            kind: cctv_core::config::TimestampKind::Rfc3161,
            url: url.into(),
            enabled: true,
            ca_pem: None,
            auth: None,
        };
        assert!(service(&t("a-1", "https://tsa.example/tsr")).is_empty());
        assert!(service(&t("../x", "file:///etc/passwd")).len() == 2);
        assert!(service(&t("a", "http://u:p@host/")).contains_key("url"));

        let with = |auth, url| {
            let mut t = t("a", url);
            t.auth = Some(auth);
            t
        };
        let basic = |u: &str, p: &str| {
            let (username, password) = (u.into(), p.into());
            with(
                TimestampAuth::Basic { username, password },
                "http://tsa.example/",
            )
        };
        let long = "x".repeat(201);
        assert!(service(&basic("u", "p")).is_empty());
        assert!(service(&basic("u", "")).is_empty());
        for u in ["", " ", "a:b", "a\nb", &long] {
            assert!(service(&basic(u, "p")).contains_key("auth.username"), "{u}");
        }
        for p in ["a\nb", &long] {
            let e = service(&basic("u", p));
            assert!(!e["auth.password"].message.contains(p));
        }
        let mut ots = basic("u", "p");
        ots.kind = TimestampKind::OpenTimestamps;
        assert!(service(&ots).contains_key("auth"));
        let cert = |c: &str, k: &str| {
            let (cert_pem, key_pem) = (c.into(), k.into());
            with(
                TimestampAuth::ClientCert { cert_pem, key_pem },
                "https://tsa.example/",
            )
        };
        let some = include_str!("../../cctv-attest/tests/fixtures/local-root.pem");
        assert_eq!(
            service(&cert("x", "x"))["auth.cert_pem"].code,
            "invalid_certificate"
        );
        assert_eq!(
            service(&cert(some, "x"))["auth.key_pem"].code,
            "invalid_private_key"
        );
    }

    fn check(new: &Settings) -> Fields {
        let fake = crate::run::fake::Fake::new(60, 0);
        let roots = Roots::new(vec![]);
        settings(&fake, &roots, &Settings::default(), new)
    }

    #[test]
    fn ignored_areas() {
        let r = |x, y, w, h| NormRect { x, y, w, h };
        let mut new = Settings::default();
        new.vision.ignore = vec![r(0.0, 0.0, 1.0, 1.0), r(0.5, 0.25, 0.5, 0.5)];
        assert!(check(&new).is_empty());

        new.vision.ignore = vec![
            r(0.1, 0.1, 0.2, 0.2),
            r(0.5, 0.5, 0.0, 0.2),
            r(0.8, 0.0, 0.3, 0.5),
            r(-0.1, 0.0, 0.2, 0.2),
            r(f32::NAN, 0.0, 0.2, 0.2),
        ];
        let bad = check(&new);
        let keys: Vec<_> = bad.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "vision.ignore.1",
                "vision.ignore.2",
                "vision.ignore.3",
                "vision.ignore.4"
            ]
        );
        let p = serde_json::to_value(&bad["vision.ignore.2"]).unwrap();
        assert_eq!(p["code"], "out_of_range");
        assert_eq!(p["params"], serde_json::json!({"min": 0, "max": 1}));

        new.vision.ignore = vec![r(0.0, 0.0, 0.1, 0.1); MAX_IGNORE + 1];
        let bad = check(&new);
        let p = serde_json::to_value(&bad["vision.ignore"]).unwrap();
        assert_eq!(
            p["params"],
            serde_json::json!({"min": 0, "max": MAX_IGNORE})
        );
        assert_eq!(bad.len(), 1);

        new.vision.ignore = vec![r(0.0, 0.0, 0.1, 0.1); MAX_IGNORE];
        assert!(check(&new).is_empty());
    }

    #[test]
    fn door() {
        let mut new = Settings::default();
        new.camera.door = Some(NormRect {
            x: 0.5,
            y: 0.0,
            w: 0.6,
            h: 1.0,
        });
        assert!(check(&new).contains_key("camera.door"));
        new.camera.door = Some(NormRect {
            x: 0.5,
            y: 0.0,
            w: 0.5,
            h: 1.0,
        });
        assert!(check(&new).is_empty());
    }
}

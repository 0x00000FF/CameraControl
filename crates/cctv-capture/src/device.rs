//! Finding cameras and their picture controls, for the admin screen. Works
//! while a camera is capturing.
use crate::v4l2::{self, CAPTURE, MJPG, R, W, c_string, code, ioctl, zeroed};
use anyhow::{Result, ensure};
use cctv_core::config::Camera;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    path::{Path, PathBuf},
};

#[repr(C)]
struct FmtDesc {
    index: u32,
    kind: u32,
    flags: u32,
    description: [u8; 32],
    pixelformat: u32,
    rest: [u32; 4],
}
#[repr(C)]
struct FrameSize {
    index: u32,
    pixelformat: u32,
    kind: u32,
    /// Discrete: width, height. Otherwise min, max, step of each.
    size: [u32; 6],
    reserved: [u32; 2],
}
#[repr(C)]
struct FrameInterval {
    index: u32,
    pixelformat: u32,
    width: u32,
    height: u32,
    kind: u32,
    /// Fractions of a second. Discrete: one. Otherwise min, max, step.
    interval: [u32; 6],
    reserved: [u32; 2],
}
#[repr(C)]
struct QueryCtrl {
    id: u32,
    kind: u32,
    name: [u8; 32],
    minimum: i32,
    maximum: i32,
    step: i32,
    default: i32,
    flags: u32,
    reserved: [u32; 2],
}
#[repr(C, packed)]
struct QueryMenu {
    id: u32,
    index: u32,
    name: [u8; 32],
    reserved: u32,
}
#[repr(C)]
struct Control {
    id: u32,
    value: i32,
}
const _: () = {
    assert!(size_of::<FmtDesc>() == 64);
    assert!(size_of::<FrameSize>() == 44);
    assert!(size_of::<FrameInterval>() == 52);
    assert!(size_of::<QueryCtrl>() == 68);
    assert!(size_of::<QueryMenu>() == 44);
};
const ENUM_FMT: u64 = code::<FmtDesc>(R | W, 2);
const G_CTRL: u64 = code::<Control>(R | W, 27);
const S_CTRL: u64 = code::<Control>(R | W, 28);
const QUERYCTRL: u64 = code::<QueryCtrl>(R | W, 36);
const QUERYMENU: u64 = code::<QueryMenu>(R | W, 37);
const ENUM_FRAMESIZES: u64 = code::<FrameSize>(R | W, 74);
const ENUM_FRAMEINTERVALS: u64 = code::<FrameInterval>(R | W, 75);

const DISCRETE: u32 = 1;
const NEXT_CTRL: u32 = 0x8000_0000;
const DISABLED: u32 = 0x1;
const READ_ONLY: u32 = 0x4;
const INACTIVE: u32 = 0x10;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CameraInfo {
    /// Stable path, by id where there is one.
    pub device: PathBuf,
    pub name: String,
    /// Some process, this one included, is streaming from it.
    pub in_use: bool,
    /// Only what can be recorded, that is MJPEG. Largest first.
    pub formats: Vec<CameraFormat>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CameraFormat {
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub fps: Vec<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ControlKind {
    Int,
    Bool,
    Menu,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MenuItem {
    pub value: i64,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CameraControl {
    /// As v4l2-ctl spells it, e.g. `white_balance_automatic`.
    pub name: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: ControlKind,
    pub min: i64,
    pub max: i64,
    pub step: i64,
    pub default: i64,
    pub value: i64,
    /// Has no effect now, usually because an automatic mode is on.
    pub inactive: bool,
    pub menu: Vec<MenuItem>,
    #[serde(skip)]
    id: u32,
}

/// Every camera that can stream video, whether or not it can be used.
pub fn list_cameras() -> Vec<CameraInfo> {
    let read = |dir: &str| -> BTreeSet<PathBuf> {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect()
    };
    let nodes = read("/dev").into_iter().filter(|p| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("video"))
    });
    let mut seen = BTreeSet::new();
    read("/dev/v4l/by-id")
        .into_iter()
        .chain(nodes)
        .filter(|p| fs::canonicalize(p).is_ok_and(|real| seen.insert(real)))
        .filter_map(|device| {
            let file = v4l2::open_node(&device).ok()?;
            let name = v4l2::capture_name(&file).ok()?;
            Some(CameraInfo {
                name,
                in_use: v4l2::is_streaming(&file),
                formats: formats(&file),
                device,
            })
        })
        .collect()
}

/// Calls a V4L2 enumeration with rising indexes until it ends.
fn enumerate<T>(file: &File, request: u64, make: impl Fn(u32) -> T) -> impl Iterator<Item = T> {
    (0..256).map_while(move |i| {
        let mut item = make(i);
        ioctl(file, request, &mut item).ok().map(|()| item)
    })
}

fn formats(file: &File) -> Vec<CameraFormat> {
    let has_mjpeg = enumerate(file, ENUM_FMT, |index| FmtDesc {
        index,
        kind: CAPTURE,
        ..zeroed()
    })
    .any(|f| f.pixelformat == MJPG);
    if !has_mjpeg {
        return vec![];
    }
    let mut sizes = BTreeSet::new();
    for s in enumerate(file, ENUM_FRAMESIZES, |index| FrameSize {
        index,
        pixelformat: MJPG,
        ..zeroed()
    }) {
        if s.kind == DISCRETE {
            sizes.insert((s.size[0], s.size[1]));
            continue;
        }
        let [w0, w1, _, h0, h1, _] = s.size;
        let common = [
            (3840, 2160),
            (2560, 1440),
            (1920, 1080),
            (1280, 720),
            (640, 480),
        ];
        sizes.extend(
            common
                .into_iter()
                .filter(|(w, h)| (w0..=w1).contains(w) && (h0..=h1).contains(h)),
        );
        break;
    }
    sizes
        .into_iter()
        .rev()
        .map(|(width, height)| CameraFormat {
            format: "MJPG".into(),
            width,
            height,
            fps: rates(file, width, height),
        })
        .collect()
}

fn rates(file: &File, width: u32, height: u32) -> Vec<u32> {
    let mut out = BTreeSet::new();
    for i in enumerate(file, ENUM_FRAMEINTERVALS, |index| FrameInterval {
        index,
        pixelformat: MJPG,
        width,
        height,
        ..zeroed()
    }) {
        let fps = |at: usize| i.interval[at + 1] as f64 / i.interval[at].max(1) as f64;
        if i.kind == DISCRETE {
            out.insert(fps(0).round() as u32);
        } else {
            out.extend(
                [60u32, 50, 30, 25, 20, 15, 10, 5]
                    .into_iter()
                    .filter(|&f| (fps(2)..=fps(0)).contains(&(f as f64))),
            );
            break;
        }
    }
    out.into_iter().rev().collect()
}

/// An error if the camera is there and cannot do what is configured. One that
/// is missing or unreadable right now is left to the retry loop.
pub fn check_mode(c: &Camera) -> Result<()> {
    let Ok(file) = v4l2::open_node(&c.device) else {
        return Ok(());
    };
    v4l2::capture_name(&file)?;
    let all = formats(&file);
    ensure!(
        !all.is_empty(),
        "camera {} does not offer MJPEG",
        c.device.display()
    );
    let offered = || {
        all.iter()
            .map(|f| format!("{}x{} at {:?} fps", f.width, f.height, f.fps))
            .collect::<Vec<_>>()
            .join(", ")
    };
    ensure!(
        all.iter()
            .any(|f| (f.width, f.height) == (c.width, c.height) && f.fps.contains(&c.fps)),
        "camera does not offer {}x{} at {} fps; it offers {}",
        c.width,
        c.height,
        c.fps,
        offered()
    );
    Ok(())
}

/// Current picture controls. Usable while capturing.
pub fn controls(device: &Path) -> Result<Vec<CameraControl>> {
    let file = v4l2::open_node(device)?;
    v4l2::capture_name(&file)?;
    Ok(read_controls(&file))
}

/// Sets controls by name, at once. Those that are inactive are skipped. The
/// rest is applied even if some fail; the error names what failed.
pub fn set_controls(device: &Path, values: &BTreeMap<String, i64>) -> Result<()> {
    let problems = apply(&v4l2::open_node(device)?, values);
    ensure!(problems.is_empty(), "{}", problems.join("; "));
    Ok(())
}

fn read_controls(file: &File) -> Vec<CameraControl> {
    let mut out = vec![];
    let mut q: QueryCtrl = zeroed();
    q.id = NEXT_CTRL;
    while ioctl(file, QUERYCTRL, &mut q).is_ok() {
        let id = q.id;
        let kind = match q.kind {
            1 => Some(ControlKind::Int),
            2 => Some(ControlKind::Bool),
            3 | 9 => Some(ControlKind::Menu),
            _ => None,
        };
        let mut current = Control { id, value: 0 };
        if let Some(kind) = kind
            && q.flags & (DISABLED | READ_ONLY) == 0
            && ioctl(file, G_CTRL, &mut current).is_ok()
        {
            let label = c_string(&q.name);
            out.push(CameraControl {
                name: variable_name(&label),
                label,
                kind,
                min: q.minimum.into(),
                max: q.maximum.into(),
                step: q.step.into(),
                default: q.default.into(),
                value: current.value.into(),
                inactive: q.flags & INACTIVE != 0,
                menu: if kind == ControlKind::Menu {
                    menu(file, &q)
                } else {
                    vec![]
                },
                id,
            });
        }
        q = zeroed();
        q.id = id | NEXT_CTRL;
    }
    out
}

fn menu(file: &File, q: &QueryCtrl) -> Vec<MenuItem> {
    // Items may be missing in between.
    (q.minimum.max(0)..=q.maximum.min(255))
        .filter_map(|index| {
            let mut m = QueryMenu {
                id: q.id,
                index: index as u32,
                name: [0; 32],
                reserved: 0,
            };
            ioctl(file, QUERYMENU, &mut m).ok()?;
            let label = if q.kind == 9 {
                i64::from_ne_bytes(*m.name.first_chunk()?).to_string()
            } else {
                c_string(&m.name)
            };
            Some(MenuItem {
                value: index.into(),
                label,
            })
        })
        .collect()
}

/// v4l2-ctl's spelling: lower case, one underscore for each run of anything
/// but letters and digits, none at the ends.
fn variable_name(label: &str) -> String {
    label
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join("_")
        .to_ascii_lowercase()
}

/// Returns what could not be applied.
pub fn apply(file: &File, values: &BTreeMap<String, i64>) -> Vec<String> {
    if values.is_empty() {
        return vec![];
    }
    let known = read_controls(file);
    let mut problems: Vec<String> = values
        .keys()
        .filter(|n| !known.iter().any(|c| c.name == **n))
        .map(|n| format!("this camera has no control {n}"))
        .collect();
    // Switches first: they decide which of the numbers are active.
    for numbers in [false, true] {
        for c in read_controls(file) {
            let Some(&value) = values.get(&c.name) else {
                continue;
            };
            if (c.kind == ControlKind::Int) != numbers || c.inactive || c.value == value {
                continue;
            }
            if !(c.min..=c.max).contains(&value) {
                problems.push(format!(
                    "{} must be between {} and {}, not {value}",
                    c.name, c.min, c.max
                ));
                continue;
            }
            if let Err(e) = ioctl(
                file,
                S_CTRL,
                &mut Control {
                    id: c.id,
                    value: value as i32,
                },
            ) {
                problems.push(format!("{} = {value}: {e}", c.name));
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_v4l2_ctl() {
        for (label, name) in [
            ("White Balance, Automatic", "white_balance_automatic"),
            ("Exposure Time, Absolute", "exposure_time_absolute"),
            ("Brightness", "brightness"),
            (" Zoom (Abs.) ", "zoom_abs"),
        ] {
            assert_eq!(variable_name(label), name);
        }
    }

    #[test]
    fn missing_camera_is_not_a_mode_error() {
        let missing = Path::new("/nonexistent/camera");
        assert!(controls(missing).is_err());
        assert!(set_controls(missing, &BTreeMap::new()).is_err());
    }
}

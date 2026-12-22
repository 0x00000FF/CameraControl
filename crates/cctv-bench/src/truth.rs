//! Ground truth of the data sets, brought to one form.
use anyhow::{Context, Result};
use cctv_core::{Direction, NormRect};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path, sync::LazyLock};

use crate::manifest::{Clip, TruthKind};

/// One person passing, as an annotator saw it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Passed {
    /// The data set's anonymous id, where people are told apart across clips.
    pub person: Option<String>,
    /// Into view from the door, or out of view through it.
    pub direction: Option<Direction>,
    /// By frame number from 0.
    pub boxes: BTreeMap<u64, NormRect>,
    /// The boxes show heads only.
    pub head: bool,
}

impl Passed {
    pub fn first(&self) -> u64 {
        self.boxes.keys().next().copied().unwrap_or(0)
    }
    pub fn last(&self) -> u64 {
        self.boxes.keys().next_back().copied().unwrap_or(0)
    }
    /// The box at a frame, or the nearest one within `slack` frames.
    pub fn at(&self, frame: u64, slack: u64) -> Option<&NormRect> {
        self.boxes
            .range(frame.saturating_sub(slack)..=frame + slack)
            .min_by_key(|(f, _)| f.abs_diff(frame))
            .map(|(_, r)| r)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Truth {
    pub passed: Vec<Passed>,
    /// Everybody in view is annotated, so anything else found is false.
    pub complete: bool,
}

fn regex(s: &str) -> Regex {
    Regex::new(s).expect("constant pattern")
}

pub fn load(clip: &Clip, footage: &Path) -> Result<Truth> {
    let read = |suffix: &str| -> Result<String> {
        let p = footage.join(format!(
            "{}{suffix}",
            clip.notes.as_deref().context("clip without notes")?
        ));
        std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))
    };
    let (w, h) = (clip.size[0] as f32, clip.size[1] as f32);
    let mut truth = match clip.truth {
        TruthKind::None => Truth::default(),
        TruthKind::Empty => Truth {
            passed: vec![],
            complete: true,
        },
        TruthKind::Chokepoint => {
            let numbers =
                std::fs::read_to_string(footage.join(&clip.file).with_extension("frames"))?;
            chokepoint(&read("")?, &numbers, w, h)?
        }
        TruthKind::Caviar => caviar(&read("")?)?,
        TruthKind::Meva => meva(&read(".activities.yml")?, &read(".geom.yml")?)?,
    };
    if let Some(from) = clip.notes_fps {
        for p in &mut truth.passed {
            p.boxes = p
                .boxes
                .iter()
                .map(|(f, r)| (f * u64::from(clip.fps) / u64::from(from), *r))
                .collect();
        }
    }
    // One played in a loop: every round shows the same people.
    if let Some(n) = clip.repeat.filter(|n| *n > 1) {
        let frames = clip_frames(footage, clip)?;
        let once = std::mem::take(&mut truth.passed);
        for i in 0..u64::from(n) {
            truth.passed.extend(once.iter().cloned().map(|mut p| {
                p.boxes = p
                    .boxes
                    .into_iter()
                    .map(|(f, r)| (f + i * frames, r))
                    .collect();
                p
            }));
        }
    }
    Ok(truth)
}

pub fn clip_frames(footage: &Path, clip: &Clip) -> Result<u64> {
    let out = std::process::Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-count_packets",
            "-show_entries",
            "stream=nb_read_packets",
            "-of",
            "csv=p=0",
        ])
        .arg(footage.join(&clip.file))
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.trim()
        .trim_end_matches(',')
        .parse()
        .with_context(|| format!("counting the frames of {}", clip.file))
}

/// Faces are marked by their eyes. A person is one passage as long as the
/// marks are not further apart than two seconds.
fn chokepoint(xml: &str, numbers: &str, w: f32, h: f32) -> Result<Truth> {
    static FRAME: LazyLock<Regex> = LazyLock::new(|| regex(r#"<frame number="(\d+)""#));
    static PERSON: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r#"(?s)<person id="(\w+)">\s*<leftEye x="(-?\d+)" y="(-?\d+)"/>\s*<rightEye x="(-?\d+)" y="(-?\d+)"/>"#,
        )
    });
    let index: BTreeMap<u64, u64> = numbers
        .lines()
        .enumerate()
        .filter_map(|(i, l)| Some((l.trim().parse().ok()?, i as u64)))
        .collect();
    let starts: Vec<(usize, u64)> = FRAME
        .captures_iter(xml)
        .filter_map(|c| Some((c.get(0)?.start(), c[1].parse().ok()?)))
        .collect();
    let mut open: BTreeMap<String, Passed> = BTreeMap::new();
    let mut passed = vec![];
    for (i, &(at, number)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(xml.len(), |n| n.0);
        // Annotated frames without a picture cannot be judged.
        let Some(&frame) = index.get(&number) else {
            continue;
        };
        for c in PERSON.captures_iter(&xml[at..end]) {
            let v = |i: usize| c[i].parse::<f32>().unwrap_or(0.0);
            let (x, y) = ((v(2) + v(4)) / 2.0, (v(3) + v(5)) / 2.0);
            let side = 2.4 * (v(2) - v(4)).hypot(v(3) - v(5)).max(4.0);
            let head = NormRect {
                x: (x - side / 2.0) / w,
                y: (y - side * 0.4) / h,
                w: side / w,
                h: side / h,
            };
            let id = c[1].to_owned();
            if open.get(&id).is_some_and(|p| frame - p.last() > 60) {
                passed.extend(open.remove(&id));
            }
            open.entry(id.clone())
                .or_insert_with(|| Passed {
                    person: Some(id),
                    direction: None,
                    boxes: BTreeMap::new(),
                    head: true,
                })
                .boxes
                .insert(frame, head);
        }
    }
    passed.extend(open.into_values());
    passed.sort_by_key(Passed::first);
    // Only faces are marked, so a body without a face is not a mistake.
    Ok(Truth {
        passed,
        complete: false,
    })
}

fn caviar(xml: &str) -> Result<Truth> {
    static PART: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r#"<frame number="(\d+)"|<object id="(\d+)"|<box ([^>]*)>|<context[^>]*>([^<]*)<|(<grouplist)"#,
        )
    });
    // The boxes are in pixels of the published size.
    let (w, h) = (384.0, 288.0);
    let mut people: BTreeMap<u32, (Passed, Vec<String>)> = BTreeMap::new();
    let (mut frame, mut object) = (0, None);
    for c in PART.captures_iter(xml) {
        if let Some(n) = c.get(1) {
            (frame, object) = (n.as_str().parse()?, None);
        } else if let Some(n) = c.get(2) {
            object = Some(n.as_str().parse()?);
        } else if c.get(5).is_some() {
            object = None;
        } else if let (Some(id), Some(attributes)) = (object, c.get(3)) {
            // Their order differs between files.
            let v = |name: &str| {
                let quoted = attributes.as_str().split_once(&format!("{name}=\""));
                quoted
                    .and_then(|(_, v)| v.split('"').next()?.parse::<f32>().ok())
                    .unwrap_or(0.0)
            };
            let (bw, bh) = (v("w"), v("h"));
            let r = NormRect {
                x: (v("xc") - bw / 2.0) / w,
                y: (v("yc") - bh / 2.0) / h,
                w: bw / w,
                h: bh / h,
            };
            let new = || {
                (
                    Passed {
                        person: None,
                        direction: None,
                        boxes: BTreeMap::new(),
                        head: false,
                    },
                    vec![],
                )
            };
            people
                .entry(id)
                .or_insert_with(new)
                .0
                .boxes
                .insert(frame, r);
        } else if let (Some(id), Some(context)) = (object, c.get(4))
            && let Some(p) = people.get_mut(&id)
            && p.1.last().is_none_or(|l| l != context.as_str())
        {
            p.1.push(context.as_str().to_owned());
        }
    }
    let passed = people
        .into_values()
        .map(|(mut p, contexts)| {
            // The camera is outside the shop: who enters it leaves the view
            // through the door.
            let has = |s: &str| contexts.iter().any(|c| c == s);
            p.direction = match (has("shop enter"), has("shop exit")) {
                (true, false) => Some(Direction::Out),
                (false, true) => Some(Direction::In),
                _ => None,
            };
            p
        })
        .collect();
    Ok(Truth {
        passed,
        complete: true,
    })
}

fn meva(activities: &str, geometry: &str) -> Result<Truth> {
    static ACT: LazyLock<Regex> =
        LazyLock::new(|| regex(r"act2'?: \{'?person_(enters|exits)_scene_through_structure"));
    static ACTORS: LazyLock<Regex> =
        LazyLock::new(|| regex(r"'?id1'?: (\d+), '?timespan'?: \[\{'?tsr0'?: \[(\d+), (\d+)\]"));
    static GEOM: LazyLock<Regex> = LazyLock::new(|| {
        regex(r"'?id1'?: (\d+).*?'?ts0'?: (\d+).*?'?g0'?: '?(-?\d+) (-?\d+) (-?\d+) (-?\d+)")
    });
    static GEOM_OTHER: LazyLock<Regex> = LazyLock::new(|| {
        regex(r"'?g0'?: '?(-?\d+) (-?\d+) (-?\d+) (-?\d+).*?'?id1'?: (\d+).*?'?ts0'?: (\d+)")
    });
    // Annotators worked on 1920x1080 pictures.
    let norm = |v: [f32; 4]| NormRect {
        x: v[0] / 1920.0,
        y: v[1] / 1080.0,
        w: (v[2] - v[0]) / 1920.0,
        h: (v[3] - v[1]) / 1080.0,
    };
    let mut boxes: BTreeMap<u64, BTreeMap<u64, NormRect>> = BTreeMap::new();
    for line in geometry.lines() {
        let (id, ts, at) = if let Some(c) = GEOM.captures(line) {
            (
                c[1].parse()?,
                c[2].parse()?,
                [3, 4, 5, 6].map(|i| c[i].parse::<f32>().unwrap_or(0.0)),
            )
        } else if let Some(c) = GEOM_OTHER.captures(line) {
            (
                c[5].parse()?,
                c[6].parse()?,
                [1, 2, 3, 4].map(|i| c[i].parse::<f32>().unwrap_or(0.0)),
            )
        } else {
            continue;
        };
        boxes.entry(id).or_default().insert(ts, norm(at));
    }
    let mut passed: Vec<(Passed, bool, bool)> = vec![];
    for line in activities.lines() {
        let Some(c) = ACT.captures(line) else {
            continue;
        };
        let enters = &c[1] == "enters";
        for a in ACTORS.captures_iter(line) {
            let (id, from, to): (u64, u64, u64) = (a[1].parse()?, a[2].parse()?, a[3].parse()?);
            let Some(track) = boxes.get(&id) else {
                continue;
            };
            let boxes: BTreeMap<_, _> = track.range(from..=to).map(|(f, r)| (*f, *r)).collect();
            if boxes.len() < 5 {
                continue;
            }
            let new = Passed {
                person: None,
                direction: None,
                boxes,
                head: false,
            };
            // The same person has another id in every activity.
            match passed.iter_mut().find(|p| same_person(&p.0, &new)) {
                Some(p) => {
                    p.0.boxes.extend(new.boxes);
                    p.1 |= enters;
                    p.2 |= !enters;
                }
                None => passed.push((new, enters, !enters)),
            }
        }
    }
    let mut passed: Vec<Passed> = passed
        .into_iter()
        .map(|(mut p, enters, exits)| {
            p.direction = match (enters, exits) {
                (true, false) => Some(Direction::In),
                (false, true) => Some(Direction::Out),
                _ => None,
            };
            p
        })
        .collect();
    passed.sort_by_key(Passed::first);
    Ok(Truth {
        passed,
        complete: false,
    })
}

pub fn iou(a: &NormRect, b: &NormRect) -> f32 {
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    let both = w.max(0.0) * h.max(0.0);
    both / (a.w * a.h + b.w * b.h - both).max(1e-9)
}

fn same_person(a: &Passed, b: &Passed) -> bool {
    let common: Vec<f32> = a
        .boxes
        .iter()
        .filter_map(|(f, r)| Some(iou(r, b.boxes.get(f)?)))
        .collect();
    common.len() >= 3 && common.iter().sum::<f32>() / common.len() as f32 > 0.6
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_eyes_and_splits_after_a_pause() {
        let person = |x: u32| {
            format!(
                r#"<person id="0003"> <leftEye x="{}" y="100"/> <rightEye x="{x}" y="100"/></person>"#,
                x + 20
            )
        };
        let xml = format!(
            r#"<frame number="00000005">{}</frame><frame number="00000006">{}</frame><frame number="00000007"/><frame number="00000100">{}</frame>"#,
            person(200),
            person(210),
            person(300)
        );
        let numbers: String = (5..=100).map(|n| format!("{n:08}\n")).collect();
        let t = chokepoint(&xml, &numbers, 800.0, 600.0).unwrap();
        assert_eq!(t.passed.len(), 2);
        assert_eq!(
            (t.passed[0].first(), t.passed[0].last(), t.passed[1].first()),
            (0, 1, 95)
        );
        assert_eq!(t.passed[0].person.as_deref(), Some("0003"));
        let r = t.passed[0].boxes[&0];
        assert!((r.x + r.w / 2.0 - 210.0 / 800.0).abs() < 1e-4);
    }

    #[test]
    fn reads_both_spellings_of_meva() {
        let act = "- { act: { act2: {person_enters_scene_through_structure: 1.0}, id2: 7, timespan: [{tsr0: [10, 20]}], src_status: x, actors: [{id1: 42, timespan: [{tsr0: [10, 20]}]}] } }\n\
                   - {'act': {'act2': {'person_exits_scene_through_structure': 1.0}, 'actors': [{'id1': 43, 'timespan': [{'tsr0': [30, 40]}]}], 'id2': 2}}\n\
                   - {'act': {'act2': {'person_opens_facility_door': 1.0}, 'actors': [{'id1': 44, 'timespan': [{'tsr0': [30, 40]}]}], 'id2': 3}}";
        let mut geom = String::new();
        for f in 10..=20 {
            geom += &format!(
                "- {{ geom: {{id1: 42, id0: 1, ts0: {f}, ts1: 1.0, g0: 192 108 384 540, keyframe: true }} }}\n"
            );
        }
        for f in 30..=40 {
            geom += &format!(
                "- {{'geom': {{'g0': '960 108 1152 540', 'id0': 5, 'id1': 43, 'ts0': {f}}}}}\n"
            );
        }
        let t = meva(act, &geom).unwrap();
        assert_eq!(t.passed.len(), 2);
        assert_eq!(t.passed[0].direction, Some(Direction::In));
        assert_eq!(t.passed[1].direction, Some(Direction::Out));
        assert_eq!((t.passed[1].first(), t.passed[1].last()), (30, 40));
        assert!((t.passed[0].boxes[&10].h - 0.4).abs() < 1e-5);
    }

    #[test]
    fn reads_caviar_boxes_and_direction() {
        let xml = r#"<frame number="0"><objectlist><object id="3"><box xc="192" yc="144" w="38" h="144"/><hypothesis><movement evaluation="1.0">walking</movement><context evaluation="1.0">shop enter</context></hypothesis></object></objectlist><grouplist><group id="1"><box xc="1" yc="1" w="1" h="1"/></group></grouplist></frame>"#;
        let t = caviar(xml).unwrap();
        assert_eq!(t.passed.len(), 1);
        assert_eq!(t.passed[0].direction, Some(Direction::Out));
        assert_eq!(t.passed[0].boxes[&0].h, 0.5);
    }
}

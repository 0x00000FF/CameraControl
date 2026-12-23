//! Compares outcomes with the ground truth.
use cctv_core::{Direction, NormRect};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

use crate::{
    manifest::TruthKind,
    run::{Outcome, Track},
    truth::{Passed, iou},
};

/// Hits out of tries, with a 95 % Wilson interval.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Rate {
    pub hits: u32,
    pub of: u32,
}

impl Rate {
    pub fn add(&mut self, hit: bool) {
        self.of += 1;
        self.hits += u32::from(hit);
    }
    pub fn interval(&self) -> (f64, f64) {
        if self.of == 0 {
            return (0.0, 1.0);
        }
        let (n, p, z) = (
            f64::from(self.of),
            f64::from(self.hits) / f64::from(self.of),
            1.96f64,
        );
        let mid = (p + z * z / (2.0 * n)) / (1.0 + z * z / n);
        let half = z / (1.0 + z * z / n) * (p * (1.0 - p) / n + z * z / (4.0 * n * n)).sqrt();
        ((mid - half).max(0.0), (mid + half).min(1.0))
    }
}

/// A rate over events that belong to people. The same few people pass again and
/// again, so the interval comes from resampling people, not passages.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Personal(BTreeMap<String, Rate>);

impl Personal {
    pub fn add(&mut self, person: &str, hit: bool) {
        self.0.entry(person.to_owned()).or_default().add(hit);
    }
    fn total<'a>(rates: impl Iterator<Item = &'a Rate>) -> Rate {
        rates.fold(Rate::default(), |t, r| Rate {
            hits: t.hits + r.hits,
            of: t.of + r.of,
        })
    }
    fn interval(&self) -> (f64, f64) {
        let people: Vec<&Rate> = self.0.values().collect();
        let all = Self::total(self.0.values());
        if all.hits == 0 || all.hits == all.of {
            // Nothing to resample: as if each person were one trial.
            let n = people.len() as u32;
            let hits = if all.hits == 0 { 0 } else { n };
            return Rate { hits, of: n }.interval();
        }
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut draw = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            people[(seed % people.len() as u64) as usize]
        };
        let mut rates: Vec<f64> = (0..2000)
            .map(|_| {
                let t = Self::total((0..people.len()).map(|_| draw()));
                f64::from(t.hits) / f64::from(t.of)
            })
            .collect();
        rates.sort_by(f64::total_cmp);
        (rates[50], rates[1949])
    }
}

impl std::fmt::Display for Personal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let all = Self::total(self.0.values());
        if all.of == 0 {
            return f.write_str("-");
        }
        let (a, b) = self.interval();
        let p = 100.0 * f64::from(all.hits) / f64::from(all.of);
        write!(
            f,
            "{p:.1} % ({:.1}-{:.1}; {}/{}, {} people)",
            100.0 * a,
            100.0 * b,
            all.hits,
            all.of,
            self.0.len()
        )
    }
}

impl std::fmt::Display for Rate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.of == 0 {
            return f.write_str("-");
        }
        let (a, b) = self.interval();
        let p = 100.0 * f64::from(self.hits) / f64::from(self.of);
        write!(
            f,
            "{p:.1} % ({:.1}-{:.1}; {}/{})",
            100.0 * a,
            100.0 * b,
            self.hits,
            self.of
        )
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Score {
    pub clips: u32,
    pub minutes: f64,
    pub passages: u32,
    /// Motion was reported while the person was there.
    pub motion: Rate,
    /// The whole passage is in the files, without and with five seconds before.
    pub recorded: Rate,
    pub recorded_pre_roll: Rate,
    pub found: Rate,
    /// The same with people who are hidden for most of the passage. They
    /// count nowhere else.
    pub found_hidden_too: Rate,
    /// Found passages that became more than one in the log.
    pub split: Rate,
    /// Passages with more than one log entry of their own. Unlike `split`,
    /// this leaves out entries that are mostly about somebody else.
    pub twice: Rate,
    /// Logged passages that hold more than one person.
    pub merged: Rate,
    pub switches: u32,
    /// Of found passages with a known direction.
    pub direction_right: Rate,
    pub direction_wrong: Rate,
    /// Of log entries, against the person each is mostly about. A passage can
    /// be credited with a neighbour's entry above, which is right for them.
    pub entry_right: Rate,
    pub entry_wrong: Rate,
    /// Logged although nobody was there; needs complete ground truth.
    pub extra: Rate,
    /// Logged where nobody is annotated, although the annotation may be
    /// incomplete: reflections, and people in the background.
    pub unknown: Rate,
    /// Time in clips in which nobody appears, and what happened in it.
    pub empty_hours: f64,
    pub empty_triggers: u32,
    pub empty_logged: u32,
    pub stamps_checked: u32,
    pub stamps_wrong: u32,
    pub dropped: u64,
    /// Failures for a closer look: clip, second, what.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<(String, f64, &'static str)>,
}

/// Which track covers which person, step by step.
pub struct Matches {
    /// For each ground-truth passage, the track on it at every analysed frame.
    pub on: Vec<Vec<(u64, u64)>>,
}

/// How well a tracked body fits an annotation, `None` if it is someone else.
fn fits(truth: &Passed, r: &NormRect, body: &NormRect) -> Option<f32> {
    if !truth.head {
        let v = iou(r, body);
        return (v >= 0.3).then_some(v);
    }
    let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
    let inside = x >= body.x
        && x <= body.x + body.w
        && y >= body.y - 0.05 * body.h
        && y <= body.y + 0.6 * body.h;
    // Closest to the middle of the top.
    inside.then(|| {
        1.0 - (x - body.x - body.w / 2.0).abs() / body.w - 0.5 * (y - body.y).abs() / body.h
    })
}

pub fn matches(o: &Outcome) -> Matches {
    let mut at: HashMap<u64, Vec<(u64, NormRect)>> = HashMap::new();
    for t in &o.tracks {
        for s in &t.seen {
            at.entry(s.frame).or_default().push((t.id, s.body));
        }
    }
    let mut on = vec![vec![]; o.truth.passed.len()];
    for frame in &o.steps {
        let Some(bodies) = at.get(frame) else {
            continue;
        };
        let mut pairs = vec![];
        for (i, p) in o.truth.passed.iter().enumerate() {
            let Some(r) = p.at(*frame, 3) else { continue };
            for (k, (_, body)) in bodies.iter().enumerate() {
                if let Some(v) = fits(p, r, body) {
                    // A match holds for as long as it fits (CLEAR MOT), or
                    // people standing close together would seem to swap.
                    let kept = on[i]
                        .last()
                        .is_some_and(|l: &(u64, u64)| l.1 == bodies[k].0);
                    pairs.push((v + f32::from(u8::from(kept)) * 2.0, i, k));
                }
            }
        }
        pairs.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (mut people, mut taken) = (vec![], vec![]);
        for (_, i, k) in pairs {
            if !people.contains(&i) && !taken.contains(&k) {
                people.push(i);
                taken.push(k);
                on[i].push((*frame, bodies[k].0));
            }
        }
    }
    Matches { on }
}

/// Looks that make up as much time as three at 10 per second, so that results
/// at different rates can be compared.
fn least_looks(o: &Outcome) -> u32 {
    let mut apart: Vec<u64> = o.steps.windows(2).map(|w| w[1] - w[0]).collect();
    apart.sort_unstable();
    let usual = apart.get(apart.len() / 2).copied().unwrap_or(1).max(1);
    (0.3 * f64::from(o.clip.fps) / usual as f64)
        .round()
        .max(1.0) as u32
}

/// Tracks that cover a substantial part of one ground-truth passage.
fn substantial(on: &[(u64, u64)], least: u32) -> Vec<(u64, u32)> {
    let mut count: BTreeMap<u64, u32> = BTreeMap::new();
    on.iter()
        .for_each(|(_, t)| *count.entry(*t).or_default() += 1);
    let all = on.len() as f32;
    let mut v: Vec<_> = count
        .into_iter()
        .filter(|(_, n)| *n >= least.min(on.len() as u32) && *n as f32 >= 0.15 * all)
        .collect();
    v.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    v
}

/// The passage each track covers for longest.
fn owners(m: &Matches) -> HashMap<u64, usize> {
    let mut best: HashMap<u64, (usize, usize)> = HashMap::new();
    for (i, on) in m.on.iter().enumerate() {
        let mut count: BTreeMap<u64, usize> = BTreeMap::new();
        on.iter()
            .for_each(|(_, t)| *count.entry(*t).or_default() += 1);
        for (t, n) in count {
            let b = best.entry(t).or_insert((n, i));
            if n > b.0 {
                *b = (n, i);
            }
        }
    }
    best.into_iter().map(|(t, (_, i))| (t, i)).collect()
}

/// The logged track that best covers each ground-truth passage.
pub fn best_tracks<'a>(o: &'a Outcome, m: &Matches) -> Vec<Option<&'a Track>> {
    let logged: HashMap<u64, &Track> = o
        .tracks
        .iter()
        .filter(|t| t.logged)
        .map(|t| (t.id, t))
        .collect();
    let least = least_looks(o);
    m.on.iter()
        .map(|on| {
            substantial(on, least)
                .iter()
                .find_map(|(t, _)| logged.get(t).copied())
        })
        .collect()
}

fn covered(parts: &[[f64; 2]], from: f64, to: f64) -> bool {
    // Files that follow each other touch to within a frame.
    let mut at = from;
    for p in parts {
        if p[0] <= at + 0.05 {
            at = at.max(p[1]);
        }
    }
    at + 0.05 >= to
}

/// Whether an annotated passage starts or ends at the configured door, so
/// that the door rule can be judged by it.
fn at_the_door(o: &Outcome, p: &Passed) -> bool {
    let Some([x, y, w, h]) = o.clip.door else {
        return false;
    };
    let end = match p.direction {
        Some(Direction::In) => p.boxes.values().next(),
        Some(Direction::Out) => p.boxes.values().next_back(),
        _ => None,
    };
    end.is_some_and(|r| {
        let both = ((r.x + r.w).min(x + w) - r.x.max(x)).max(0.0)
            * ((r.y + r.h).min(y + h) - r.y.max(y)).max(0.0);
        both >= 0.5 * r.w * r.h
    })
}

/// Annotated, but behind something for most of the time.
fn is_hidden(o: &Outcome, p: &Passed) -> bool {
    let inside = |r: &&NormRect| {
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        o.clip
            .hidden
            .iter()
            .any(|[x, y, w, h]| cx >= *x && cx <= x + w && cy >= *y && cy <= y + h)
    };
    p.boxes.values().filter(inside).count() * 5 >= p.boxes.len() * 3
}

impl Score {
    pub fn add(&mut self, o: &Outcome) {
        let fps = f64::from(o.clip.fps);
        let m = matches(o);
        let logged: HashMap<u64, &Track> = o
            .tracks
            .iter()
            .filter(|t| t.logged)
            .map(|t| (t.id, t))
            .collect();
        self.clips += 1;
        self.minutes += o.seconds / 60.0;
        self.stamps_checked += o.stamps.checked;
        self.stamps_wrong += o.stamps.wrong;
        self.dropped += o.load.dropped;
        let mut fail = |s: f64, what| self.failures.push((o.clip.id.clone(), s, what));
        if o.clip.truth == TruthKind::Empty {
            self.empty_hours += o.seconds / 3600.0;
            self.empty_triggers += o.motion.len() as u32;
            self.empty_logged += logged.len() as u32;
            o.motion
                .iter()
                .for_each(|m| fail(m[0], "motion in an empty scene"));
            logged
                .values()
                .for_each(|t| fail(t.start_s, "logged in an empty scene"));
            return;
        }
        let mut people_on: HashMap<u64, u32> = HashMap::new();
        let mut touched: Vec<u64> = vec![];
        let owners = owners(&m);
        let least = least_looks(o);
        for (i, (p, on)) in o.truth.passed.iter().zip(&m.on).enumerate() {
            let (from, to) = (p.first() as f64 / fps, p.last() as f64 / fps);
            touched.extend(on.iter().map(|x| x.1));
            let tracks: Vec<_> = substantial(on, least)
                .into_iter()
                .filter(|t| logged.contains_key(&t.0))
                .collect();
            self.found_hidden_too.add(!tracks.is_empty());
            if is_hidden(o, p) {
                continue;
            }
            self.passages += 1;
            let moved = o.motion.iter().any(|m| m[0] <= to && m[1] >= from);
            self.motion.add(moved);
            let kept = covered(&o.recorded, from, to.min(o.seconds));
            self.recorded.add(kept);
            self.recorded_pre_roll.add(covered(
                &o.recorded,
                (from - 5.0).max(0.1),
                to.min(o.seconds),
            ));
            if !moved {
                fail(from, "no motion");
            } else if !kept {
                fail(from, "not fully recorded");
            }
            self.found.add(!tracks.is_empty());
            let Some(&(main, _)) = tracks.first() else {
                fail(from, "missed");
                continue;
            };
            tracks
                .iter()
                .for_each(|t| *people_on.entry(t.0).or_default() += 1);
            self.split.add(tracks.len() > 1);
            if tracks.len() > 1 {
                fail(from, "split");
            }
            let own = tracks.iter().filter(|t| owners.get(&t.0) == Some(&i));
            let twice = own.count() > 1;
            self.twice.add(twice);
            if twice {
                fail(from, "logged twice");
            }
            self.switches += on.windows(2).filter(|w| w[0].1 != w[1].1).count() as u32;
            if at_the_door(o, p)
                && let Some(d) = p.direction
            {
                // The end of the passage that is at the door decides.
                let edge = if d == Direction::In {
                    tracks
                        .iter()
                        .min_by(|a, b| logged[&a.0].start_s.total_cmp(&logged[&b.0].start_s))
                } else {
                    tracks
                        .iter()
                        .max_by(|a, b| logged[&a.0].end_s.total_cmp(&logged[&b.0].end_s))
                };
                let got = logged[&edge.map_or(main, |t| t.0)].direction;
                self.direction_right.add(got == d);
                self.direction_wrong
                    .add(got != d && got != Direction::Unknown);
                if got != d {
                    fail(
                        from,
                        if got == Direction::Unknown {
                            "direction unknown"
                        } else {
                            "direction wrong"
                        },
                    );
                }
            }
        }
        for (id, t) in &logged {
            if let Some(n) = people_on.get(id) {
                self.merged.add(*n > 1);
                if *n > 1 {
                    fail(t.start_s, "merged");
                }
            }
            if let Some(p) = owners.get(id).map(|i| &o.truth.passed[*i])
                && at_the_door(o, p)
                && let Some(d) = p.direction
            {
                self.entry_right.add(t.direction == d);
                self.entry_wrong
                    .add(t.direction != d && t.direction != Direction::Unknown);
            }
            self.unknown.add(!touched.contains(id));
            if o.truth.complete {
                self.extra.add(!touched.contains(id));
                if !touched.contains(id) {
                    fail(t.start_s, "nobody there");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wilson_interval_is_sane() {
        let (a, b) = Rate { hits: 0, of: 100 }.interval();
        assert!(a == 0.0 && (0.036..0.038).contains(&b));
        let (a, b) = Rate { hits: 50, of: 100 }.interval();
        assert!((0.40..0.41).contains(&a) && (0.59..0.60).contains(&b));
    }

    #[test]
    fn coverage_joins_neighbouring_files() {
        let files = [[1.0, 5.0], [5.01, 9.0], [20.0, 30.0]];
        assert!(covered(&files, 2.0, 8.0));
        assert!(!covered(&files, 0.5, 8.0));
        assert!(!covered(&files, 8.0, 21.0));
    }

    #[test]
    fn a_track_belongs_to_the_passage_it_covers_longest() {
        let on = |t: u64, n: u64| (0..n).map(move |f| (f, t));
        let m = Matches {
            on: vec![
                on(1, 9).chain(on(2, 4)).collect(),
                on(2, 8).chain(on(3, 2)).collect(),
            ],
        };
        assert_eq!(owners(&m), HashMap::from([(1, 0), (2, 1), (3, 1)]));
    }

    #[test]
    fn short_visits_of_a_track_do_not_count() {
        let on: Vec<(u64, u64)> = (0..20).map(|f| (f, if f < 18 { 1 } else { 2 })).collect();
        assert_eq!(substantial(&on, 3), [(1, 18)]);
        assert_eq!(substantial(&[(0, 7), (1, 7)], 3), [(7, 2)]);
    }
}

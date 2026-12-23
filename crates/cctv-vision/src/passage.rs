//! What is known about one tracked person, and the passage it becomes.
use cctv_core::{Direction, Embedding, FaceSample, Frame, GalleryEntry, Passage};
use chrono::{DateTime, Utc};
use std::sync::Arc;

use crate::{
    geom::Rect,
    identity::{Latest, LiveName, Observation, Observations, SecondPerson, dot, identify},
    image::Bgr,
    tracker::Appearance,
};

/// A face less like the others than this may be somebody else's.
const OTHER_PERSON: f32 = 0.25;
/// Such faces count when they look alike, and when there are enough.
const ALIKE: f32 = 0.4;
const STRANGE_FACES: usize = 2;
/// Quality a face needs to give its track to somebody else.
const SPEAKS: f32 = 0.45;
/// Quality of faces that decide whether two tracks are one person.
const CLEAR: f32 = 0.6;
/// Looks at each end of a track that decide where it was: so many at least,
/// and all within this time.
const MIN_ENDS: usize = 3;
const END_SECONDS: f64 = 0.25;
/// Shorter appearances are flicker of the detector.
const MIN_SECONDS: f64 = 0.15;
/// Bounds the memory for somebody who stays: minutes at full rate.
const MAX_STEPS: usize = 6000;
const KEPT_ENDS: usize = 500;
/// Somebody lost for so long may still be one passage.
const LOST_SECONDS: f64 = 1.0;
/// Somebody missed for longer may be somebody else when the track goes on, so
/// their name is not shown before their face is seen again.
const AWAY_SECONDS: f64 = 0.3;
/// A second box on somebody, such as a raised arm, does not last longer, and
/// comes with the first one: later it may be a person behind them.
const FRAGMENT_SECONDS: f64 = 1.5;
const FRAGMENT_BEGINS: f64 = 0.15;
/// So much of the smaller box lies in the other when both are one person. Two
/// people next to each other overlap less.
const NESTED: f32 = 0.8;
/// Likeness of clothes to count as one passage. On MEVA, 95 % of bodies are
/// this much like themselves a moment later, and under 5 % of others are.
const SAME_BODY: f32 = 0.95;
/// Part of the door area's height, from below, that belongs to the threshold.
/// At the first real door the feet of people in the corridor behind it stayed
/// 0.27 above the lower edge, and those of who came through got to within 0.07.
const THRESHOLD_ZONE: f32 = 0.15;
/// How far the feet of somebody passing by move up or down, as a part of their
/// height. There it was at most 0.12; who comes or leaves through a door on
/// MEVA, but is seen no nearer, moves by 0.24 and more in most cases.
const PASSING_BY: f32 = 0.2;
/// Looks averaged for how somebody was dressed at first.
const FIRST_LOOKS: u32 = 10;
/// A face is drawn for so long without being seen again.
const FACE_SECONDS: f64 = 0.3;

/// Whether a body is in the doorway. The camera looks down, so someone in the
/// room but in front of the door covers it too; their feet give them away.
pub fn in_door(body: &Rect, door: &Rect, frame_h: f32) -> bool {
    let feet_limit = door.bottom() + 0.025 * frame_h;
    let mostly_inside = body.intersection(door) >= 0.6 * body.area();
    mostly_inside && body.cx() >= door.x && body.cx() <= door.right() && body.bottom() <= feet_limit
}

/// Whether a body is seen through the open door: its feet are above the lowest
/// part of the door area, where the threshold is.
pub fn beyond_door(body: &Rect, door: &Rect, frame_h: f32) -> bool {
    in_door(body, door, frame_h) && body.bottom() < door.bottom() - THRESHOLD_ZONE * door.h
}

pub fn direction(started_in_door: bool, ended_in_door: bool) -> Direction {
    match (started_in_door, ended_in_door) {
        (true, false) => Direction::In,
        (false, true) => Direction::Out,
        _ => Direction::Unknown,
    }
}

/// Where a track began and ended relative to the door. Constant size.
/// Direction from where the first and the last `ends` boxes were. A single odd
/// box at either end is outvoted unless the track is very short.
fn vote(inside: &[bool], ends: usize) -> Direction {
    let (Some(&first), Some(&last)) = (inside.first(), inside.last()) else {
        return Direction::Unknown;
    };
    if inside.len() < 2 * ends {
        return direction(first, last);
    }
    let most = |v: &[bool]| v.iter().filter(|b| **b).count() * 2 > v.len();
    direction(most(&inside[..ends]), most(&inside[inside.len() - ends..]))
}

/// One look at a person.
#[derive(Debug, Clone, Copy)]
pub struct Step {
    /// Seconds on the pipeline's clock.
    pub now: f64,
    /// When the pipeline looked before that, whoever it saw.
    pub last_look: f64,
    pub at: DateTime<Utc>,
    pub rect: Rect,
    pub score: f32,
    /// In the door area, if there is one.
    pub inside: Option<bool>,
    /// Behind the open door, short of the threshold.
    pub beyond: bool,
    pub moving: bool,
    /// The lights were just switched or the camera is adjusting to them.
    pub light_changed: bool,
}

struct Snapshot {
    now: f64,
    frame: Arc<Frame>,
    rank: f32,
}

/// What is remembered of a tracked person until the passage is reported.
pub struct Person {
    trail: Vec<Step>,
    pub faces: Observations,
    /// The latest faces, if they do not look like the ones before.
    pub strange: Vec<(f64, Observation)>,
    /// When a face last agreed with the others.
    pub agreed_at: f64,
    /// The latest face did not look like the others.
    pub odd_now: bool,
    /// The latest face, the body it was on and when that was.
    pub face_now: Option<(Rect, Rect, f64)>,
    pub embedded_at: f64,
    /// What the log would say now.
    pub identity: Option<(i64, f32)>,
    pub live: LiveName,
    /// The latest face, whether or not it agrees with the others: what it
    /// looks like, its quality and when it was seen.
    latest: Option<(Embedding, f32, f64)>,
    /// The faces are of two people, so the log must not say one of them.
    pub mixed: bool,
    snapshot: Snapshot,
    /// What the body looked like when it was first and last seen.
    looks: Option<(Appearance, Appearance)>,
    looked: u32,
    /// Tracks that turned out to be this person too.
    pub parts: Vec<u64>,
    /// The best view before that one, in case the track has to be split.
    earlier: Option<Snapshot>,
}

impl Person {
    pub fn new(frame: &Arc<Frame>, now: f64) -> Self {
        Self {
            trail: vec![],
            faces: Observations::default(),
            strange: vec![],
            agreed_at: f64::NEG_INFINITY,
            odd_now: false,
            face_now: None,
            embedded_at: f64::NEG_INFINITY,
            identity: None,
            live: LiveName::default(),
            latest: None,
            mixed: false,
            snapshot: Snapshot {
                now,
                frame: frame.clone(),
                rank: 0.0,
            },
            earlier: None,
            looks: None,
            looked: 0,
            parts: vec![],
        }
    }

    /// The first look is an average over the first second or so, the last one
    /// over the latest: one box may already be on somebody else.
    pub fn observe_look(&mut self, look: &Appearance) {
        self.looked += 1;
        match &mut self.looks {
            Some((first, last)) => {
                if self.looked <= FIRST_LOOKS {
                    first.blend(look, 1.0 / self.looked as f32);
                }
                last.blend(look, (1.0 / self.looked as f32).max(0.1));
            }
            none => *none = Some((look.clone(), look.clone())),
        }
    }

    /// How far apart the end of this track and the start of `next` are, `None`
    /// if they cannot be one person who was lost in between.
    pub fn gap_to(&self, next: &Person) -> Option<f32> {
        let (end, start) = (self.trail.last()?, next.trail.first()?);
        let gap = start.now - end.now;
        if !(-0.2..=LOST_SECONDS).contains(&gap) {
            return None;
        }
        let (a, b) = (&end.rect, &start.rect);
        let size = a.h.max(b.h).max(1.0);
        let apart = (a.cx() - b.cx()).hypot(a.cy() - b.cy()) / size;
        let ratio = a.h / b.h.max(1.0);
        let light_changed = end.light_changed || start.light_changed;
        // While the picture is white nobody is detected, but they walk on.
        let reach = match light_changed {
            true => 0.25f32.max(0.2 + 0.3 * gap as f32),
            false => 0.25,
        };
        if apart > reach || !(0.5..=2.0).contains(&ratio) {
            return None;
        }
        let like = self.looks.as_ref()?.1.likeness(&next.looks.as_ref()?.0);
        // Clothes change their colour with the light; the place has to do.
        if like < SAME_BODY && !light_changed {
            return None;
        }
        let clear = |p: &Person| p.faces.best_quality() >= CLEAR;
        if clear(self) && clear(next) {
            let (x, y) = (self.faces.consensus()?, next.faces.consensus()?);
            if dot(&x.embedding, &y.embedding) < ALIKE {
                return None;
            }
        }
        Some(apart + 1.0 - like)
    }

    pub fn observe(&mut self, frame: &Arc<Frame>, step: Step) {
        // Looks are far apart while nothing moves, which hides nobody.
        let away = (self.trail.last())
            .is_some_and(|s| s.now < step.last_look && step.now - s.now > AWAY_SECONDS);
        if away && !self.faces.is_empty() {
            self.live.doubt(step.now);
        }
        if self.trail.len() >= MAX_STEPS {
            // Somebody stands here for long: thin out the middle, because the
            // ends decide the direction.
            let (keep, mut n) = (KEPT_ENDS..self.trail.len() - KEPT_ENDS, 0);
            self.trail.retain(|_| {
                n += 1;
                !keep.contains(&(n - 1)) || n % 2 == 0
            });
        }
        self.trail.push(step);
        let rank = step.score * step.rect.h / frame.height as f32;
        self.offer_snapshot(frame, step.now, rank);
    }

    /// Any usable face outranks a view without one.
    pub fn offer_face_snapshot(&mut self, frame: &Arc<Frame>, now: f64, quality: f32) {
        self.offer_snapshot(frame, now, 10.0 + quality);
    }

    fn offer_snapshot(&mut self, frame: &Arc<Frame>, now: f64, rank: f32) {
        if rank > self.snapshot.rank + 0.02 {
            let new = Snapshot {
                now,
                frame: frame.clone(),
                rank,
            };
            let old = std::mem::replace(&mut self.snapshot, new);
            if self.earlier.as_ref().is_none_or(|e| now - e.now > 1.0) {
                self.earlier = Some(old);
            }
        }
    }

    pub fn displaced(&self) -> bool {
        let Some(a) = self.trail.first().map(|s| s.rect) else {
            return false;
        };
        let moved = |b: &Rect| {
            let grew = b.area() / a.area().max(1.0);
            (a.cx() - b.cx()).abs() > 0.25 * a.w
                || (a.cy() - b.cy()).abs() > 0.15 * a.h
                || !(0.67..1.5).contains(&grew)
        };
        self.trail
            .iter()
            .filter(|s| moved(&s.rect))
            .nth(1)
            .is_some()
    }

    fn moving_share(&self) -> f32 {
        self.trail.iter().filter(|s| s.moving).count() as f32 / self.trail.len().max(1) as f32
    }

    /// When something last moved where this person was, or else when they came.
    pub fn moved_at(&self) -> f64 {
        let moved = self.trail.iter().rev().find(|s| s.moving);
        moved.or(self.trail.first()).map_or(f64::MIN, |s| s.now)
    }

    /// Never left its place and nothing moved there: an object.
    pub fn is_static(&self) -> bool {
        self.moving_share() < 0.2 && !self.displaced()
    }

    /// Whether this was a person rather than a detector's mistake. A missing
    /// face alone never rules somebody out.
    pub fn is_real(&self, min_seen: u32) -> bool {
        let (Some(first), Some(last)) = (self.trail.first(), self.trail.last()) else {
            return false;
        };
        let best = self.trail.iter().map(|s| s.score).fold(0.0, f32::max);
        let moving = self.moving_share();
        self.trail.len() >= min_seen as usize
            && last.now - first.now >= MIN_SECONDS
            && best >= 0.55
            && (self.displaced()
                || (moving >= 0.3 && !self.faces.is_empty())
                || (moving >= 0.6 && best >= 0.8))
    }

    /// Whether this was only a second box on `other`: short, seen from the same
    /// moment on, without a face or a direction, and mostly one box inside the
    /// other.
    pub fn is_fragment_of(&self, other: &Person) -> bool {
        let other = &other.trail;
        let (Some(first), Some(last), Some(theirs)) =
            (self.trail.first(), self.trail.last(), other.first())
        else {
            return false;
        };
        if last.now - first.now > FRAGMENT_SECONDS
            || (first.now - theirs.now).abs() > FRAGMENT_BEGINS
            || !self.faces.is_empty()
            || self.direction() != Direction::Unknown
        {
            return false;
        }
        let from = other.partition_point(|s| s.now < first.now);
        let nested: Vec<bool> = (other[from..].iter())
            .take_while(|o| o.now <= last.now)
            .filter_map(|o| Some((o, self.trail.iter().find(|s| s.now == o.now)?)))
            .map(|(o, s)| {
                let smaller = s.rect.area().min(o.rect.area());
                s.rect.intersection(&o.rect) >= NESTED * smaller
            })
            .collect();
        nested.len() >= 2
            && nested.len() * 2 >= self.trail.len()
            && nested.iter().filter(|n| **n).count() * 2 >= nested.len()
    }

    /// Only ever seen through the open door, and neither coming nearer nor
    /// going away: somebody passing by outside.
    pub fn passed_outside(&self) -> bool {
        let of = |pick: fn(f32, f32) -> f32, v: fn(&Rect) -> f32| {
            self.trail.iter().map(|s| v(&s.rect)).reduce(pick)
        };
        let (Some(near), Some(far), Some(tall)) = (
            of(f32::max, Rect::bottom),
            of(f32::min, Rect::bottom),
            of(f32::max, |r| r.h),
        ) else {
            return false;
        };
        self.trail.iter().all(|s| s.beyond) && near - far < PASSING_BY * tall
    }

    pub fn direction(&self) -> Direction {
        let inside: Vec<bool> = self.trail.iter().filter_map(|s| s.inside).collect();
        let (Some(first), Some(last)) = (self.trail.first(), self.trail.last()) else {
            return Direction::Unknown;
        };
        // As long at every frame rate.
        let near = |t: f64| {
            let close = |s: &&Step| (s.now - t).abs() <= END_SECONDS;
            self.trail.iter().filter(close).count()
        };
        let ends = near(first.now).min(near(last.now)).max(MIN_ENDS);
        match vote(&inside, ends) {
            Direction::Unknown if inside.first() == Some(&true) && inside.last() == Some(&true) => {
                self.approach(ends)
            }
            d => d,
        }
    }

    /// For somebody who was in the door area at both ends: the camera is
    /// inside, so who comes in gets taller and lower in the picture, and who
    /// leaves the opposite. Both must be clear.
    fn approach(&self, ends: usize) -> Direction {
        if self.trail.len() < 2 * ends {
            return Direction::Unknown;
        }
        let middle = |part: &[Step], of: fn(&Rect) -> f32| {
            let mut v: Vec<f32> = part.iter().map(|s| of(&s.rect)).collect();
            v.sort_by(f32::total_cmp);
            v[v.len() / 2]
        };
        let (a, b) = (&self.trail[..ends], &self.trail[self.trail.len() - ends..]);
        let height = |p| middle(p, |r| r.h);
        let (grew, lower) = (
            height(b) / height(a).max(1.0),
            (middle(b, Rect::bottom) - middle(a, Rect::bottom)) / height(a).max(1.0),
        );
        let (ratio, shift) = (1.15, 0.05);
        if grew >= ratio && lower >= shift {
            Direction::In
        } else if grew <= 1.0 / ratio && lower <= -shift {
            Direction::Out
        } else {
            Direction::Unknown
        }
    }

    /// Two people have been taken for one, the second showing up between the
    /// two times. Keeps the first and returns the second with the time of the
    /// handover, which is where the boxes fit each other worst.
    pub fn split(&mut self, from: f64, until: f64, frame: &Arc<Frame>) -> Option<(Person, f64)> {
        let fit = |i: usize| self.trail[i - 1].rect.iou(&self.trail[i].rect);
        let i = (1..self.trail.len())
            .filter(|&i| self.trail[i].now > from && self.trail[i].now <= until)
            .min_by(|&a, &b| fit(a).total_cmp(&fit(b)))?;
        let mut newer = Person::new(frame, self.trail[i].now);
        newer.trail = self.trail.split_off(i);
        let cut = newer.trail.first()?.now;
        self.odd_now = false;
        let since = self.strange.first().map_or(cut, |s| s.0);
        self.faces.others.retain(|o| o.0 < since);
        for (now, o) in self.strange.drain(..) {
            newer.agreed_at = now;
            newer.faces.push(o);
        }
        newer.embedded_at = self.embedded_at;
        newer.looks = self.looks.as_ref().map(|l| (l.1.clone(), l.1.clone()));
        newer.face_now = self.face_now.take();
        newer.latest = self.latest.take();
        if self.snapshot.now >= cut {
            let theirs = |s: &Snapshot| s.now < cut;
            if let Some(mine) = self.earlier.take().filter(theirs) {
                newer.snapshot = std::mem::replace(&mut self.snapshot, mine);
            }
        }
        Some((newer, cut))
    }

    /// Where the face is now that the body is at `body`: faces are looked at
    /// after the boxes are out, and in turns.
    pub fn face_in(&self, body: &Rect, now: f64) -> Option<Rect> {
        let (then, face, _) = self.face_now.filter(|f| now - f.2 <= FACE_SECONDS)?;
        let s = body.w / then.w.max(1.0);
        // A body coming into the picture widens at once; its face does not.
        Some(Rect::new(
            body.x + (face.cx() - then.x) * s - face.w / 2.0,
            body.y + (face.cy() - then.y) * s - face.h / 2.0,
            face.w,
            face.h,
        ))
    }

    pub fn last_score(&self) -> f32 {
        self.trail.last().map_or(0.0, |s| s.score)
    }

    pub fn last_rect(&self) -> Option<Rect> {
        self.trail.last().map(|s| s.rect)
    }

    /// Takes in another face. Faces that stop looking like the earlier ones
    /// but agree with each other belong to somebody else; then the result is
    /// the time since when that may be so.
    pub fn add_face(&mut self, face: Observation, now: f64) -> Option<f64> {
        self.latest = Some((face.embedding, face.quality, now));
        let agrees = self
            .faces
            .consensus()
            .is_none_or(|c| dot(&c.embedding, &face.embedding) >= OTHER_PERSON);
        self.odd_now = !agrees;
        if agrees {
            self.strange.clear();
            self.agreed_at = now;
            self.faces.push(face);
            return None;
        }
        self.faces.push_other((now, face.embedding));
        // Faces from the side or in blur look like anybody.
        if face.quality < SPEAKS {
            return None;
        }
        self.strange
            .retain(|(_, o)| dot(&o.embedding, &face.embedding) >= ALIKE);
        self.strange.push((now, face));
        (self.strange.len() >= STRANGE_FACES).then_some(self.agreed_at)
    }

    pub fn identify(&mut self, gallery: &[GalleryEntry], threshold: f32) {
        let vote = (self.faces.consensus()).map_or(Ok(None), |c| identify(&c, gallery, threshold));
        self.mixed = vote == Err(SecondPerson);
        self.identity = vote.unwrap_or_default();
        let latest = (self.latest.as_ref())
            .zip(self.identity)
            .map(|((e, quality, at), (p, _))| {
                let theirs = gallery.iter().filter(|g| g.person_id == p);
                Latest {
                    like: theirs.map(|g| dot(e, &g.embedding)).fold(0.0, f32::max),
                    at: *at,
                    speaks: *quality >= SPEAKS,
                }
            });
        self.live.follow(self.identity, latest, threshold);
    }

    /// This lost person was found again as `newer`. `part` is the one of the
    /// two track ids that is given up.
    pub fn absorb(&mut self, newer: Person, part: u64) {
        self.trail.extend(newer.trail);
        self.faces.absorb(newer.faces);
        self.live.absorb(newer.live);
        self.latest = newer.latest;
        self.looks = match (self.looks.take(), newer.looks) {
            (Some((first, _)), Some((_, last))) => Some((first, last)),
            (mine, theirs) => mine.or(theirs),
        };
        self.parts.extend(newer.parts);
        self.parts.push(part);
        self.strange.clear();
        self.agreed_at = newer.agreed_at;
        self.odd_now = newer.odd_now;
        self.face_now = newer.face_now;
        self.embedded_at = newer.embedded_at;
        if newer.snapshot.rank > self.snapshot.rank {
            self.snapshot = newer.snapshot;
        }
    }

    pub fn into_passage(self, track_id: u64, picture: impl FnOnce(&Frame) -> Bgr) -> Passage {
        let jpeg = |img: Bgr, quality| {
            img.encode_jpeg(quality).unwrap_or_else(|e| {
                tracing::error!("encoding picture of track {track_id}: {e:#}");
                vec![]
            })
        };
        // With a face, the store would group the passage with somebody after all.
        let whole = self.faces.consensus().filter(|_| !self.mixed);
        let face = whole.map(|c| FaceSample {
            embedding: c.embedding,
            quality: c.best.quality,
            crop_jpeg: jpeg(c.best.crop.clone(), 90),
        });
        let seen = self.snapshot.frame.captured_at;
        Passage {
            track_id,
            started_at: self.trail.first().map_or(seen, |s| s.at),
            ended_at: self.trail.last().map_or(seen, |s| s.at),
            direction: self.direction(),
            person_id: self.identity.map(|i| i.0),
            similarity: self.identity.map(|i| i.1),
            face,
            snapshot_jpeg: jpeg(picture(&self.snapshot.frame), 85),
            joined_track_ids: self.parts,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOOR: Rect = Rect {
        x: 557.0,
        y: 108.0,
        w: 499.0,
        h: 918.0,
    };

    fn walk(places: &[Rect]) -> Direction {
        let inside: Vec<bool> = places.iter().map(|r| in_door(r, &DOOR, 1080.0)).collect();
        vote(&inside, 3)
    }
    fn doorway() -> Rect {
        Rect::new(650.0, 250.0, 280.0, 760.0)
    }
    fn room() -> Rect {
        Rect::new(1300.0, 300.0, 400.0, 780.0)
    }

    #[test]
    fn door_rule() {
        let half = Rect::new(900.0, 260.0, 320.0, 800.0);
        assert_eq!(
            walk(&[
                doorway(),
                doorway(),
                doorway(),
                half,
                room(),
                room(),
                room()
            ]),
            Direction::In
        );
        assert_eq!(
            walk(&[
                room(),
                room(),
                room(),
                half,
                doorway(),
                doorway(),
                doorway()
            ]),
            Direction::Out
        );
        assert_eq!(walk(&[room(); 8]), Direction::Unknown);
        assert_eq!(walk(&[doorway(); 8]), Direction::Unknown);
        assert_eq!(walk(&[]), Direction::Unknown);
    }

    #[test]
    fn short_track_still_has_a_direction() {
        assert_eq!(walk(&[doorway(), half_way(), room()]), Direction::In);
    }
    fn half_way() -> Rect {
        Rect::new(1000.0, 260.0, 320.0, 800.0)
    }

    #[test]
    fn walking_at_the_camera_in_front_of_the_door_is_leaving_it() {
        let close = Rect::new(600.0, 400.0, 420.0, 680.0);
        assert!(!in_door(&close, &DOOR, 1080.0));
        assert_eq!(
            walk(&[doorway(), doorway(), doorway(), close, close, close]),
            Direction::In
        );
    }

    #[test]
    fn who_passes_by_outside_is_told_from_who_steps_into_the_doorway() {
        let f = frame();
        let seen = |feet: &[f32]| {
            let mut p = Person::new(&f, 0.0);
            for (i, feet) in feet.iter().enumerate() {
                let r = Rect::new(600.0 + 40.0 * i as f32, 200.0, 200.0, feet - 200.0);
                let mut s = step(i as u32, r, 0.9, true);
                s.beyond = beyond_door(&r, &DOOR, 1080.0);
                p.observe(&f, s);
            }
            p.passed_outside()
        };
        assert!(seen(&[650.0, 700.0, 730.0, 700.0]));
        assert!(!seen(&[600.0, 700.0, 850.0]), "comes nearer");
        assert!(!seen(&[650.0, 780.0, 1000.0, 780.0, 650.0]), "turned back");
        let beside = Rect::new(1300.0, 200.0, 150.0, 400.0);
        assert!(
            !beyond_door(&beside, &DOOR, 1080.0),
            "in the room, far away"
        );
    }

    #[test]
    fn one_odd_box_at_the_end_is_outvoted() {
        assert_eq!(
            walk(&[
                doorway(),
                doorway(),
                doorway(),
                room(),
                room(),
                room(),
                doorway()
            ]),
            Direction::In
        );
    }

    fn step(i: u32, rect: Rect, score: f32, moving: bool) -> Step {
        Step {
            now: f64::from(i) * 0.1,
            last_look: f64::from(i) * 0.1 - 0.1,
            at: Utc::now(),
            rect,
            score,
            inside: None,
            beyond: false,
            moving,
            light_changed: false,
        }
    }

    #[test]
    fn a_track_is_split_where_the_boxes_jump() {
        let f = frame();
        let mut p = Person::new(&f, 0.0);
        for i in 0..20 {
            let x = if i < 12 {
                i as f32 * 2.0
            } else {
                100.0 + i as f32
            };
            p.observe(&f, step(i, Rect::new(x, 0.0, 30.0, 30.0), 0.9, true));
        }
        let (newer, cut) = p.split(0.5, 1.7, &f).unwrap();
        assert!((cut - 1.2).abs() < 1e-6);
        assert_eq!((p.trail.len(), newer.trail.len()), (12, 8));
        assert!(p.split(5.0, 6.0, &f).is_none());
    }

    #[test]
    fn a_long_stay_is_bounded_and_keeps_its_ends() {
        let f = frame();
        let mut p = Person::new(&f, 0.0);
        for i in 0..3 * MAX_STEPS as u32 {
            p.observe(&f, step(i, Rect::new(0.0, 0.0, 10.0, 30.0), 0.9, true));
        }
        assert!(p.trail.len() <= MAX_STEPS);
        assert_eq!(p.trail[0].now, 0.0);
        assert!(p.trail.is_sorted_by_key(|s| s.now));
    }

    fn frame() -> Arc<Frame> {
        Arc::new(Frame {
            seq: 0,
            captured_at: Utc::now(),
            width: 64,
            height: 64,
            nv12: vec![128; 64 * 96],
        })
    }

    #[test]
    fn ghosts_are_told_from_faceless_people() {
        let f = frame();
        let seen = |n: u32, pace: f32, score: f32, moving: bool| {
            let mut p = Person::new(&f, 0.0);
            (0..n).for_each(|i| {
                p.observe(
                    &f,
                    step(
                        i,
                        Rect::new(i as f32 * pace, 0.0, 10.0, 30.0),
                        score,
                        moving,
                    ),
                )
            });
            p
        };
        assert!(seen(6, 3.0, 0.8, true).is_real(3), "walked, no face");
        assert!(
            seen(6, 0.0, 0.9, true).is_real(3),
            "stood in the door, no face"
        );
        assert!(!seen(2, 9.0, 0.9, true).is_real(3), "too short");
        assert!(!seen(50, 0.0, 0.9, false).is_real(3), "object");
        assert!(seen(50, 0.0, 0.9, false).is_static());
        assert!(
            !seen(6, 3.0, 0.5, true).is_real(3),
            "never detected with confidence"
        );
    }

    #[test]
    fn a_track_with_a_second_face_is_stored_without_name_or_face() {
        let seen = |axis: usize, quality: f32, at: f64| {
            let mut embedding = [0.0; cctv_core::EMBEDDING_DIM];
            embedding[axis] = 1.0;
            Observation {
                embedding,
                quality,
                at,
                crop: Bgr::new(1, 1),
                aligned: Bgr::new(1, 1),
            }
        };
        let known = [GalleryEntry {
            person_id: 1,
            embedding: seen(0, 1.0, 0.0).embedding,
        }];
        let f = frame();
        let mut p = Person::new(&f, 0.0);
        p.observe(&f, step(0, Rect::new(0.0, 0.0, 10.0, 30.0), 0.9, true));
        for at in [0.0, 0.3, 0.6] {
            assert_eq!(p.add_face(seen(0, 0.8, at), at), None);
        }
        p.identify(&known, 0.5);
        assert_eq!(p.identity.map(|i| i.0), Some(1));
        // Too poor to give somebody a track of their own, but not nobody.
        for at in [0.7, 0.8] {
            assert_eq!(p.add_face(seen(1, 0.4, at), at), None);
        }
        p.identify(&known, 0.5);
        assert!(p.mixed && p.live.shown().is_none());
        let p = p.into_passage(5, crate::image::frame_to_bgr);
        assert!(p.person_id.is_none() && p.face.is_none());
    }

    #[test]
    fn a_name_is_hidden_after_an_absence_but_not_while_looks_are_rare() {
        let mut e = [0.0; cctv_core::EMBEDDING_DIM];
        e[0] = 1.0;
        let known = [GalleryEntry {
            person_id: 1,
            embedding: e,
        }];
        let face = |at| Observation {
            embedding: e,
            quality: 0.8,
            at,
            crop: Bgr::new(1, 1),
            aligned: Bgr::new(1, 1),
        };
        let f = frame();
        let mut p = Person::new(&f, 0.0);
        let seen = |p: &mut Person, now: f64, last_look: f64| {
            let rect = Rect::new(0.0, 0.0, 10.0, 30.0);
            let step = step(0, rect, 0.9, false);
            p.observe(
                &f,
                Step {
                    now,
                    last_look,
                    ..step
                },
            );
            p.live.shown().is_some()
        };
        seen(&mut p, 1.0, 0.9);
        p.add_face(face(1.0), 1.0);
        p.identify(&known, 0.5);
        assert!(seen(&mut p, 1.5, 1.0), "two looks a second");
        assert!(seen(&mut p, 1.7, 1.6), "missed once");
        assert!(!seen(&mut p, 2.4, 2.3), "gone for a while");
        p.identify(&known, 0.5);
        assert!(p.live.shown().is_none(), "no new face yet");
        p.add_face(face(2.5), 2.5);
        p.identify(&known, 0.5);
        assert!(p.live.shown().is_some());
    }

    #[test]
    fn passage_of_a_faceless_person_has_a_snapshot() {
        let f = frame();
        let mut p = Person::new(&f, 0.0);
        p.observe(&f, step(0, Rect::new(0.0, 0.0, 10.0, 30.0), 0.9, true));
        let p = p.into_passage(5, crate::image::frame_to_bgr);
        assert!(p.face.is_none() && p.person_id.is_none());
        assert_eq!(p.snapshot_jpeg[..2], [0xff, 0xd8]);
    }

    #[test]
    fn an_ended_track_goes_on_only_as_the_same_body_in_the_same_place() {
        let frame = Arc::new(Frame {
            seq: 1,
            captured_at: Utc::now(),
            width: 1920,
            height: 1080,
            nv12: vec![],
        });
        let seen = |from: f64, x: f32, colour: usize, light_changed: bool| {
            let mut p = Person::new(&frame, from);
            for i in 0..5 {
                let now = from + f64::from(i) * 0.1;
                p.trail.push(Step {
                    now,
                    last_look: now - 0.1,
                    at: frame.captured_at,
                    rect: Rect::new(x, 100.0, 200.0, 600.0),
                    score: 0.9,
                    inside: None,
                    beyond: false,
                    moving: true,
                    light_changed,
                });
            }
            p.observe_look(&crate::tracker::tests::look(colour));
            p
        };
        let person = |from, x, colour| seen(from, x, colour, false);
        let ended = person(0.0, 500.0, 1);
        assert!(ended.gap_to(&person(1.0, 550.0, 1)).is_some());
        assert!(ended.gap_to(&person(1.0, 550.0, 5)).is_none(), "clothes");
        assert!(ended.gap_to(&person(1.0, 900.0, 1)).is_none(), "place");
        assert!(ended.gap_to(&person(2.0, 550.0, 1)).is_none(), "time");
        assert!(ended.gap_to(&person(0.1, 550.0, 1)).is_none(), "both there");

        assert!(ended.gap_to(&seen(1.0, 550.0, 5, true)).is_some(), "lights");
        assert!(ended.gap_to(&seen(1.0, 900.0, 5, true)).is_none(), "place");

        // Lost twice: every id under which boxes went out is in the passage.
        let (mut first, mut second) = (ended, person(1.0, 550.0, 1));
        second.absorb(person(2.0, 550.0, 1), 2);
        first.absorb(second, 1);
        let p = first.into_passage(3, |_| Bgr::new(8, 8));
        assert_eq!((p.track_id, p.joined_track_ids), (3, vec![2, 1]));
    }
}

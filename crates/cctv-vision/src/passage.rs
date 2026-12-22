//! What is known about one tracked person, and the passage it becomes.
use cctv_core::{Direction, FaceSample, Frame, GalleryEntry, Passage};
use chrono::{DateTime, Utc};
use std::sync::Arc;

use crate::{
    geom::Rect,
    identity::{Observations, identify},
    image::frame_to_bgr,
};

/// Observations at each end of a track that decide where it was.
const ENDS: usize = 3;

/// Whether a body is in the doorway. The camera looks down, so someone in the
/// room but in front of the door covers it too; their feet give them away.
pub fn in_door(body: &Rect, door: &Rect, frame_h: f32) -> bool {
    let feet_limit = door.bottom() + 0.025 * frame_h;
    let mostly_inside = body.intersection(door) >= 0.6 * body.area();
    mostly_inside && body.cx() >= door.x && body.cx() <= door.right() && body.bottom() <= feet_limit
}

pub fn direction(started_in_door: bool, ended_in_door: bool) -> Direction {
    match (started_in_door, ended_in_door) {
        (true, false) => Direction::In,
        (false, true) => Direction::Out,
        _ => Direction::Unknown,
    }
}

/// Where a track began and ended relative to the door. Constant size.
#[derive(Debug, Default, Clone)]
pub struct DoorHistory {
    first: Vec<bool>,
    last: Vec<bool>,
    seen: u32,
}

impl DoorHistory {
    pub fn push(&mut self, inside: bool) {
        self.seen += 1;
        if self.first.len() < ENDS {
            self.first.push(inside);
        }
        if self.last.len() == ENDS {
            self.last.remove(0);
        }
        self.last.push(inside);
    }

    fn continue_with(&mut self, newer: &DoorHistory) {
        newer.last.iter().for_each(|&v| self.push(v));
        self.seen += newer.seen;
    }

    pub fn direction(&self) -> Direction {
        let (Some(&first), Some(&last)) = (self.first.first(), self.last.last()) else {
            return Direction::Unknown;
        };
        let most = |v: &[bool]| v.iter().filter(|b| **b).count() * 2 > v.len();
        // A short track has no room for a vote at both ends.
        if self.seen < 2 * ENDS as u32 {
            direction(first, last)
        } else {
            direction(most(&self.first), most(&self.last))
        }
    }
}

pub struct Person {
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub door: DoorHistory,
    pub faces: Observations,
    pub face_now: Option<Rect>,
    pub embedded_at: f64,
    pub identity: Option<(i64, f32)>,
    start: Rect,
    seen: u32,
    seen_moving: u32,
    seen_displaced: u32,
    best_score: f32,
    snapshot: Arc<Frame>,
    snapshot_rank: f32,
}

impl Person {
    pub fn new(frame: &Arc<Frame>, rect: Rect) -> Self {
        Self {
            started_at: frame.captured_at,
            ended_at: frame.captured_at,
            door: DoorHistory::default(),
            faces: Observations::default(),
            face_now: None,
            embedded_at: f64::NEG_INFINITY,
            identity: None,
            start: rect,
            seen: 0,
            seen_moving: 0,
            seen_displaced: 0,
            best_score: 0.0,
            snapshot: frame.clone(),
            snapshot_rank: 0.0,
        }
    }

    pub fn observe(
        &mut self,
        frame: &Arc<Frame>,
        rect: Rect,
        score: f32,
        door: Option<bool>,
        moving: bool,
    ) {
        self.ended_at = frame.captured_at;
        self.seen = self.seen.saturating_add(1);
        self.seen_moving = self.seen_moving.saturating_add(moving.into());
        self.best_score = self.best_score.max(score);
        self.face_now = None;
        if let Some(inside) = door {
            self.door.push(inside);
        }
        let (a, b) = (&self.start, &rect);
        let grew = b.area() / a.area().max(1.0);
        if (a.cx() - b.cx()).abs() > 0.25 * a.w
            || (a.cy() - b.cy()).abs() > 0.15 * a.h
            || !(0.67..1.5).contains(&grew)
        {
            self.seen_displaced = self.seen_displaced.saturating_add(1);
        }
        self.offer_snapshot(frame, score * rect.h / frame.height as f32);
    }

    /// Any usable face outranks a view without one.
    pub fn offer_face_snapshot(&mut self, frame: &Arc<Frame>, quality: f32) {
        self.offer_snapshot(frame, 10.0 + quality);
    }

    fn offer_snapshot(&mut self, frame: &Arc<Frame>, rank: f32) {
        if rank > self.snapshot_rank + 0.02 {
            self.snapshot = frame.clone();
            self.snapshot_rank = rank;
        }
    }

    pub fn displaced(&self) -> bool {
        self.seen_displaced >= 2
    }

    fn moving_share(&self) -> f32 {
        self.seen_moving as f32 / self.seen.max(1) as f32
    }

    /// Never left its place and nothing moved there: an object.
    pub fn is_static(&self) -> bool {
        !self.displaced() && self.moving_share() < 0.2
    }

    /// Whether this was a person rather than a detector's mistake. A missing
    /// face alone never rules somebody out.
    pub fn is_real(&self, min_seen: u32) -> bool {
        let moving = self.moving_share();
        self.seen >= min_seen
            && self.best_score >= 0.55
            && (self.displaced()
                || (moving >= 0.3 && !self.faces.is_empty())
                || (moving >= 0.6 && self.best_score >= 0.8))
    }

    pub fn identify(&mut self, gallery: &[GalleryEntry], threshold: f32) {
        self.identity = self
            .faces
            .consensus()
            .and_then(|c| identify(&c, gallery, threshold));
    }

    /// This lost person was found again as `newer`.
    pub fn absorb(&mut self, newer: Person) {
        self.ended_at = newer.ended_at;
        self.door.continue_with(&newer.door);
        self.faces.absorb(newer.faces);
        self.face_now = newer.face_now;
        self.embedded_at = newer.embedded_at;
        self.seen += newer.seen;
        self.seen_moving += newer.seen_moving;
        self.seen_displaced += newer.seen_displaced;
        self.best_score = self.best_score.max(newer.best_score);
        if newer.snapshot_rank > self.snapshot_rank {
            self.snapshot = newer.snapshot;
            self.snapshot_rank = newer.snapshot_rank;
        }
    }

    pub fn into_passage(self, track_id: u64) -> Passage {
        let jpeg = |img: crate::image::Bgr, quality| {
            img.encode_jpeg(quality).unwrap_or_else(|e| {
                tracing::error!("encoding picture of track {track_id}: {e:#}");
                vec![]
            })
        };
        let face = self.faces.consensus().map(|c| FaceSample {
            embedding: c.embedding,
            quality: c.best.quality,
            crop_jpeg: jpeg(c.best.crop.clone(), 90),
        });
        Passage {
            track_id,
            started_at: self.started_at,
            ended_at: self.ended_at,
            direction: self.door.direction(),
            person_id: self.identity.map(|i| i.0),
            similarity: self.identity.map(|i| i.1),
            face,
            snapshot_jpeg: jpeg(frame_to_bgr(&self.snapshot), 85),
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
        let mut h = DoorHistory::default();
        places
            .iter()
            .for_each(|r| h.push(in_door(r, &DOOR, 1080.0)));
        h.direction()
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
        let seen = |n: u32, step: f32, score: f32, moving: bool| {
            let mut p = Person::new(&f, Rect::new(0.0, 0.0, 10.0, 30.0));
            (0..n).for_each(|i| {
                p.observe(
                    &f,
                    Rect::new(i as f32 * step, 0.0, 10.0, 30.0),
                    score,
                    None,
                    moving,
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
    fn passage_of_a_faceless_person_has_a_snapshot() {
        let f = frame();
        let mut p = Person::new(&f, Rect::new(0.0, 0.0, 10.0, 30.0));
        p.observe(&f, Rect::new(0.0, 0.0, 10.0, 30.0), 0.9, Some(true), true);
        let p = p.into_passage(5);
        assert!(p.face.is_none() && p.person_id.is_none());
        assert_eq!(p.snapshot_jpeg[..2], [0xff, 0xd8]);
    }
}

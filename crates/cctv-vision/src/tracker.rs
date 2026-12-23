//! Follows bodies from frame to frame.
//!
//! Boxes are matched by overlap with a constant-velocity prediction. Clothing
//! colour keeps two people apart who cross, and finds a person again after a
//! short occlusion.
use cctv_core::Frame;

use crate::geom::{Rect, assign};

/// Score needed to start a track or to revive a lost one.
const STRONG: f32 = 0.5;
/// A track unseen for longer is only found again by its looks.
const FRESH: f64 = 0.35;
/// Colour likeness (0..1) below which a lost track is not revived.
const REVIVE_LIKENESS: f32 = 0.9;
/// Somebody missed for so long who shows up in the same place has stayed there.
const STAYED: f64 = 1.0;
/// Colour likeness below which an overlapping box is somebody else.
const SAME_LIKENESS: f32 = 0.45;
pub const MAX_TRACKS: usize = 16;

const CHROMA_BINS: usize = 12;
const LUMA_BINS: usize = 8;

/// Colour distribution of the torso.
#[derive(Debug, Clone, PartialEq)]
pub struct Appearance(pub [f32; CHROMA_BINS * CHROMA_BINS + LUMA_BINS]);

impl Appearance {
    pub fn of(frame: &Frame, body: &Rect) -> Self {
        let (fw, fh) = (frame.width as usize, frame.height as usize);
        let torso = Rect::new(
            body.x + body.w * 0.2,
            body.y + body.h * 0.2,
            body.w * 0.6,
            body.h * 0.4,
        )
        .clip(fw as f32, fh as f32);
        let mut hist = [0f32; CHROMA_BINS * CHROMA_BINS + LUMA_BINS];
        const N: usize = 32;
        // Indoor chroma sits in a narrow band around neutral.
        let chroma = |v: u8| ((i32::from(v) - 80).clamp(0, 95) as usize) / 8;
        for j in 0..N {
            for i in 0..N {
                let x = ((torso.x + (i as f32 + 0.5) / N as f32 * torso.w) as usize).min(fw - 1);
                let y = ((torso.y + (j as f32 + 0.5) / N as f32 * torso.h) as usize).min(fh - 1);
                let c = fw * fh + y / 2 * fw + (x & !1);
                hist[chroma(frame.nv12[c]) * CHROMA_BINS + chroma(frame.nv12[c + 1])] += 1.0;
                hist[CHROMA_BINS * CHROMA_BINS + usize::from(frame.nv12[y * fw + x]) / 32] += 1.0;
            }
        }
        hist.iter_mut().for_each(|v| *v /= (N * N) as f32);
        Self(hist)
    }

    /// Bhattacharyya coefficient, colour and brightness weighed equally.
    pub fn likeness(&self, o: &Self) -> f32 {
        self.0
            .iter()
            .zip(&o.0)
            .map(|(a, b)| (a * b).sqrt())
            .sum::<f32>()
            / 2.0
    }

    pub fn blend(&mut self, o: &Self, rate: f32) {
        self.0
            .iter_mut()
            .zip(&o.0)
            .for_each(|(a, b)| *a += (b - *a) * rate);
    }
}

#[derive(Debug, Clone)]
pub struct Detection {
    pub rect: Rect,
    pub score: f32,
    pub look: Appearance,
}

#[derive(Debug, Clone)]
pub struct Track {
    pub id: u64,
    /// Where it was last seen.
    pub rect: Rect,
    pub first_seen: f64,
    pub last_seen: f64,
    pub hits: u32,
    /// Updates since it was last seen.
    pub misses: u32,
    velocity: [f32; 2],
    look: Appearance,
}

/// Weight of a new value for exponential smoothing over `time` seconds.
fn blend(dt: f32, time: f32) -> f32 {
    1.0 - (-dt / time).exp()
}

/// How much a box must overlap where the track is expected. Boxes shortly after
/// each other overlap well, so one that does not is the next person in line.
fn least_overlap(since: f64) -> f32 {
    // Not stricter at a high frame rate: a box also changes its shape at once,
    // when a leg or an arm comes into view.
    (0.65 - since as f32 * 2.3).clamp(0.2, 0.35)
}

impl Track {
    fn predicted(&self, now: f64) -> Rect {
        // Trust the motion for half a second, then wait where it leads.
        let dt = (now - self.last_seen).clamp(0.0, 0.5) as f32;
        let r = self.rect;
        Rect::new(
            r.x + self.velocity[0] * dt,
            r.y + self.velocity[1] * dt,
            r.w,
            r.h,
        )
    }

    fn observe(&mut self, d: &Detection, now: f64, isolated: bool) {
        let dt = (now - self.last_seen) as f32;
        if dt > 0.01 {
            let v = [
                (d.rect.cx() - self.rect.cx()) / dt,
                (d.rect.cy() - self.rect.cy()) / dt,
            ];
            // The same smoothing at every frame rate.
            let rate = if self.hits < 3 { 0.7 } else { blend(dt, 0.2) };
            for (old, new) in self.velocity.iter_mut().zip(v) {
                *old += (new - *old) * rate;
            }
        }
        if isolated {
            self.look.blend(&d.look, blend(dt, 0.6));
        }
        self.rect = d.rect;
        self.last_seen = now;
        self.hits += 1;
        self.misses = 0;
    }
}

#[derive(Default)]
pub struct Tracker {
    pub tracks: Vec<Track>,
    next_id: u64,
}

impl Tracker {
    /// `first_id` should differ between runs so ids stay unique in the log.
    pub fn new(first_id: u64) -> Self {
        Self {
            tracks: vec![],
            next_id: first_id,
        }
    }

    /// Takes one frame's detections; `now` is in seconds. Returns the track
    /// each detection belongs to, `None` for the ones not followed.
    pub fn update(&mut self, dets: &[Detection], now: f64) -> Vec<Option<u64>> {
        let mut owner: Vec<Option<usize>> = vec![None; dets.len()];
        let mut matched = vec![false; self.tracks.len()];
        let predicted: Vec<Rect> = self.tracks.iter().map(|t| t.predicted(now)).collect();

        let mut round =
            |tracks: &[Track], allow: &dyn Fn(&Track, &Rect, &Detection) -> Option<f32>| {
                let rows: Vec<usize> = (0..tracks.len()).filter(|&i| !matched[i]).collect();
                let cols: Vec<usize> = (0..dets.len()).filter(|&i| owner[i].is_none()).collect();
                let pairs = assign(rows.len(), cols.len(), |r, c| {
                    allow(&tracks[rows[r]], &predicted[rows[r]], &dets[cols[c]])
                });
                for (r, c) in pairs {
                    owner[cols[c]] = Some(rows[r]);
                    matched[rows[r]] = true;
                }
            };
        // Clear boxes by overlap, then weak ones, then people who were lost.
        round(&self.tracks, &|t, at, d| {
            let (iou, like) = (at.iou(&d.rect), t.look.likeness(&d.look));
            (d.score >= STRONG
                && now - t.last_seen <= FRESH
                && iou >= least_overlap(now - t.last_seen)
                && (like >= SAME_LIKENESS || (t.misses == 0 && iou >= 0.7)))
                .then_some(1.0 - iou + 0.5 * (1.0 - like))
        });
        round(&self.tracks, &|t, at, d| {
            let iou = at.iou(&d.rect);
            (d.score < STRONG && now - t.last_seen <= FRESH && iou >= 0.4).then_some(1.0 - iou)
        });
        round(&self.tracks, &|t, at, d| {
            let like = t.look.likeness(&d.look);
            let size = at.h.max(d.rect.h).max(1.0);
            let apart = (at.cx() - d.rect.cx()).hypot(at.cy() - d.rect.cy()) / size;
            let reach = 0.2 + 0.3 * (now - t.last_seen) as f32;
            let ratio = d.rect.area() / at.area().max(1.0);
            // Missed for a moment by the detector, or gone behind something.
            let stayed = now - t.last_seen <= STAYED
                && t.rect.iou(&d.rect).max(at.iou(&d.rect)) >= 0.4
                && like >= 0.6;
            let moved = like >= REVIVE_LIKENESS && apart <= reach.min(1.2);
            (d.score >= STRONG && (stayed || moved) && (0.3..3.3).contains(&ratio))
                .then_some(apart + 1.0 - like)
        });

        for (i, t) in self.tracks.iter_mut().enumerate() {
            if !matched[i] {
                t.misses += 1;
            }
        }
        dets.iter()
            .enumerate()
            .map(|(i, d)| {
                if let Some(k) = owner[i] {
                    let isolated = dets
                        .iter()
                        .enumerate()
                        .all(|(j, o)| j == i || o.rect.iou(&d.rect) < 0.1);
                    self.tracks[k].observe(d, now, isolated);
                    return Some(self.tracks[k].id);
                }
                (d.score >= STRONG && self.tracks.len() < MAX_TRACKS).then(|| {
                    let id = self.next_id;
                    self.next_id += 1;
                    self.tracks.push(Track {
                        id,
                        rect: d.rect,
                        first_seen: now,
                        last_seen: now,
                        hits: 1,
                        misses: 0,
                        velocity: [0.0; 2],
                        look: d.look.clone(),
                    });
                    id
                })
            })
            .collect()
    }

    pub fn get(&self, id: u64) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    pub fn remove(&mut self, id: u64) {
        self.tracks.retain(|t| t.id != id);
    }

    /// Removes and returns tracks unseen for longer than `timeout` seconds.
    pub fn expire(&mut self, now: f64, timeout: f64) -> Vec<u64> {
        let gone = |t: &Track| now - t.last_seen > timeout;
        let ids = self
            .tracks
            .iter()
            .filter(|t| gone(t))
            .map(|t| t.id)
            .collect();
        self.tracks.retain(|t| !gone(t));
        ids
    }

    /// The track was taken over by somebody else at `cut`: they get an id of
    /// their own, and the first person counts as lost since then.
    pub fn split(&mut self, id: u64, cut: f64, last: Rect) -> Option<u64> {
        let new = self.next_id;
        let t = self.tracks.iter_mut().find(|t| t.id == id)?;
        self.next_id += 1;
        let mut older = t.clone();
        (t.id, t.first_seen) = (new, cut);
        (older.last_seen, older.rect, older.misses) = (cut, last, 1);
        self.tracks.push(older);
        Some(new)
    }

    /// `newer` turned out to be the lost person `older`, who goes on with the
    /// newer position.
    pub fn merge(&mut self, older: u64, newer: u64) {
        let Some(n) = self.get(newer).cloned() else {
            return;
        };
        self.remove(newer);
        if let Some(o) = self.tracks.iter_mut().find(|t| t.id == older) {
            *o = Track {
                id: older,
                first_seen: o.first_seen,
                hits: o.hits + n.hits,
                ..n
            };
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A look concentrated in one colour.
    pub(crate) fn look(colour: usize) -> Appearance {
        let mut h = [0.0; CHROMA_BINS * CHROMA_BINS + LUMA_BINS];
        h[colour] = 1.0;
        h[CHROMA_BINS * CHROMA_BINS + colour % LUMA_BINS] = 1.0;
        Appearance(h)
    }
    fn det(x: f32, colour: usize, score: f32) -> Detection {
        Detection {
            rect: Rect::new(x, 100.0, 100.0, 300.0),
            score,
            look: look(colour),
        }
    }

    #[test]
    fn walking_person_keeps_one_id() {
        let mut t = Tracker::new(1);
        for i in 0..30 {
            // 60 px a frame: consecutive boxes overlap little without motion.
            assert_eq!(
                t.update(&[det(i as f32 * 60.0, 1, 0.8)], i as f64 * 0.1),
                [Some(1)]
            );
        }
        assert_eq!(t.tracks[0].hits, 30);
    }

    #[test]
    fn weak_boxes_continue_but_do_not_start() {
        let mut t = Tracker::new(1);
        assert_eq!(t.update(&[det(0.0, 1, 0.3)], 0.0), [None]);
        assert_eq!(t.update(&[det(0.0, 1, 0.8)], 0.1), [Some(1)]);
        assert_eq!(t.update(&[det(5.0, 1, 0.3)], 0.2), [Some(1)]);
    }

    #[test]
    fn crossing_people_keep_their_ids() {
        let mut t = Tracker::new(1);
        for i in 0..=20 {
            let (a, b) = (i as f32 * 30.0, 600.0 - i as f32 * 30.0);
            // While they overlap only the nearer one is detected.
            let hidden = (a - b).abs() < 70.0;
            let mut dets = vec![det(a, 1, 0.8)];
            if !hidden {
                dets.push(det(b, 5, 0.8));
            }
            let ids = t.update(&dets, i as f64 * 0.1);
            assert_eq!(ids[0], Some(1), "frame {i}");
            if !hidden {
                assert_eq!(ids[1], Some(2), "frame {i}");
            }
        }
        assert_eq!(t.tracks.len(), 2);
    }

    #[test]
    fn short_occlusion_is_bridged() {
        let mut t = Tracker::new(1);
        for i in 0..5 {
            t.update(&[det(i as f32 * 20.0, 1, 0.8)], i as f64 * 0.1);
        }
        for i in 5..15 {
            t.update(&[], i as f64 * 0.1);
        }
        assert_eq!(t.update(&[det(300.0, 1, 0.8)], 1.5), [Some(1)]);
    }

    #[test]
    fn next_person_through_the_door_is_not_the_last_one() {
        let mut t = Tracker::new(1);
        for i in 0..5 {
            t.update(&[det(200.0, 1, 0.8)], i as f64 * 0.1);
        }
        t.update(&[], 0.5);
        assert_eq!(t.update(&[det(200.0, 6, 0.8)], 1.2), [Some(2)]);
    }

    #[test]
    fn tracks_expire_and_are_bounded() {
        let mut t = Tracker::new(1);
        let crowd: Vec<_> = (0..40).map(|i| det(i as f32 * 200.0, 1, 0.8)).collect();
        t.update(&crowd, 0.0);
        assert_eq!(t.tracks.len(), MAX_TRACKS);
        assert!(t.expire(1.0, 2.0).is_empty());
        assert_eq!(t.expire(2.1, 2.0).len(), MAX_TRACKS);
        assert!(t.tracks.is_empty());
    }

    #[test]
    fn merge_keeps_the_older_id_and_newer_place() {
        let mut t = Tracker::new(1);
        t.update(&[det(0.0, 1, 0.8)], 0.0);
        t.update(&[], 0.1);
        t.update(&[det(900.0, 5, 0.8)], 1.0);
        t.merge(1, 2);
        assert_eq!(t.tracks.len(), 1);
        let m = &t.tracks[0];
        assert_eq!(
            (m.id, m.first_seen, m.last_seen, m.hits, m.rect.x),
            (1, 0.0, 1.0, 2, 900.0)
        );
    }
}

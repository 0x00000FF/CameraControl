//! One analysis step: detect, track, look at faces, report.
use cctv_core::{
    Config, Frame, Gallery, GalleryEntry, MotionState, NormRect, TrackBox, TrackUpdate, VisionEvent,
};
use chrono::{DateTime, Utc};
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{
    engine::{Eyes, QUALITY_FLOOR},
    face::Face,
    geom::{Rect, assign},
    identity::{MAX_OBSERVATIONS, Observation, Observations, dot},
    passage::{Person, Step, beyond_door, in_door},
    tracker::{Detection, Tracker},
};

/// Smallest body taken for a person, as a part of frame height.
const MIN_BODY: f32 = 0.12;
/// Part of a body inside an ignored area that makes it ignored.
const IGNORED_PART: f32 = 0.8;
/// Bodies searched for a face in one step, longest-waiting first.
const FACES_PER_STEP: usize = 2;
const EMBEDS_PER_STEP: usize = 1;
/// An object mistaken for a person is ignored after this many seconds.
const STATIC_AFTER: f64 = 10.0;
const ZONE_LIFETIME: f64 = 600.0;
const MAX_ZONES: usize = 16;
/// Detector score with which somebody is shown on first sight.
const SURE: f32 = 0.7;
/// Added to the match threshold to join a new track to a lost one by face.
const REJOIN_EXTRA: f32 = 0.1;
/// Somebody around whom nothing has moved for so long is taken for an object:
/// recording does not go on for them.
const STILL_LIMIT: f64 = 600.0;
/// Change of the mean brightness (0..255) that cannot come from people alone:
/// on MEVA they change it by up to 27 within a second, light by over 100.
const LIGHT_STEP: f32 = 30.0;
/// Failures in a row after which live tracks are closed.
const GIVE_UP_AFTER: u32 = 3;

/// Retry timing for one model.
struct Backoff {
    name: &'static str,
    failures: u32,
    retry_at: Option<Instant>,
}

impl Backoff {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            failures: 0,
            retry_at: None,
        }
    }
    fn ready(&self) -> bool {
        self.retry_at.is_none_or(|t| Instant::now() >= t)
    }
    /// Unwraps a result, logging a failure and postponing the next try.
    fn check<T>(&mut self, result: anyhow::Result<T>) -> Option<T> {
        match result {
            Ok(v) => {
                if self.failures > 0 {
                    tracing::info!("{} works again", self.name);
                }
                (self.failures, self.retry_at) = (0, None);
                Some(v)
            }
            Err(e) => {
                let wait = Duration::from_millis(500 << self.failures.min(7));
                self.failures += 1;
                self.retry_at = Some(Instant::now() + wait);
                tracing::error!("{} failed, next try in {wait:?}: {e:#}", self.name);
                None
            }
        }
    }
}

/// Seconds since start following capture time, but immune to the wall clock
/// being set and to gaps in the video.
#[derive(Default)]
struct Clock {
    last: Option<DateTime<Utc>>,
    now: f64,
}

impl Clock {
    fn advance(&mut self, at: DateTime<Utc>) -> f64 {
        if let Some(last) = self.last {
            self.now += ((at - last).num_milliseconds() as f64 / 1e3).clamp(0.001, 1.0);
        }
        self.last = Some(at);
        self.now
    }
}

/// How bright the picture was lately.
#[derive(Default)]
struct Light {
    lately: VecDeque<(f64, f32)>,
}

impl Light {
    /// Whether the whole picture became much brighter or darker within the
    /// last second, as when the lights are switched on.
    fn changed(&mut self, frame: &Frame, now: f64) -> bool {
        let (w, h) = (frame.width as usize, frame.height as usize);
        let (mut sum, mut n) = (0.0, 0.0);
        for y in (0..h).step_by((h / 36).max(1)) {
            for x in (0..w).step_by((w / 64).max(1)) {
                sum += frame.nv12.get(y * w + x).copied().map_or(0.0, f32::from);
                n += 1.0;
            }
        }
        self.lately.retain(|(at, _)| now - at <= 1.0);
        self.lately.push_back((now, sum / f32::max(n, 1.0)));
        let of = |pick: fn(f32, f32) -> f32, from| self.lately.iter().map(|l| l.1).fold(from, pick);
        of(f32::max, 0.0) - of(f32::min, 255.0) >= LIGHT_STEP
    }
}

/// Place of an object that keeps being detected as a person.
struct Zone {
    rect: Rect,
    until: f64,
}

/// What evaluation tools see of a finished track besides its passage.
pub struct Finished {
    pub track_id: u64,
    /// False when the track was taken for a detector's mistake.
    pub real: bool,
    pub faces: Observations,
    /// Other tracks this one took in.
    pub parts: Vec<u64>,
}

/// Lets an evaluation tool look inside and reuse person boxes between runs.
#[derive(Default)]
pub struct Probe {
    pub finished: Vec<Finished>,
    /// Milliseconds spent on people, faces and the rest in the last step.
    pub spent: [f32; 3],
}

/// What `see` leaves for `study`.
struct Seen {
    frame: Arc<Frame>,
    now: f64,
    bodies: Vec<(u64, Rect)>,
}

/// Whether a body is where nobody is to be followed. Somebody who only walks
/// past the area is mostly outside it.
fn ignored(body: &Rect, areas: &[Rect]) -> bool {
    areas
        .iter()
        .any(|a| body.intersection(a) >= IGNORED_PART * body.area())
}

pub struct Pipeline {
    pub probe: Option<Box<Probe>>,
    engine: Arc<dyn Eyes>,
    gallery: Gallery,
    known: Arc<Vec<GalleryEntry>>,
    door: Option<NormRect>,
    ignore: Vec<NormRect>,
    threshold: f32,
    timeout: f64,
    min_seen: u32,
    tracker: Tracker,
    people: HashMap<u64, Person>,
    searched: HashMap<u64, f64>,
    zones: Vec<Zone>,
    clock: Clock,
    light: Light,
    frame_size: (u32, u32),
    /// Capture reports where motion is, so an empty list means nowhere.
    regions_known: bool,
    pending: Option<Seen>,
    announced: bool,
    looked_at: f64,
    detecting: Backoff,
    finding: Backoff,
    embedding: Backoff,
}

impl Pipeline {
    pub fn new(engine: Arc<dyn Eyes>, cfg: &Config, gallery: Gallery) -> Self {
        let fps = cfg.vision.fps.max(1);
        Self {
            probe: None,
            engine,
            known: gallery.load_full(),
            gallery,
            door: cfg.camera.door,
            ignore: cfg.vision.ignore.clone(),
            threshold: cfg.vision.match_threshold,
            timeout: (cfg.vision.track_timeout_ms as f64 / 1e3).max(3.0 / f64::from(fps)),
            min_seen: if fps >= 5 { 3 } else { 2 },
            // Milliseconds keep ids unique over restarts and exact in JSON.
            tracker: Tracker::new(Utc::now().timestamp_millis().max(1) as u64),
            people: HashMap::new(),
            searched: HashMap::new(),
            zones: vec![],
            clock: Clock::default(),
            light: Light::default(),
            frame_size: (0, 0),
            regions_known: false,
            pending: None,
            announced: false,
            looked_at: 0.0,
            detecting: Backoff::new("person detection"),
            finding: Backoff::new("face detection"),
            embedding: Backoff::new("face embedding"),
        }
    }

    pub fn has_tracks(&self) -> bool {
        !self.tracker.tracks.is_empty()
    }

    /// Both halves of a step.
    pub fn step(&mut self, frame: &Arc<Frame>, motion: &MotionState) -> Vec<VisionEvent> {
        let mut events = self.see(frame, motion);
        events.extend(self.study());
        events
    }

    /// Finds and tracks people. The boxes can go out before anything else is
    /// done, with the names known so far.
    pub fn see(&mut self, frame: &Arc<Frame>, motion: &MotionState) -> Vec<VisionEvent> {
        self.pending = None;
        let mut events = vec![];
        if self.frame_size != (frame.width, frame.height) {
            events.extend(self.flush());
            self.zones.clear();
            self.frame_size = (frame.width, frame.height);
        }
        let now = self.clock.advance(frame.captured_at);
        if !self.detecting.ready() {
            return events;
        }
        let began = Instant::now();
        let Some(found) = self.detecting.check(self.engine.persons(frame)) else {
            if self.detecting.failures >= GIVE_UP_AFTER {
                events.extend(self.flush());
            }
            return events;
        };

        let detected = began.elapsed();

        let (fw, fh) = (frame.width as f32, frame.height as f32);
        self.regions_known |= !motion.regions.is_empty();
        let moving = |r: &Rect| {
            if !self.regions_known {
                return motion.active;
            }
            let covered: f32 = motion
                .regions
                .iter()
                .map(|m| Rect::from_norm(*m, fw, fh).intersection(r))
                .sum();
            covered > 0.05 * r.area()
        };
        let ignore: Vec<Rect> = (self.ignore.iter())
            .map(|r| Rect::from_norm(*r, fw, fh))
            .collect();
        self.zones.retain(|z| z.until > now);
        let mut dets = vec![];
        for (rect, score) in found
            .into_iter()
            .filter(|(r, _)| r.h >= MIN_BODY * fh && r.w > 1.0)
            .filter(|(r, _)| !ignored(r, &ignore))
        {
            let zone = self.zones.iter_mut().find(|z| z.rect.iou(&rect) > 0.6);
            if let Some(z) = zone
                && !moving(&rect)
            {
                z.until = now + ZONE_LIFETIME;
                continue;
            }
            dets.push(Detection {
                rect,
                score,
                look: self.engine.look(frame, &rect),
            });
        }

        let light_changed = self.light.changed(frame, now);
        let door = self.door.map(|d| Rect::from_norm(d, fw, fh));
        let ids = self.tracker.update(&dets, now);
        let last_look = std::mem::replace(&mut self.looked_at, now);
        let mut seen = vec![];
        for (d, id) in dets.iter().zip(&ids) {
            let Some(id) = *id else { continue };
            let person = self
                .people
                .entry(id)
                .or_insert_with(|| Person::new(frame, now));
            let step = Step {
                now,
                last_look,
                at: frame.captured_at,
                rect: d.rect,
                score: d.score,
                inside: door.map(|door| in_door(&d.rect, &door, fh)),
                beyond: door.is_some_and(|door| beyond_door(&d.rect, &door, fh)),
                moving: moving(&d.rect),
                light_changed,
            };
            person.observe(frame, step);
            person.observe_look(&d.look);
            seen.push((id, d.rect));
        }

        events.extend(self.report(frame));
        if self.following(now) {
            events.push(VisionEvent::Following(frame.seq));
        }
        if let Some(p) = &mut self.probe {
            let ms = |d: Duration| d.as_secs_f32() * 1e3;
            p.spent = [ms(detected), 0.0, ms(began.elapsed() - detected)];
        }
        self.pending = Some(Seen {
            frame: frame.clone(),
            now,
            bodies: seen,
        });
        events
    }

    /// Looks at the faces of the people just seen. Names that change are
    /// reported at once.
    pub fn study(&mut self) -> Vec<VisionEvent> {
        let mut events = vec![];
        let Some(Seen { frame, now, bodies }) = self.pending.take() else {
            return events;
        };
        let began = Instant::now();
        let names = self.names();
        self.look_at_faces(&frame, &bodies, now);
        let looked = began.elapsed();
        self.refresh_gallery();
        self.drop_objects(now);
        let gone = self.tracker.expire(now, self.timeout);
        events.extend(gone.into_iter().filter_map(|id| self.finish(id)));
        if self.names() != names {
            events.extend(self.report(&frame));
        }
        if let Some(p) = &mut self.probe {
            let ms = |d: Duration| d.as_secs_f32() * 1e3;
            p.spent[1] = ms(looked);
            p.spent[2] += ms(began.elapsed() - looked);
        }
        events
    }

    /// Whether somebody who would be logged was seen in this very frame. Only
    /// a fresh detection counts, so a lost track keeps nothing going.
    fn following(&self, now: f64) -> bool {
        (self.tracker.tracks.iter())
            .filter(|t| t.misses == 0)
            .filter_map(|t| self.people.get(&t.id))
            .any(|p| p.is_real(self.min_seen) && now - p.moved_at() <= STILL_LIMIT)
    }

    /// Who is in view, as far as known.
    fn names(&self) -> Vec<(u64, Option<i64>)> {
        let mut v: Vec<_> = (self.people.iter())
            .map(|(id, p)| (*id, p.live.shown().map(|i| i.0)))
            .collect();
        v.sort_unstable();
        v
    }

    fn look_at_faces(&mut self, frame: &Arc<Frame>, seen: &[(u64, Rect)], now: f64) {
        if seen.is_empty() || !self.finding.ready() {
            return;
        }
        let mut turn = seen.to_vec();
        turn.sort_by(|a, b| {
            let waited = |id| self.searched.get(id).copied().unwrap_or(f64::NEG_INFINITY);
            waited(&a.0).total_cmp(&waited(&b.0))
        });
        turn.truncate(FACES_PER_STEP);
        turn.iter().for_each(|(id, _)| {
            self.searched.insert(*id, now);
        });
        let bodies: Vec<Rect> = turn.iter().map(|t| t.1).collect();
        let Some(faces) = self.finding.check(self.engine.faces_of(frame, &bodies)) else {
            return;
        };

        // Every body in view competes for a face, searched or not.
        let mut wanted = vec![];
        for (b, f) in assign(seen.len(), faces.len(), |b, f| {
            face_cost(&seen[b].1, &faces[f])
        }) {
            let id = seen[b].0;
            let Some(person) = self.people.get_mut(&id) else {
                continue;
            };
            person.face_now = Some((seen[b].1, faces[f].rect, now));
            let Some(c) = self.engine.candidate(frame, &faces[f]) else {
                continue;
            };
            if c.quality < QUALITY_FLOOR {
                continue;
            }
            // Every time until there is a name, then only now and then or for
            // a better view.
            // Often enough to notice somebody else taking over the track.
            let wait = match person.faces.len() {
                0..MAX_OBSERVATIONS if person.live.shown().is_none() => 0.0,
                _ if person.odd_now || person.live.doubted() => 0.05,
                0..3 => 0.1,
                _ => 0.15,
            };
            if now - person.embedded_at >= wait || c.quality > person.faces.best_quality() + 0.1 {
                wanted.push((id, faces[f].rect, c));
            }
        }
        wanted.sort_by_key(|(id, ..)| self.people[id].faces.len());
        for (id, rect, c) in wanted.into_iter().take(EMBEDS_PER_STEP) {
            if !self.embedding.ready() {
                break;
            }
            let Some(embedding) = self.embedding.check(self.engine.embed(&c)) else {
                break;
            };
            let Some(person) = self.people.get_mut(&id) else {
                continue;
            };
            person.embedded_at = now;
            person.offer_face_snapshot(frame, now, c.quality);
            let face = Observation {
                embedding,
                quality: c.quality,
                at: now,
                crop: self.engine.face_crop(frame, rect),
                aligned: c.aligned,
            };
            if let Some(cut) = person.add_face(face, now) {
                self.split(id, cut, now, frame);
                continue;
            }
            person.identify(&self.known, self.threshold);
            self.rejoin(id);
        }
    }

    /// Gives the second of two people in one track a track of their own.
    fn split(&mut self, id: u64, since: f64, now: f64, frame: &Arc<Frame>) {
        let Some(person) = self.people.get_mut(&id) else {
            return;
        };
        let Some((mut newer, cut)) = person.split(since, now, frame) else {
            return;
        };
        let last = person.last_rect().unwrap_or(Rect::new(0.0, 0.0, 1.0, 1.0));
        person.identify(&self.known, self.threshold);
        newer.identify(&self.known, self.threshold);
        if let Some(new) = self.tracker.split(id, cut, last) {
            tracing::debug!("track {id} was taken over by {new}");
            self.people.insert(new, newer);
            self.searched.insert(new, now);
        }
    }

    /// Joins a track to one lost shortly before if the faces are the same.
    fn rejoin(&mut self, id: u64) {
        let (Some(track), Some(consensus)) =
            (self.tracker.get(id), self.people[&id].faces.consensus())
        else {
            return;
        };
        let older = self.tracker.tracks.iter().find(|t| {
            t.id != id
                && t.misses > 0
                && t.last_seen <= track.first_seen
                && self
                    .people
                    .get(&t.id)
                    .and_then(|p| p.faces.consensus())
                    .is_some_and(|c| {
                        dot(&c.embedding, &consensus.embedding) >= self.threshold + REJOIN_EXTRA
                    })
        });
        let Some(older) = older.map(|t| t.id) else {
            return;
        };
        self.tracker.merge(older, id);
        self.searched.remove(&id);
        if let Some(newer) = self.people.remove(&id)
            && let Some(p) = self.people.get_mut(&older)
        {
            p.absorb(newer, id);
            p.identify(&self.known, self.threshold);
        }
    }

    /// Lets a gallery change reach the people in view.
    fn refresh_gallery(&mut self) {
        let current = self.gallery.load_full();
        if !Arc::ptr_eq(&current, &self.known) {
            self.known = current;
            self.people.values_mut().for_each(|p| {
                p.live.forget_removed(&self.known);
                p.identify(&self.known, self.threshold);
            });
        }
    }

    fn drop_objects(&mut self, now: f64) {
        let objects: Vec<(u64, Rect)> = (self.tracker.tracks.iter())
            .filter(|t| {
                now - t.first_seen > STATIC_AFTER
                    && self.people.get(&t.id).is_some_and(Person::is_static)
            })
            .map(|t| (t.id, t.rect))
            .collect();
        for (id, rect) in objects {
            tracing::debug!("ignoring a motionless object at {rect:?}");
            self.tracker.remove(id);
            self.people.remove(&id);
            self.searched.remove(&id);
            if self.zones.len() == MAX_ZONES {
                self.zones.remove(0);
            }
            self.zones.push(Zone {
                rect,
                until: now + ZONE_LIFETIME,
            });
        }
    }

    /// The track that goes on with an ended one, if somebody was only lost for
    /// a moment, so that one passage is logged. By now both are complete enough
    /// to compare, and following people is not affected.
    fn continuation(&self, ended: &Person) -> Option<u64> {
        (self.people.iter())
            .filter_map(|(id, p)| Some((*id, ended.gap_to(p)?)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| id)
    }

    fn finish(&mut self, id: u64) -> Option<VisionEvent> {
        self.searched.remove(&id);
        let mut person = self.people.remove(&id)?;
        if let Some(next) = self.continuation(&person) {
            tracing::debug!("track {id} went on as {next}");
            let newer = self.people.remove(&next)?;
            // The later id is still in use, so this one becomes the part.
            person.absorb(newer, id);
            person.identify(&self.known, self.threshold);
            self.people.insert(next, person);
            return None;
        }
        let outside = person.passed_outside();
        let real = !outside && person.is_real(self.min_seen);
        if real {
            let host = self.people.iter_mut().find(|(_, p)| {
                person.is_fragment_of(p) && !p.passed_outside() && p.is_real(self.min_seen)
            });
            if let Some((host, p)) = host {
                tracing::debug!("track {id} was a part of {host}");
                p.parts.append(&mut person.parts);
                p.parts.push(id);
                return None;
            }
        }
        if let Some(p) = &mut self.probe {
            p.finished.push(Finished {
                track_id: id,
                real,
                faces: person.faces.clone(),
                parts: person.parts.clone(),
            });
        }
        if !real {
            let what = if outside {
                "passed by outside"
            } else {
                "was no person"
            };
            tracing::debug!("track {id} {what}, so it is not logged");
            return None;
        }
        person.identify(&self.known, self.threshold);
        Some(VisionEvent::Passage(Box::new(
            person.into_passage(id, |f| self.engine.picture(f)),
        )))
    }

    /// Closes every live track.
    pub fn flush(&mut self) -> Vec<VisionEvent> {
        self.refresh_gallery();
        let mut tracks = std::mem::take(&mut self.tracker.tracks);
        // As they would have ended, so that each can go on as a later one.
        tracks.sort_by(|a, b| a.last_seen.total_cmp(&b.last_seen));
        let ids: Vec<u64> = tracks.iter().map(|t| t.id).collect();
        ids.into_iter().filter_map(|id| self.finish(id)).collect()
    }

    /// Boxes for the live view; one empty update clears them at the end.
    fn report(&mut self, frame: &Frame) -> Option<VisionEvent> {
        let (w, h) = (frame.width as f32, frame.height as f32);
        let tracks: Vec<TrackBox> = (self.tracker.tracks.iter())
            .filter(|t| t.misses == 0)
            .filter_map(|t| {
                let p = self.people.get(&t.id)?;
                // Shown at once when the detector is sure, else the second time.
                if t.hits < 2 && p.last_score() < SURE {
                    return None;
                }
                Some(TrackBox {
                    track_id: t.id,
                    body: Some(t.rect.to_norm(w, h)),
                    face: p.face_in(&t.rect, self.clock.now).map(|f| f.to_norm(w, h)),
                    person_id: p.live.shown().map(|i| i.0),
                    similarity: p.live.shown().map(|i| i.1),
                })
            })
            .collect();
        let was = std::mem::replace(&mut self.announced, !tracks.is_empty());
        let update = TrackUpdate {
            seq: frame.seq,
            captured_at: frame.captured_at,
            tracks,
        };
        (was || self.announced).then_some(VisionEvent::Tracks(update))
    }
}

/// How badly a face fits a body, `None` when it cannot belong to it.
fn face_cost(body: &Rect, face: &Face) -> Option<f32> {
    let (x, y) = (face.rect.cx(), face.rect.cy());
    let reach = Rect::new(
        body.x - 0.1 * body.w,
        body.y - 0.08 * body.h,
        body.w * 1.2,
        body.h * 1.08,
    );
    let depth = (y - body.y) / body.h.max(1.0);
    // A body cut short by the frame may be little more than a head.
    let limit = if body.h > 1.5 * body.w { 0.45 } else { 0.8 };
    if !reach.contains(x, y) || depth > limit || face.rect.w > body.w * 1.1 {
        return None;
    }
    Some((x - body.cx()).abs() / body.w.max(1.0) + depth.abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeDelta;

    #[test]
    fn clock_ignores_jumps() {
        let t0 = Utc::now();
        let mut c = Clock::default();
        assert_eq!(c.advance(t0), 0.0);
        assert!((c.advance(t0 + TimeDelta::milliseconds(100)) - 0.1).abs() < 1e-9);
        let back = c.advance(t0 - TimeDelta::hours(1));
        assert!(back > 0.1 && back < 0.2);
        assert!(c.advance(t0 + TimeDelta::hours(5)) <= back + 1.0);
    }

    #[test]
    fn face_goes_to_the_body_under_it() {
        let face = |x: f32, y: f32| Face {
            rect: Rect::new(x - 20.0, y - 25.0, 40.0, 50.0),
            landmarks: [[0.0; 2]; 5],
            score: 0.9,
        };
        let (a, b) = (
            Rect::new(0.0, 100.0, 200.0, 600.0),
            Rect::new(120.0, 100.0, 200.0, 600.0),
        );
        let faces = [face(215.0, 150.0), face(100.0, 150.0)];
        let mut got = assign(2, 2, |i, j| face_cost(&[a, b][i], &faces[j]));
        got.sort();
        assert_eq!(got, [(0, 1), (1, 0)]);
        assert!(
            face_cost(&a, &face(100.0, 550.0)).is_none(),
            "a face at the knees is not theirs"
        );
    }

    #[test]
    fn backoff_grows_and_recovers() {
        let mut b = Backoff::new("test");
        assert!(b.ready());
        assert!(b.check::<()>(Err(anyhow::anyhow!("x"))).is_none());
        assert!(!b.ready());
        let first = b.retry_at.unwrap();
        b.check::<()>(Err(anyhow::anyhow!("x")));
        assert!(b.retry_at.unwrap() > first);
        assert!(b.check(Ok(1)).is_some() && b.ready() && b.failures == 0);
    }

    #[test]
    fn only_bodies_inside_an_ignored_area_are_dropped() {
        let glass = [Rect::new(1000.0, 0.0, 300.0, 1000.0)];
        assert!(ignored(&Rect::new(1050.0, 200.0, 200.0, 700.0), &glass));
        // Walking past, partly in front of it.
        assert!(!ignored(&Rect::new(900.0, 200.0, 250.0, 700.0), &glass));
        assert!(!ignored(&Rect::new(1050.0, 200.0, 200.0, 700.0), &[]));
    }

    /// Sees people wherever the test puts them.
    #[derive(Default)]
    struct Stub(std::sync::Mutex<Vec<Rect>>);
    impl Eyes for Stub {
        fn persons(&self, _: &Frame) -> anyhow::Result<Vec<(Rect, f32)>> {
            Ok(self.0.lock().unwrap().iter().map(|r| (*r, 0.9)).collect())
        }
        fn look(&self, _: &Frame, _: &Rect) -> crate::tracker::Appearance {
            crate::tracker::tests::look(1)
        }
        fn faces_of(&self, _: &Frame, _: &[Rect]) -> anyhow::Result<Vec<Face>> {
            Ok(vec![])
        }
        fn candidate(&self, _: &Frame, _: &Face) -> Option<crate::engine::Candidate> {
            None
        }
        fn embed(&self, _: &crate::engine::Candidate) -> anyhow::Result<cctv_core::Embedding> {
            anyhow::bail!("no faces here")
        }
        fn face_crop(&self, _: &Frame, _: Rect) -> crate::image::Bgr {
            crate::image::Bgr::new(1, 1)
        }
        fn picture(&self, _: &Frame) -> crate::image::Bgr {
            crate::image::Bgr::new(1, 1)
        }
    }

    fn config() -> Config {
        let (boot, settings) = (
            cctv_core::config::BootConfig {
                database: cctv_core::config::Database { url: String::new() },
                models: cctv_core::config::Models { dir: "/".into() },
                server: Default::default(),
                key_file: "/".into(),
                storage_roots: vec![],
                ffmpeg: "ffmpeg".into(),
            },
            cctv_core::config::Settings::default(),
        );
        let mut settings = settings;
        settings.camera.device = Some("/dev/null".into());
        settings.storage.data_dir = Some("/".into());
        Config::assemble(&boot, &settings).unwrap()
    }

    /// Plays a scene at 10 looks a second until everybody is gone, and returns
    /// the passages.
    fn play(scene: impl Fn(usize) -> Vec<Rect>) -> Vec<cctv_core::Passage> {
        let eyes = Arc::new(Stub::default());
        let mut p = Pipeline::new(eyes.clone(), &config(), Gallery::default());
        let t0 = Utc::now();
        let mut out = vec![];
        for i in 0..100 {
            let people = scene(i);
            let motion = MotionState {
                active: true,
                regions: people.iter().map(|r| r.to_norm(640.0, 360.0)).collect(),
                ..Default::default()
            };
            *eyes.0.lock().unwrap() = people;
            let frame = Arc::new(Frame {
                seq: i as u64 + 1,
                captured_at: t0 + TimeDelta::milliseconds(100 * i as i64),
                width: 640,
                height: 360,
                nv12: vec![128; 640 * 360 * 3 / 2],
            });
            out.extend(p.step(&frame, &motion));
        }
        out.extend(p.flush());
        out.into_iter()
            .filter_map(|e| match e {
                VisionEvent::Passage(p) => Some(*p),
                _ => None,
            })
            .collect()
    }

    /// Somebody who walks to the left while seen.
    fn walker(i: usize, seen: std::ops::Range<usize>) -> Option<Rect> {
        let x = 400.0 - 4.0 * i as f32;
        seen.contains(&i).then(|| Rect::new(x, 100.0, 120.0, 250.0))
    }

    /// Their raised arm, taken for a person of its own.
    fn arm(i: usize, seen: std::ops::Range<usize>) -> Option<Rect> {
        let body = walker(i, 0..100)?;
        seen.contains(&i)
            .then(|| Rect::new(body.x + 70.0, body.y + 5.0, 45.0, 180.0))
    }

    #[test]
    fn a_second_box_on_somebody_is_no_passage_of_its_own() {
        let seen = |i| (walker(i, 0..60).into_iter().chain(arm(i, 1..9))).collect();
        let got = play(seen);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].joined_track_ids.len(), 1, "its boxes belong here");
    }

    #[test]
    fn two_people_side_by_side_are_two_passages() {
        // The second one is seen for a moment only, shoulder to shoulder.
        for apart in [130.0, 70.0] {
            let other = |i| walker(i, 1..9).map(|r| Rect::new(r.x + apart, r.y, r.w, r.h));
            let got = play(|i| walker(i, 0..60).into_iter().chain(other(i)).collect());
            assert_eq!(got.len(), 2, "{apart} px apart");
            assert!(got.iter().all(|p| p.joined_track_ids.is_empty()));
        }
    }

    #[test]
    fn somebody_seen_for_a_moment_behind_another_is_a_passage() {
        // In the picture they are as much inside the nearer one as an arm is.
        let got = play(|i| walker(i, 0..60).into_iter().chain(arm(i, 20..28)).collect());
        assert_eq!(got.len(), 2);
    }

    #[test]
    fn follows_who_stands_still_but_not_who_is_gone_or_an_object() {
        let cfg = config();
        let eyes = Arc::new(Stub::default());
        let mut p = Pipeline::new(eyes.clone(), &cfg, Gallery::default());
        let (t0, mut n) = (Utc::now(), 0u64);
        // Two looks a second, as at people who stand still.
        let mut look = |at: Option<Rect>, moving: bool| {
            *eyes.0.lock().unwrap() = at.into_iter().collect();
            n += 1;
            let frame = Arc::new(Frame {
                seq: n,
                captured_at: t0 + TimeDelta::milliseconds(500 * n as i64),
                width: 640,
                height: 360,
                nv12: vec![],
            });
            let motion = MotionState {
                active: moving,
                regions: at
                    .filter(|_| moving)
                    .map(|r| r.to_norm(640.0, 360.0))
                    .into_iter()
                    .collect(),
                ..Default::default()
            };
            p.step(&frame, &motion)
                .iter()
                .any(|e| matches!(e, VisionEvent::Following(seq) if *seq == n))
        };
        let body = |x: f32| Some(Rect::new(x, 100.0, 60.0, 180.0));
        let walked: Vec<bool> = (0..8)
            .map(|i| look(body(100.0 + 12.0 * i as f32), true))
            .collect();
        assert!(!walked[0], "not on first sight");
        assert!(walked[7]);
        // Stands without any motion for nine minutes, then turns to furniture.
        assert!((0..1080).all(|_| look(body(184.0), false)));
        assert!(
            (0..240)
                .map(|_| look(body(184.0), false))
                .skip(180)
                .all(|f| !f)
        );
        assert!(look(body(184.0), true), "moves again");
        assert!(!look(None, false), "a lost track keeps nothing going");
    }
}

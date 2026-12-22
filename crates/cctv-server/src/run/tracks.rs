//! Collects the boxes vision reports and stores them in chunks, for drawing
//! on recordings. What is not stored yet is served from here.
use cctv_core::{Passage, TrackUpdate};
use cctv_store::{Store, TrackChunk, TrackPerson, TrackPoint, TrackRow};
use chrono::{DateTime, Utc};
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
    time::{Duration, Instant},
};

/// Limits what a long database outage may take: about a day of one person.
const MAX_CHUNKS: usize = 20_000;
/// A track without a passage this long after its end will not get one.
const FORGET: Duration = Duration::from_secs(120);

type Key = (i64, u64);

struct Live {
    points: Vec<TrackPoint>,
    /// Vision's current guess, used until the passage says who it was.
    person_id: Option<i64>,
    similarity: Option<f32>,
    seen: Instant,
}

#[derive(Default)]
struct State {
    live: HashMap<Key, Live>,
    unstored: Vec<TrackChunk>,
}

#[derive(Default)]
pub struct Tracks(Mutex<State>);

impl Tracks {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn add(&self, run: i64, u: &TrackUpdate) {
        let mut s = self.state();
        for t in &u.tracks {
            let l = s.live.entry((run, t.track_id)).or_insert_with(|| Live {
                points: vec![],
                person_id: None,
                similarity: None,
                seen: Instant::now(),
            });
            l.seen = Instant::now();
            if t.person_id.is_some() {
                l.person_id = t.person_id;
                l.similarity = t.similarity;
            }
            if t.body.is_some() || t.face.is_some() {
                l.points.push(TrackPoint {
                    at: u.captured_at,
                    body: t.body,
                    face: t.face,
                });
            }
        }
    }

    /// The passage is stored; from now on it says who this was.
    pub fn passage_stored(&self, run: i64, p: &Passage) {
        let mut s = self.state();
        for track_id in p.joined_track_ids.iter().chain([&p.track_id]) {
            if let Some(l) = s.live.get_mut(&(run, *track_id)) {
                l.person_id = None;
                l.similarity = None;
            }
        }
    }

    /// Called every few seconds. On failure the chunks stay for next time.
    pub async fn flush(&self, store: &Store) {
        let batch = {
            let mut s = self.state();
            let State { live, unstored } = &mut *s;
            for ((run, track_id), l) in live.iter_mut() {
                if !l.points.is_empty() {
                    unstored.push(TrackChunk {
                        run: *run,
                        track_id: *track_id,
                        points: std::mem::take(&mut l.points),
                    });
                }
            }
            live.retain(|_, l| l.seen.elapsed() < FORGET);
            let excess = unstored.len().saturating_sub(MAX_CHUNKS);
            if excess > 0 {
                tracing::error!(
                    chunks = excess,
                    "the database has been away too long; dropping the oldest boxes"
                );
                unstored.drain(..excess);
            }
            // They stay listed until stored, so that readers miss nothing.
            unstored[..unstored.len().min(500)].to_vec()
        };
        if batch.is_empty() {
            return;
        }
        match tokio::time::timeout(Duration::from_secs(10), store.put_tracks(&batch)).await {
            Ok(Ok(())) => drop(self.state().unstored.drain(..batch.len())),
            Ok(Err(e)) => tracing::debug!("boxes not stored yet: {e}"),
            Err(_) => {}
        }
    }

    /// Boxes in the range not known to be stored. Take it before asking the
    /// database, or boxes stored in between would be in neither.
    pub fn snapshot(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Pending {
        let s = self.state();
        let mut points: HashMap<Key, Vec<TrackPoint>> = HashMap::new();
        let mut add = |key: Key, all: &[TrackPoint]| {
            let mut some = all
                .iter()
                .filter(|p| p.at >= from && p.at < to)
                .copied()
                .peekable();
            if some.peek().is_some() {
                points.entry(key).or_default().extend(some);
            }
        };
        s.unstored
            .iter()
            .for_each(|c| add((c.run, c.track_id), &c.points));
        s.live.iter().for_each(|(k, l)| add(*k, &l.points));
        let guesses = s
            .live
            .iter()
            .filter_map(|(k, l)| Some((*k, (l.person_id?, l.similarity))))
            .collect();
        Pending { points, guesses }
    }

    /// Adds these to what the database returned.
    pub fn complete(
        &self,
        store: &Store,
        mut rows: Vec<TrackRow>,
        pending: Pending,
    ) -> Vec<TrackRow> {
        for ((run, track_id), mut points) in pending.points {
            match rows
                .iter_mut()
                .find(|r| (r.run, r.track_id) == (run, track_id))
            {
                Some(r) => {
                    // Stored times are whole milliseconds.
                    let known: HashSet<i64> =
                        r.points.iter().map(|p| p.at.timestamp_millis()).collect();
                    points.retain(|p| !known.contains(&p.at.timestamp_millis()));
                    r.points.extend(points);
                    r.points.sort_by_key(|p| p.at);
                }
                None => {
                    points.sort_by_key(|p| p.at);
                    rows.push(TrackRow {
                        run,
                        track_id,
                        passage_id: None,
                        person: None,
                        similarity: None,
                        points,
                    });
                }
            }
        }
        for r in rows.iter_mut().filter(|r| r.passage_id.is_none()) {
            if let Some((id, similarity)) = pending.guesses.get(&(r.run, r.track_id))
                && let Some(p) = store.label(*id)
            {
                r.person = Some(TrackPerson {
                    id: *id,
                    name: p.name,
                    temp_no: p.temp_no,
                    registered: p.registered,
                    color: p.color,
                });
                r.similarity = *similarity;
            }
        }
        rows
    }
}

pub struct Pending {
    points: HashMap<Key, Vec<TrackPoint>>,
    guesses: HashMap<Key, (i64, Option<f32>)>,
}

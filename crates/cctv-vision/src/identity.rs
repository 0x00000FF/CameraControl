//! Collects the embeddings of one track and votes on who it is.
use cctv_core::{EMBEDDING_DIM, Embedding, GalleryEntry};
use std::collections::HashMap;

use crate::image::Bgr;

/// Embeddings kept per track; the bound on a lingering person's memory.
pub const MAX_OBSERVATIONS: usize = 10;
/// Best person must beat the next one by this much.
const MARGIN: f32 = 0.05;
/// Extra similarity demanded while there is only one moment to go by.
const SINGLE_EXTRA: f32 = 0.05;
/// Faces closer together than this, in seconds, are nearly the same picture and
/// count as one piece of evidence.
const ONE_MOMENT: f64 = 0.19;
/// Below this two faces of a track are treated as different people.
const SAME_CLUSTER: f32 = 0.25;
/// Two faces that do not fit the rest of a track but are this much alike show
/// a second person. Single ones may be blur or a view from the side.
const SECOND_PERSON: f32 = 0.4;
/// A face less like the person named than this does not support the name.
const FITS_NAME: f32 = 0.35;
/// A face unlike the others of its track is still no sign of a second person
/// if it is this much like the person named: they turned or bent their head.
const TURNED_AWAY: f32 = 0.40;

pub fn dot(a: &Embedding, b: &Embedding) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

pub fn normalised(mut e: Embedding) -> Option<Embedding> {
    let n = dot(&e, &e).sqrt();
    if !n.is_finite() || n < 1e-6 {
        return None;
    }
    e.iter_mut().for_each(|v| *v /= n);
    Some(e)
}

#[derive(Clone)]
pub struct Observation {
    pub embedding: Embedding,
    pub quality: f32,
    /// When it was seen, in seconds.
    pub at: f64,
    /// For people to look at.
    pub crop: Bgr,
    /// What the model saw.
    pub aligned: Bgr,
}

#[derive(Clone, Default)]
pub struct Observations {
    pub items: Vec<Observation>,
    /// Faces that looked like none of these, and when they were seen.
    pub others: Vec<(f64, Embedding)>,
}

/// What a track's faces say together.
pub struct Consensus<'a> {
    /// Quality-weighted mean of the agreeing embeddings, L2-normalised.
    pub embedding: Embedding,
    pub best: &'a Observation,
    members: Vec<&'a Observation>,
    /// Faces of the track that do not agree.
    odd: Vec<&'a Embedding>,
}

impl Consensus<'_> {
    fn one_moment(&self) -> bool {
        let times = || self.members.iter().map(|o| o.at);
        times().fold(f64::MIN, f64::max) - times().fold(f64::MAX, f64::min) < ONE_MOMENT
    }
}

impl Observations {
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn best_quality(&self) -> f32 {
        self.items.iter().map(|o| o.quality).fold(0.0, f32::max)
    }

    /// Whether a face of this quality would add anything.
    pub fn wants(&self, quality: f32) -> bool {
        self.items.len() < MAX_OBSERVATIONS || self.items.iter().any(|o| quality > o.quality + 0.02)
    }

    pub fn push(&mut self, o: Observation) {
        self.items.push(o);
        if self.items.len() > MAX_OBSERVATIONS {
            let worst = (0..self.items.len())
                .min_by(|&a, &b| self.items[a].quality.total_cmp(&self.items[b].quality));
            self.items.swap_remove(worst.unwrap_or(0));
        }
    }

    pub fn absorb(&mut self, other: Observations) {
        other.items.into_iter().for_each(|o| self.push(o));
        other.others.into_iter().for_each(|o| self.push_other(o));
    }

    pub fn push_other(&mut self, other: (f64, Embedding)) {
        if self.others.len() == MAX_OBSERVATIONS {
            self.others.remove(0);
        }
        self.others.push(other);
    }

    /// Mean over the largest group of agreeing faces, so a face borrowed from
    /// someone passing close by does not blur the result.
    pub fn consensus(&self) -> Option<Consensus<'_>> {
        let support = |o: &Observation| -> f32 {
            o.quality
                * self
                    .items
                    .iter()
                    .map(|p| p.quality * dot(&o.embedding, &p.embedding).max(0.0))
                    .sum::<f32>()
        };
        let pivot = self
            .items
            .iter()
            .max_by(|a, b| support(a).total_cmp(&support(b)))?;
        let members: Vec<_> = self
            .items
            .iter()
            .filter(|o| dot(&o.embedding, &pivot.embedding) >= SAME_CLUSTER)
            .collect();
        let mut sum = [0f32; EMBEDDING_DIM];
        for o in &members {
            sum.iter_mut()
                .zip(&o.embedding)
                .for_each(|(s, v)| *s += v * o.quality);
        }
        let best = members
            .iter()
            .copied()
            .max_by(|a, b| a.quality.total_cmp(&b.quality))?;
        Some(Consensus {
            embedding: normalised(sum).unwrap_or(best.embedding),
            best,
            odd: (self.items.iter())
                .filter(|o| dot(&o.embedding, &pivot.embedding) < SAME_CLUSTER)
                .map(|o| &o.embedding)
                .chain(self.others.iter().map(|o| &o.1))
                .collect(),
            members,
        })
    }
}

/// Added to the match threshold before a name is shown live. The log decides
/// with every face of a passage; live, a stranger may look like somebody for a
/// moment, and a wrong name on the screen is worse than none yet.
const LIVE_EXTRA: f32 = 0.10;

/// The name shown while somebody is in view. It is stricter than the log, and
/// has no say in it.
#[derive(Debug, Clone, Default)]
pub struct LiveName {
    shown: Option<(i64, f32)>,
    /// Who was shown first. The same track never shows anybody else.
    first: Option<i64>,
    /// Two tracks shown as different people turned out to be one.
    disputed: bool,
    /// Since when somebody else may be on the track: the name is hidden until
    /// a face seen after that supports it.
    doubt: Option<f64>,
}

/// The latest face of a track.
#[derive(Debug, Clone, Copy)]
pub struct Latest {
    /// How much it is like the person voted for.
    pub like: f32,
    pub at: f64,
    /// Whether it is clear enough to speak against a name.
    pub speaks: bool,
}

impl LiveName {
    pub fn shown(&self) -> Option<(i64, f32)> {
        self.shown.filter(|_| self.doubt.is_none())
    }

    /// Somebody else may have come onto the track.
    pub fn doubt(&mut self, now: f64) {
        self.doubt = Some(now);
    }

    pub fn doubted(&self) -> bool {
        self.doubt.is_some()
    }

    /// Follows the vote: a name needs more to appear than to stay, and goes
    /// when the faces no longer agree on it. The latest face alone may be
    /// enough for it to appear, as it would be if it were the first.
    pub fn follow(&mut self, vote: Option<(i64, f32)>, latest: Option<Latest>, threshold: f32) {
        if let Some(l) = latest {
            if self
                .doubt
                .is_some_and(|since| l.at >= since && l.like >= threshold)
            {
                self.doubt = None;
            }
            if l.speaks && l.like < FITS_NAME {
                self.doubt = Some(l.at);
            }
        }
        let newest = latest.map_or(0.0, |l| l.like);
        self.shown = vote.filter(|&(person, similarity)| {
            !self.disputed
                && self.first.is_none_or(|f| f == person)
                && (self.shown.is_some() || similarity.max(newest) >= threshold + LIVE_EXTRA)
        });
        self.first = self.first.or(self.shown.map(|s| s.0));
    }

    pub fn absorb(&mut self, newer: LiveName) {
        self.disputed |=
            newer.disputed || matches!((self.first, newer.first), (Some(a), Some(b)) if a != b);
        self.first = self.first.or(newer.first);
        self.doubt = newer.doubt;
        self.shown = self.shown.or(newer.shown).filter(|_| !self.disputed);
    }

    /// Somebody who was removed, or merged into another entry, blocks nobody.
    pub fn forget_removed(&mut self, gallery: &[GalleryEntry]) {
        if (self.first).is_some_and(|f| gallery.iter().all(|g| g.person_id != f)) {
            *self = Self::default();
        }
    }
}

/// Similarity to each person's closest entry, best person first.
fn ranked(e: &Embedding, gallery: &[GalleryEntry]) -> Vec<(i64, f32)> {
    let mut best: HashMap<i64, f32> = HashMap::new();
    for g in gallery {
        let s = dot(e, &g.embedding);
        best.entry(g.person_id)
            .and_modify(|b| *b = b.max(s))
            .or_insert(s);
    }
    let mut v: Vec<_> = best.into_iter().collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    v
}

/// Who the log may say this was: the person voted for, unless the faces show
/// that somebody else was on the same track. `Err` when they do.
pub fn identify(
    c: &Consensus,
    gallery: &[GalleryEntry],
    threshold: f32,
) -> Result<Option<(i64, f32)>, SecondPerson> {
    let Some((person, similarity)) = vote(c, gallery, threshold) else {
        return Ok(None);
    };
    let fits = |e: &Embedding, limit: f32| {
        let mut theirs = gallery.iter().filter(|g| g.person_id == person);
        theirs.any(|g| dot(e, &g.embedding) >= limit)
    };
    let members = c.members.iter().map(|o| &o.embedding);
    let odd: Vec<&Embedding> = (c.odd.iter().copied())
        .filter(|e| !fits(e, TURNED_AWAY))
        .chain(members.filter(|e| !fits(e, FITS_NAME)))
        .collect();
    let second =
        (odd.iter().enumerate()).any(|(i, a)| odd[..i].iter().any(|b| dot(a, b) >= SECOND_PERSON));
    if second {
        return Err(SecondPerson);
    }
    Ok(Some((person, similarity)))
}

/// The faces of a track speak for a name, but some belong to somebody else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecondPerson;

/// The person this track is, if the mean embedding clears the threshold with
/// a margin over everybody else and at least half the single faces agree.
fn vote(c: &Consensus, gallery: &[GalleryEntry], threshold: f32) -> Option<(i64, f32)> {
    let scores = ranked(&c.embedding, gallery);
    let &(person, similarity) = scores.first()?;
    let needed = if c.one_moment() {
        threshold + SINGLE_EXTRA
    } else {
        threshold
    };
    if similarity < needed || scores.get(1).is_some_and(|r| similarity - r.1 < MARGIN) {
        return None;
    }
    let votes = c
        .members
        .iter()
        .filter(|o| {
            ranked(&o.embedding, gallery)
                .first()
                .is_some_and(|&(p, s)| p == person && s >= threshold * 0.8)
        })
        .count();
    (votes * 2 >= c.members.len()).then_some((person, similarity))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unit vector mostly along `axis`, with `noise` along another.
    fn face(axis: usize, noise: f32, other: usize) -> Embedding {
        let mut e = [0.0; EMBEDDING_DIM];
        e[axis] = 1.0;
        e[other] += noise;
        normalised(e).unwrap()
    }
    fn obs(embedding: Embedding, quality: f32) -> Observation {
        Observation {
            embedding,
            quality,
            at: 0.0,
            crop: Bgr::new(1, 1),
            aligned: Bgr::new(1, 1),
        }
    }
    /// Faces far enough apart to count one by one.
    fn track(mut items: Vec<Observation>) -> Observations {
        for (i, o) in items.iter_mut().enumerate() {
            o.at = i as f64;
        }
        Observations {
            items,
            others: vec![],
        }
    }
    fn who(t: &Observations, g: &[GalleryEntry]) -> Option<i64> {
        identify(&t.consensus().unwrap(), g, 0.4)
            .unwrap()
            .map(|r| r.0)
    }
    fn entry(person_id: i64, embedding: Embedding) -> GalleryEntry {
        GalleryEntry {
            person_id,
            embedding,
        }
    }

    #[test]
    fn majority_beats_one_foreign_face() {
        let t = track(vec![
            obs(face(0, 0.5, 10), 0.6),
            obs(face(0, 0.5, 11), 0.6),
            obs(face(0, 0.5, 12), 0.6),
            obs(face(1, 0.0, 2), 0.9),
        ]);
        let g = [entry(1, face(0, 0.0, 2)), entry(2, face(1, 0.0, 2))];
        assert_eq!(who(&t, &g), Some(1));
        let c = t.consensus().unwrap();
        assert_eq!(c.members.len(), 3);
        assert_eq!(c.best.quality, 0.6, "best crop must show the same person");
        assert!((dot(&c.embedding, &c.embedding) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn a_second_person_on_the_track_withholds_the_name() {
        let g = [entry(1, face(0, 0.0, 2))];
        let says = |t: &Observations| identify(&t.consensus().unwrap(), &g, 0.4);
        let mut t = track((3..7).map(|i| obs(face(0, 0.4, i), 0.8)).collect());
        assert!(matches!(says(&t), Ok(Some((1, _)))));
        t.push_other((9.0, face(5, 0.0, 2)));
        assert!(says(&t).is_ok(), "one odd face proves nothing");
        t.push_other((9.2, face(6, 0.0, 2)));
        assert!(says(&t).is_ok(), "nor do two that differ");
        t.push_other((9.4, face(5, 0.3, 7)));
        assert_eq!(says(&t), Err(SecondPerson));
        // Somebody alike enough to be taken into the group.
        let mix = |i| obs(face(5, 0.4, i), 0.5);
        let mut t = track(
            (3..5)
                .map(|i| obs(face(0, 0.6, 5), 0.9 + 0.01 * i as f32))
                .collect(),
        );
        t.items.extend([mix(8), mix(9)]);
        assert_eq!(says(&t), Err(SecondPerson));
    }

    #[test]
    fn odd_faces_like_the_person_named_are_no_second_person() {
        // The same person from the side: like another of their entries, but
        // not like the faces seen so far.
        let (front, side) = (face(0, 0.0, 2), face(5, 0.0, 2));
        let g = [entry(1, front), entry(1, side), entry(2, face(6, 0.0, 2))];
        let says = |odd: [Embedding; 2], others: bool| {
            let mut t = track((3..7).map(|i| obs(face(0, 0.4, i), 0.8)).collect());
            for (i, e) in odd.into_iter().enumerate() {
                if others {
                    t.push_other((9.0 + i as f64, e));
                } else {
                    t.items.push(obs(e, 0.5));
                }
            }
            identify(&t.consensus().unwrap(), &g, 0.4)
        };
        for others in [false, true] {
            let same = says([face(5, 0.3, 8), face(5, 0.3, 9)], others);
            assert!(matches!(same, Ok(Some((1, _)))), "{same:?}");
            // Like the other person known, and like nobody known.
            for axis in [6, 7] {
                let who = says([face(axis, 0.3, 8), face(axis, 0.3, 9)], others);
                assert_eq!(who, Err(SecondPerson), "axis {axis}");
            }
        }
    }

    #[test]
    fn near_tie_between_two_people_is_nobody() {
        let t = track(vec![obs(face(0, 1.0, 1), 0.8), obs(face(0, 1.0, 1), 0.8)]);
        let (a, b) = (entry(1, face(0, 0.0, 2)), entry(2, face(1, 0.0, 2)));
        assert_eq!(who(&t, &[a.clone(), b]), None);
        assert_eq!(who(&t, &[a]), Some(1));
    }

    #[test]
    fn several_entries_of_one_person_are_not_rivals() {
        let t = track(vec![obs(face(0, 0.1, 1), 0.8), obs(face(0, 0.1, 1), 0.8)]);
        let g = [
            entry(7, face(0, 0.0, 2)),
            entry(7, face(0, 0.05, 3)),
            entry(8, face(5, 0.0, 2)),
        ];
        assert_eq!(who(&t, &g), Some(7));
    }

    #[test]
    fn unknown_face_and_empty_gallery_are_nobody() {
        let t = track(vec![obs(face(3, 0.0, 1), 0.8)]);
        assert_eq!(who(&t, &[entry(1, face(0, 0.0, 2))]), None);
        assert_eq!(who(&t, &[]), None);
        assert!(Observations::default().consensus().is_none());
    }

    #[test]
    fn one_embedding_needs_more_similarity() {
        // Similarity 0.42: above the threshold, below it plus the extra.
        let e = face(0, 2.16, 1);
        let g = [entry(1, face(0, 0.0, 2))];
        assert_eq!(who(&track(vec![obs(e, 0.8)]), &g), None);
        let mut two = track(vec![obs(e, 0.8), obs(e, 0.7)]);
        assert_eq!(who(&two, &g), Some(1));
        two.items[1].at = 0.1;
        assert_eq!(who(&two, &g), None, "the next frame is no second opinion");
    }

    fn seen(like: f32, at: f64) -> Option<Latest> {
        let speaks = true;
        Some(Latest { like, at, speaks })
    }

    #[test]
    fn a_live_name_is_strict_and_never_swapped() {
        let mut n = LiveName::default();
        n.follow(Some((1, 0.56)), None, 0.5);
        assert_eq!(n.shown(), None, "enough for the log only");
        n.follow(Some((1, 0.61)), None, 0.5);
        n.follow(Some((1, 0.52)), None, 0.5);
        assert_eq!(n.shown(), Some((1, 0.52)), "no flicker");
        n.follow(Some((2, 0.9)), None, 0.5);
        assert_eq!(n.shown(), None);
        n.follow(Some((2, 0.9)), None, 0.5);
        assert_eq!(n.shown(), None, "withdrawn, not swapped");
        n.follow(Some((1, 0.55)), None, 0.5);
        assert_eq!(n.shown(), None, "has to be earned again");
        n.follow(Some((1, 0.7)), None, 0.5);
        assert_eq!(n.shown(), Some((1, 0.7)));
        n.follow(None, None, 0.5);
        assert_eq!(n.shown(), None);

        let mut other = LiveName::default();
        other.follow(Some((2, 0.8)), None, 0.5);
        n.absorb(other);
        n.follow(Some((1, 0.9)), None, 0.5);
        assert_eq!(n.shown(), None, "one track said 1, the other 2");
        n.forget_removed(&[entry(2, face(0, 0.0, 2))]);
        n.follow(Some((2, 0.9)), None, 0.5);
        assert_eq!(n.shown(), Some((2, 0.9)), "1 was merged into 2");
    }

    #[test]
    fn a_live_name_is_hidden_until_a_new_face_supports_it() {
        let vote = Some((1, 0.8));
        let mut n = LiveName::default();
        n.follow(vote, seen(0.8, 1.0), 0.5);
        n.doubt(4.0);
        assert_eq!(n.shown(), None, "came back after a while");
        n.follow(vote, seen(0.8, 1.0), 0.5);
        assert_eq!(n.shown(), None, "that face is from before");
        n.follow(vote, seen(0.45, 4.0), 0.5);
        assert_eq!(n.shown(), None, "not like them enough");
        n.follow(vote, seen(0.6, 4.1), 0.5);
        assert_eq!(n.shown(), vote);

        n.follow(vote, seen(0.2, 4.2), 0.5);
        assert_eq!(n.shown(), None, "a clear face of somebody else");
        n.follow(vote, seen(0.7, 4.3), 0.5);
        assert_eq!(n.shown(), vote);
        let blur = Latest {
            like: 0.2,
            at: 4.4,
            speaks: false,
        };
        n.follow(vote, Some(blur), 0.5);
        assert_eq!(n.shown(), vote, "a poor face says nothing");
    }

    #[test]
    fn a_clear_face_after_poor_ones_shows_the_name() {
        let mut n = LiveName::default();
        n.follow(Some((1, 0.55)), seen(0.58, 1.0), 0.5);
        assert_eq!(n.shown(), None, "neither is enough");
        n.follow(None, seen(0.7, 1.0), 0.5);
        assert_eq!(n.shown(), None, "the faces together have a say");
        n.follow(Some((1, 0.55)), seen(0.62, 1.0), 0.5);
        assert_eq!(n.shown(), Some((1, 0.55)));
        n.follow(Some((1, 0.55)), seen(0.4, 1.1), 0.5);
        assert_eq!(n.shown(), Some((1, 0.55)), "stays while the vote does");
    }

    #[test]
    fn memory_is_bounded_and_keeps_the_best() {
        let mut t = Observations::default();
        for i in 0..100 {
            t.push(obs(face(0, 0.0, 1), i as f32 / 100.0));
        }
        assert_eq!(t.len(), MAX_OBSERVATIONS);
        assert!((t.best_quality() - 0.99).abs() < 1e-6);
        assert!(!t.wants(0.5));
        assert!(t.wants(0.95));
    }
}

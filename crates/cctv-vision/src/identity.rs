//! Collects the embeddings of one track and votes on who it is.
use cctv_core::{EMBEDDING_DIM, Embedding, GalleryEntry};
use std::collections::HashMap;

use crate::image::Bgr;

/// Embeddings kept per track; the bound on a lingering person's memory.
pub const MAX_OBSERVATIONS: usize = 10;
/// Best person must beat the next one by this much.
const MARGIN: f32 = 0.05;
/// Extra similarity demanded while there is only one embedding to go by.
const SINGLE_EXTRA: f32 = 0.05;
/// Below this two faces of a track are treated as different people.
const SAME_CLUSTER: f32 = 0.25;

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
    /// For people to look at.
    pub crop: Bgr,
    /// What the model saw.
    pub aligned: Bgr,
}

#[derive(Clone, Default)]
pub struct Observations {
    pub items: Vec<Observation>,
}

/// What a track's faces say together.
pub struct Consensus<'a> {
    /// Quality-weighted mean of the agreeing embeddings, L2-normalised.
    pub embedding: Embedding,
    pub best: &'a Observation,
    members: Vec<&'a Observation>,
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
            members,
        })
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

/// The person this track is, if the mean embedding clears the threshold with
/// a margin over everybody else and at least half the single faces agree.
pub fn identify(c: &Consensus, gallery: &[GalleryEntry], threshold: f32) -> Option<(i64, f32)> {
    let scores = ranked(&c.embedding, gallery);
    let &(person, similarity) = scores.first()?;
    let needed = if c.members.len() == 1 {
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
            crop: Bgr::new(1, 1),
            aligned: Bgr::new(1, 1),
        }
    }
    fn track(items: Vec<Observation>) -> Observations {
        Observations { items }
    }
    fn who(t: &Observations, g: &[GalleryEntry]) -> Option<i64> {
        identify(&t.consensus().unwrap(), g, 0.4).map(|r| r.0)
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
        assert_eq!(who(&track(vec![obs(e, 0.8), obs(e, 0.7)]), &g), Some(1));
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

//! Who is named, and is it right? People are enrolled from one recording of a
//! place and recognised in others, by the code the product uses.
use cctv_core::{Embedding, GalleryEntry};
use cctv_vision::{
    identity::{Observation, Observations, dot, identify},
    image::Bgr,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

use crate::{
    run::{Face, Outcome},
    score::{Personal, Rate, best_tracks, matches},
};

/// The faces of one passage of a known person.
pub struct Sample {
    pub person: String,
    pub place: String,
    pub sequence: String,
    pub clip: String,
    pub second: f64,
    pub faces: Observations,
    /// The track holds somebody else too, so a wrong name is the tracker's.
    pub merged: bool,
}

fn observations(faces: &[Face]) -> Observations {
    let blank = || Bgr::new(1, 1);
    let items = faces
        .iter()
        .filter(|f| !f.other)
        .enumerate()
        .filter_map(|(i, f)| {
            let embedding: Embedding = f.embedding.as_slice().try_into().ok()?;
            Some(Observation {
                embedding,
                quality: f.quality,
                // Older results do not say; then each face counts.
                at: f.at.unwrap_or(i as f64),
                crop: blank(),
                aligned: blank(),
            })
        })
        .collect();
    let others = (faces.iter().filter(|f| f.other))
        .filter_map(|f| Some((f.at?, f.embedding.as_slice().try_into().ok()?)))
        .collect();
    Observations { items, others }
}

/// Passages of identified people. `chokepoint/P1E_S2_C3` is place `P1E_C3`,
/// sequence `S2`; the second half of a sequence belongs to it.
pub fn samples(outcomes: &[Outcome]) -> Vec<Sample> {
    let mut out = vec![];
    for o in outcomes {
        let name = o.clip.id.rsplit('/').next().unwrap_or("");
        let parts: Vec<&str> = name.split('_').collect();
        let [portal, sequence, camera] = parts[..] else {
            continue;
        };
        let camera = camera.split('.').next().unwrap_or(camera);
        let m = matches(o);
        let best = best_tracks(o, &m);
        for (p, t) in o.truth.passed.iter().zip(best.iter().copied()) {
            let (Some(person), Some(t)) = (&p.person, t) else {
                continue;
            };
            out.push(Sample {
                person: person.clone(),
                place: format!("{portal}_{camera}"),
                sequence: sequence.to_owned(),
                clip: o.clip.id.clone(),
                second: t.start_s,
                faces: observations(&t.faces),
                merged: best.iter().flatten().filter(|o| o.id == t.id).count() > 1,
            });
        }
    }
    out
}

/// As NEW_VISITOR_QUALITY in cctv-store.
const NEW_VISITOR_QUALITY: f32 = 0.8;

#[derive(Debug, Clone, Default, Serialize)]
pub struct Identity {
    pub people: usize,
    /// Of passages of enrolled people.
    pub named_right: Personal,
    pub named_wrong: Personal,
    /// Of passages of people who are not enrolled.
    pub stranger_named: Personal,
    /// Wrong names, either kind, in tracks that hold one person only: the
    /// face model's own mistakes.
    pub mistaken_alone: Personal,
    /// Passages in which no usable face was seen.
    pub no_face: Personal,
    /// Visitors who got one number over all their passages.
    pub visitors_one_number: Personal,
    /// Passages with a face that got no number, because it was too poor.
    pub no_number: Personal,
    /// Visitor numbers that stand for more than one person.
    pub numbers_shared: Rate,
    pub mistakes: Vec<String>,
}

/// What ends up in the log. The store takes a second look at faces that
/// vision left open, with the threshold alone (people.rs, `identify`).
pub fn logged(
    faces: &Observations,
    gallery: &[GalleryEntry],
    threshold: f32,
    store_too: bool,
) -> Option<(i64, f32)> {
    let c = faces.consensus()?;
    // Two people on the track: it is stored without a face.
    let found = identify(&c, gallery, threshold).ok()?;
    if found.is_some() || !store_too {
        return found;
    }
    let mut best: HashMap<i64, f32> = HashMap::new();
    for g in gallery {
        let s = dot(&c.embedding, &g.embedding);
        if s >= threshold {
            best.entry(g.person_id)
                .and_modify(|b| *b = b.max(s))
                .or_insert(s);
        }
    }
    let mut v: Vec<_> = best.into_iter().collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    match v[..] {
        [one] => Some(one),
        [a, b, ..] if a.1 - b.1 >= 0.05 => Some(a),
        _ => None,
    }
}

/// Everybody's clean passages of the first sequences, for real-time runs.
pub fn gallery(samples: &[Sample]) -> Vec<GalleryEntry> {
    let clean = samples.iter().filter(|s| s.sequence == "S1" && !s.merged);
    clean
        .filter_map(|s| {
            Some(GalleryEntry {
                person_id: s.person.parse().ok()?,
                embedding: s.faces.consensus()?.embedding,
            })
        })
        .collect()
}

/// Enrols half of the people from the first sequence of each place and
/// recognises them in the others, then swaps the halves, so that everybody is
/// a stranger once.
pub fn evaluate(samples: &[Sample], threshold: f32, store_too: bool) -> Identity {
    let mut r = Identity::default();
    let mut places: BTreeMap<&str, Vec<&Sample>> = BTreeMap::new();
    samples
        .iter()
        .for_each(|s| places.entry(&s.place).or_default().push(s));
    let mut everybody: Vec<&str> = samples.iter().map(|s| s.person.as_str()).collect();
    everybody.sort_unstable();
    everybody.dedup();
    r.people = everybody.len();
    let number = |p: &str| everybody.iter().position(|e| *e == p).unwrap_or(0) as i64;
    for s in samples.iter().filter(|s| s.sequence != "S1") {
        r.no_face.add(&s.person, s.faces.is_empty());
    }
    for here in places.values() {
        for half in 0..2 {
            let enrolled = |s: &Sample| number(&s.person) % 2 == half;
            let mut gallery: Vec<GalleryEntry> = here
                .iter()
                .filter(|s| s.sequence == "S1" && enrolled(s) && !s.merged)
                .filter_map(|s| {
                    Some(GalleryEntry {
                        person_id: number(&s.person),
                        embedding: s.faces.consensus()?.embedding,
                    })
                })
                .collect();
            let known: Vec<i64> = gallery.iter().map(|g| g.person_id).collect();
            for s in here.iter().filter(|s| s.sequence != "S1") {
                let who = logged(&s.faces, &gallery, threshold, store_too);
                let id = number(&s.person);
                if !s.merged && (known.contains(&id) || !enrolled(s)) {
                    r.mistaken_alone
                        .add(&s.person, who.is_some_and(|w| w.0 != id));
                }
                let mut note = |what: &str| {
                    let (w, sim) = who.unwrap_or_default();
                    r.mistakes.push(format!(
                        "{} {:.1} s: {} {what} {} ({sim:.2}){}",
                        s.clip,
                        s.second,
                        s.person,
                        everybody[w as usize],
                        if s.merged { ", merged track" } else { "" }
                    ));
                };
                if known.contains(&id) {
                    r.named_right.add(&s.person, who.is_some_and(|w| w.0 == id));
                    r.named_wrong.add(&s.person, who.is_some_and(|w| w.0 != id));
                    if who.is_some_and(|w| w.0 != id) {
                        note("taken for");
                    }
                } else if !enrolled(s) {
                    r.stranger_named.add(&s.person, who.is_some());
                    if who.is_some() {
                        note("a stranger, named");
                    }
                }
            }
            // Nobody is enrolled: every visitor gets a number of their own.
            if half == 0 {
                gallery.clear();
                let mut given: BTreeMap<&str, Vec<i64>> = BTreeMap::new();
                let mut next = 0;
                for s in here {
                    let Some(c) = s.faces.consensus() else {
                        continue;
                    };
                    let found = logged(&s.faces, &gallery, threshold, true);
                    let poor = found.is_none() && c.best.quality < NEW_VISITOR_QUALITY;
                    r.no_number.add(&s.person, poor);
                    if poor {
                        continue;
                    }
                    let n = found.map_or_else(
                        || {
                            next += 1;
                            next
                        },
                        |w| w.0,
                    );
                    gallery.push(GalleryEntry {
                        person_id: n,
                        embedding: c.embedding,
                    });
                    given.entry(&s.person).or_default().push(n);
                }
                let mut holders: BTreeMap<i64, Vec<&str>> = BTreeMap::new();
                for (p, numbers) in &given {
                    if numbers.len() > 1 {
                        r.visitors_one_number
                            .add(p, numbers.iter().all(|n| *n == numbers[0]));
                    }
                    numbers
                        .iter()
                        .for_each(|n| holders.entry(*n).or_default().push(p));
                }
                for h in holders.values() {
                    r.numbers_shared.add(h.iter().any(|p| *p != h[0]));
                }
            }
        }
    }
    r
}

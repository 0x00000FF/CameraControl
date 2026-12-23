use crate::{
    Error, FileRef, Inner, Label, Result, Store, crypto::Slot, files, labels::labels_of, like,
    locations::Location, ms, number_in, trash, untrash,
};
use cctv_core::{Embedding, FaceSample};
use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgConnection, Postgres, QueryBuilder, query, query_as, query_scalar};
use std::{collections::HashMap, sync::Arc};

pub(crate) const DIR: &str = "snapshots/faces";

/// Samples kept per person.
const MAX_REGISTERED: usize = 12;
const MAX_UNREGISTERED: usize = 5;
/// A face joins a person's samples only when it is clearly theirs and good.
/// Otherwise one wrong match would teach the gallery a stranger's face, and
/// that stranger would match ever better from then on.
const LEARN_REGISTERED: f32 = 0.60;
const LEARN_UNREGISTERED: f32 = 0.50;
const LEARN_MIN_QUALITY: f32 = 0.5;
/// Quality a face needs to make a new visitor. A blurred or badly lit face
/// resembles nobody, not even the same person a minute later, so each such
/// passage would become a visitor of its own.
pub(crate) const NEW_VISITOR_QUALITY: f32 = 0.8;
/// How far the best registered person must lead every other one before a face
/// is given to them that vision left open.
const CLEAR_LEAD: f32 = 0.05;
/// Closer than this, a new sample adds nothing.
const SAME_VIEW: f32 = 0.92;

#[derive(Debug, Clone)]
pub struct PersonRow {
    pub id: i64,
    pub name: Option<String>,
    pub temp_no: Option<i64>,
    pub registered: bool,
    pub labels: Vec<Label>,
    pub note: String,
    pub consent_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub face_count: i64,
    pub passage_count: i64,
    /// The best sample.
    pub face_id: Option<i64>,
    /// When an unregistered person's biometrics will be erased.
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(FromRow)]
struct RawPerson {
    id: i64,
    name: Option<String>,
    temp_no: Option<i64>,
    registered: bool,
    note: String,
    consent_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    last_seen_at: Option<DateTime<Utc>>,
    erased_at: Option<DateTime<Utc>>,
    face_count: i64,
    passage_count: i64,
    face_id: Option<i64>,
}

#[derive(Debug, Clone, FromRow)]
pub struct FaceRow {
    pub id: i64,
    pub quality: f32,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default)]
pub struct PeopleFilter {
    pub registered: Option<bool>,
    pub label_ids: Vec<i64>,
    pub q: Option<String>,
}

const PERSON: &str = "SELECT id, name, temp_no, registered, note, consent_at, created_at, last_seen_at, erased_at,
    (SELECT count(*) FROM faces WHERE person_id = people.id) AS face_count,
    (SELECT count(*) FROM passages WHERE person_id = people.id) AS passage_count,
    (SELECT id FROM faces WHERE person_id = people.id ORDER BY confirmed DESC, quality DESC, id LIMIT 1) AS face_id
    FROM people WHERE true";

pub(crate) fn similarity(a: &Embedding, b: &Embedding) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Whether two embeddings are plausible, comparable vectors.
fn usable(e: &Embedding) -> bool {
    e.iter().all(|v| v.is_finite()) && (similarity(e, e) - 1.0).abs() < 0.05
}

impl Store {
    pub async fn people(&self, f: PeopleFilter) -> Result<Vec<PersonRow>> {
        let mut q = QueryBuilder::<Postgres>::new(PERSON);
        // An unregistered visitor whose face has been erased cannot be
        // recognised or registered; only their passages remain.
        q.push(" AND erased_at IS NULL");
        if let Some(r) = f.registered {
            q.push(" AND registered = ").push_bind(r);
        }
        if !f.label_ids.is_empty() {
            q.push(" AND id IN (SELECT person_id FROM person_labels WHERE label_id = ANY(")
                .push_bind(f.label_ids)
                .push("))");
        }
        if let Some(s) = f.q.filter(|s| !s.is_empty()) {
            let no = number_in(&s);
            let s = like(&s);
            q.push(" AND (temp_no = ").push_bind(no);
            q.push(" OR name ILIKE ")
                .push_bind(s.clone())
                .push(" OR note ILIKE ")
                .push_bind(s.clone());
            q.push(
                " OR id IN (SELECT pl.person_id FROM person_labels pl JOIN labels l ON l.id = pl.label_id
                            WHERE l.name ILIKE ",
            )
            .push_bind(s)
            .push("))");
        }
        q.push(" ORDER BY registered DESC, coalesce(last_seen_at, created_at) DESC, id DESC");
        self.load_people(q).await
    }

    pub async fn person(&self, id: i64) -> Result<PersonRow> {
        let mut q = QueryBuilder::<Postgres>::new(PERSON);
        q.push(" AND id = ").push_bind(id);
        self.load_people(q).await?.pop().ok_or(Error::NotFound)
    }

    async fn load_people(&self, mut q: QueryBuilder<Postgres>) -> Result<Vec<PersonRow>> {
        let mut c = self.db()?.acquire().await?;
        let rows: Vec<RawPerson> = q.build_query_as().fetch_all(&mut *c).await?;
        let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        let mut labels = labels_of(&mut c, &ids).await?;
        let ttl = self.0.limits.load().unknown_ttl;
        Ok(rows
            .into_iter()
            .map(|r| PersonRow {
                labels: labels.remove(&r.id).unwrap_or_default(),
                expires_at: (!r.registered && r.erased_at.is_none())
                    .then(|| r.last_seen_at.unwrap_or(r.created_at) + ttl),
                id: r.id,
                name: r.name,
                temp_no: r.temp_no,
                registered: r.registered,
                note: r.note,
                consent_at: r.consent_at,
                created_at: r.created_at,
                last_seen_at: r.last_seen_at,
                face_count: r.face_count,
                passage_count: r.passage_count,
                face_id: r.face_id,
            })
            .collect())
    }

    /// The caller has obtained consent; its time is recorded.
    pub async fn create_person(&self, name: &str, note: &str) -> Result<PersonRow> {
        let mut p = self.people_tx().await?;
        let id = query_scalar(
            "INSERT INTO people(name, note, registered, consent_at, created_at) VALUES ($1,$2,true,$3,$3) RETURNING id",
        )
        .bind(name)
        .bind(note)
        .bind(ms(Utc::now()))
        .fetch_one(&mut *p.tx)
        .await?;
        p.commit().await?;
        self.person(id).await
    }

    /// An unregistered visitor gets a name only by registration.
    pub async fn update_person(
        &self,
        id: i64,
        name: Option<&str>,
        note: Option<&str>,
    ) -> Result<PersonRow> {
        let mut p = self.people_tx().await?;
        let registered: bool =
            query_scalar("SELECT registered FROM people WHERE id = $1 FOR UPDATE")
                .bind(id)
                .fetch_one(&mut *p.tx)
                .await?;
        if name.is_some() && !registered {
            return Err(Error::Conflict("not_registered"));
        }
        query(
            "UPDATE people SET name = coalesce($2, name), note = coalesce($3, note) WHERE id = $1",
        )
        .bind(id)
        .bind(name)
        .bind(note)
        .execute(&mut *p.tx)
        .await?;
        p.commit().await?;
        self.person(id).await
    }

    /// Turns an unregistered visitor into a registered person. The caller has
    /// obtained consent. Fails with `expired` once the face is erased. Also
    /// returns other unregistered visitors found to be the same person.
    pub async fn register_person(
        &self,
        id: i64,
        name: &str,
        note: &str,
    ) -> Result<(PersonRow, Vec<i64>)> {
        let mut p = self.people_tx().await?;
        let (registered, erased): (bool, bool) = query_as(
            "SELECT registered, erased_at IS NOT NULL FROM people WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_one(&mut *p.tx)
        .await?;
        if registered {
            return Err(Error::Conflict("already_registered"));
        }
        if erased {
            return Err(Error::Conflict("expired"));
        }
        query("UPDATE people SET registered = true, temp_no = NULL, name = $2, note = $3, consent_at = $4 WHERE id = $1")
            .bind(id)
            .bind(name)
            .bind(note)
            .bind(ms(Utc::now()))
            .execute(&mut *p.tx)
            .await?;
        // The operator has looked at these faces.
        query("UPDATE faces SET confirmed = true WHERE person_id = $1")
            .bind(id)
            .execute(&mut *p.tx)
            .await?;
        let absorbed = self.0.absorb_visitors(&mut p.tx, id).await?;
        p.commit().await?;
        Ok((self.person(id).await?, absorbed))
    }

    /// Moves everything of `id` to `into`. A registered person cannot be
    /// merged into an unregistered one, whose face would then expire. Also returns
    /// unregistered visitors found to be the same person.
    pub async fn merge_people(&self, id: i64, into: i64) -> Result<(PersonRow, Vec<i64>)> {
        if id == into {
            return Err(Error::Conflict("same_person"));
        }
        let mut p = self.people_tx().await?;
        let c = &mut *p.tx;
        let rows: Vec<(i64, bool, Option<DateTime<Utc>>, bool)> = query_as(
            "SELECT id, registered, last_seen_at, erased_at IS NOT NULL FROM people WHERE id IN ($1,$2) ORDER BY id FOR UPDATE",
        )
        .bind(id)
        .bind(into)
        .fetch_all(&mut *c)
        .await?;
        let find = |x| rows.iter().find(|r| r.0 == x).ok_or(Error::NotFound);
        let (from, to) = (find(id)?, find(into)?);
        if from.1 && !to.1 {
            return Err(Error::Conflict("merge_into_unregistered"));
        }
        if to.3 {
            return Err(Error::Conflict("expired"));
        }
        let (last_seen, registered) = (from.2, to.1);
        // Merging is an operator's statement that these faces are theirs.
        query("UPDATE faces SET confirmed = true WHERE person_id = $1")
            .bind(id)
            .execute(&mut *c)
            .await?;
        move_all(c, id, into, last_seen).await?;
        self.0.prune_samples(c, into, registered, None).await?;
        let absorbed = if registered {
            self.0.absorb_visitors(c, into).await?
        } else {
            vec![]
        };
        p.commit().await?;
        Ok((self.person(into).await?, absorbed))
    }

    /// Erases a person: embeddings, samples, face crops and the identity of
    /// their passages, which stay as anonymous entries.
    pub async fn delete_person(&self, id: i64) -> Result<()> {
        let mut p = self.people_tx().await?;
        erase_biometrics(&mut p.tx, &[id]).await?;
        query("UPDATE passages SET person_id = NULL, similarity = NULL, face_quality = NULL WHERE person_id = $1")
            .bind(id)
            .execute(&mut *p.tx)
            .await?;
        if query("DELETE FROM people WHERE id = $1")
            .bind(id)
            .execute(&mut *p.tx)
            .await?
            .rows_affected()
            == 0
        {
            return Err(Error::NotFound);
        }
        p.commit().await
    }

    pub async fn faces(&self, person_id: i64) -> Result<Vec<FaceRow>> {
        self.person(person_id).await?;
        Ok(query_as("SELECT id, quality, created_at FROM faces WHERE person_id = $1 ORDER BY quality DESC, id")
            .bind(person_id)
            .fetch_all(self.db()?)
            .await?)
    }

    /// Enrols a face chosen by an operator. Only for registered people. Also
    /// returns unregistered visitors found to be the same person.
    pub async fn add_face(&self, person_id: i64, face: FaceSample) -> Result<(FaceRow, Vec<i64>)> {
        let (at, crop) = (self.active().await?, new_crop_path()?);
        self.announce_files(at.id, std::slice::from_ref(&crop))
            .await?;
        let mut p = self.people_tx().await?;
        let registered: bool =
            query_scalar("SELECT registered FROM people WHERE id = $1 FOR UPDATE")
                .bind(person_id)
                .fetch_one(&mut *p.tx)
                .await?;
        if !registered {
            return Err(Error::Conflict("not_registered"));
        }
        let row = self
            .insert_sample(&mut p.tx, person_id, true, None, &face, (&at, crop))
            .await?;
        self.0
            .prune_samples(&mut p.tx, person_id, true, Some(row.id))
            .await?;
        let absorbed = self.0.absorb_visitors(&mut p.tx, person_id).await?;
        p.commit().await?;
        Ok((row, absorbed))
    }

    pub async fn delete_face(&self, person_id: i64, face_id: i64) -> Result<()> {
        let mut p = self.people_tx().await?;
        let crop: FileRef = query_as(
            "DELETE FROM faces WHERE id = $1 AND person_id = $2 RETURNING location_id, crop_path",
        )
        .bind(face_id)
        .bind(person_id)
        .fetch_one(&mut *p.tx)
        .await?;
        trash(&mut p.tx, &[crop]).await?;
        p.commit().await
    }

    pub async fn face_jpeg(&self, face_id: i64) -> Result<Vec<u8>> {
        let at = query_as("SELECT location_id, crop_path FROM faces WHERE id = $1")
            .bind(face_id)
            .fetch_one(self.db()?)
            .await?;
        self.file(Some(at)).await
    }

    /// People resembling a face, best first.
    pub async fn search_face(
        &self,
        e: &Embedding,
        at_least: f32,
        limit: usize,
    ) -> Result<Vec<(PersonRow, f32)>> {
        let mut best: HashMap<i64, f32> = HashMap::new();
        for g in self.0.gallery.load().iter() {
            let s = similarity(e, &g.embedding);
            if s >= at_least {
                best.entry(g.person_id)
                    .and_modify(|b| *b = b.max(s))
                    .or_insert(s);
            }
        }
        let mut best: Vec<_> = best.into_iter().collect();
        best.sort_by(|a, b| b.1.total_cmp(&a.1));
        best.truncate(limit);
        let mut out = vec![];
        for (id, s) in best {
            match self.person(id).await {
                Ok(p) => out.push((p, s)),
                Err(Error::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// Writes the crop and inserts the sample. `crop` has been announced.
    pub(crate) async fn insert_sample(
        &self,
        c: &mut PgConnection,
        person_id: i64,
        confirmed: bool,
        passage_id: Option<i64>,
        face: &FaceSample,
        (at, crop): (&Arc<Location>, String),
    ) -> Result<FaceRow> {
        if !usable(&face.embedding) {
            return Err(Error::Internal(anyhow::anyhow!(
                "the face embedding is not normalised"
            )));
        }
        let (l, rel, data) = (at.clone(), crop.clone(), face.crop_jpeg.clone());
        self.blocking(move |_| l.dir.write(&rel, &data, true))
            .await?;
        let id: i64 = query_scalar("SELECT nextval(pg_get_serial_sequence('faces', 'id'))")
            .fetch_one(&mut *c)
            .await?;
        let (nonce, sealed) = self
            .0
            .cipher()?
            .seal_embedding(Slot::Face(id), &face.embedding)?;
        let row = query_as(
            "INSERT INTO faces(id, person_id, confirmed, passage_id, quality, created_at, location_id, crop_path, nonce, embedding, model)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) RETURNING id, quality, created_at",
        )
        .bind(id)
        .bind(person_id)
        .bind(confirmed)
        .bind(passage_id)
        .bind(face.quality)
        .bind(ms(Utc::now()))
        .bind(at.id)
        .bind(&crop)
        .bind(nonce)
        .bind(sealed)
        .bind(&self.0.model)
        .fetch_one(&mut *c)
        .await?;
        untrash(c, at.id, &[crop]).await?;
        Ok(row)
    }

    /// Adds a passage's face to the person it was matched to, if it is safe
    /// to learn from. `crop` has been announced.
    pub(crate) async fn learn_from_passage(
        &self,
        c: &mut PgConnection,
        person_id: i64,
        registered: bool,
        passage_id: i64,
        face: &FaceSample,
        (at, crop): (&Arc<Location>, String),
    ) -> Result<()> {
        let samples = self.0.samples(c, person_id).await?;
        let worth = if samples.is_empty() {
            // The first face of a new visitor. A registered person without
            // samples gets them from the operator only.
            !registered
        } else {
            // For registered people compare with confirmed faces only, so
            // that learned ones cannot lead away step by step.
            let anchor = samples
                .iter()
                .filter(|s| s.confirmed || !registered)
                .map(|s| similarity(&s.embedding, &face.embedding))
                .fold(f32::MIN, f32::max);
            let closest = samples
                .iter()
                .map(|s| similarity(&s.embedding, &face.embedding))
                .fold(f32::MIN, f32::max);
            face.quality >= LEARN_MIN_QUALITY
                && anchor
                    >= if registered {
                        LEARN_REGISTERED
                    } else {
                        LEARN_UNREGISTERED
                    }
                && closest < SAME_VIEW
        };
        if worth {
            self.insert_sample(c, person_id, false, Some(passage_id), face, (at, crop))
                .await?;
            self.0.prune_samples(c, person_id, registered, None).await?;
        }
        Ok(())
    }
}

struct Sample {
    id: i64,
    confirmed: bool,
    quality: f32,
    crop: FileRef,
    embedding: Embedding,
}

pub(crate) fn new_crop_path() -> Result<String> {
    Ok(format!("{DIR}/{}.jpg", files::random_name()?))
}

impl Inner {
    async fn samples(&self, c: &mut PgConnection, person_id: i64) -> Result<Vec<Sample>> {
        let rows: Vec<(i64, bool, f32, i64, String, Vec<u8>, Vec<u8>)> = query_as(
            "SELECT id, confirmed, quality, location_id, crop_path, nonce, embedding FROM faces
             WHERE person_id = $1 AND model = $2 ORDER BY id",
        )
        .bind(person_id)
        .bind(&self.model)
        .fetch_all(c)
        .await?;
        let cipher = self.cipher()?;
        Ok(rows
            .into_iter()
            .filter_map(|(id, confirmed, quality, location, crop, nonce, sealed)| {
                let embedding = cipher
                    .open_embedding(Slot::Face(id), &nonce, &sealed)
                    .ok()?;
                Some(Sample {
                    id,
                    confirmed,
                    quality,
                    crop: (location, crop),
                    embedding,
                })
            })
            .collect())
    }

    /// Drops samples above the limit. Each time, of the two most alike the
    /// lesser goes: what remains is good and varied. Learned samples go
    /// before confirmed ones; `keep` always stays.
    pub(crate) async fn prune_samples(
        &self,
        c: &mut PgConnection,
        person_id: i64,
        registered: bool,
        keep: Option<i64>,
    ) -> Result<()> {
        let max = if registered {
            MAX_REGISTERED
        } else {
            MAX_UNREGISTERED
        };
        let mut s = self.samples(c, person_id).await?;
        let mut dropped = vec![];
        while s.len() > max {
            let learned = s.iter().filter(|x| !x.confirmed).count();
            // Only one learned sample left beside confirmed ones: it goes.
            let mut victim = (learned == 1)
                .then(|| s.iter().position(|x| !x.confirmed))
                .flatten();
            if victim.is_none() {
                let mut closest = f32::MIN;
                for a in 0..s.len() {
                    for b in a + 1..s.len() {
                        if learned > 0 && s[a].confirmed && s[b].confirmed {
                            continue;
                        }
                        let sim = similarity(&s[a].embedding, &s[b].embedding);
                        if sim > closest {
                            closest = sim;
                            let rank =
                                |i: usize| (Some(s[i].id) == keep, s[i].confirmed, s[i].quality);
                            let a_stays = rank(a).partial_cmp(&rank(b)).is_none_or(|o| o.is_ge());
                            victim = Some(if a_stays { b } else { a });
                        }
                    }
                }
            }
            let Some(v) = victim else { break };
            dropped.push(s.remove(v));
        }
        if !dropped.is_empty() {
            let ids: Vec<i64> = dropped.iter().map(|x| x.id).collect();
            query("DELETE FROM faces WHERE id = ANY($1)")
                .bind(ids)
                .execute(&mut *c)
                .await?;
            trash(c, &dropped.into_iter().map(|x| x.crop).collect::<Vec<_>>()).await?;
        }
        Ok(())
    }

    /// Whose face this is, when vision did not say.
    pub(crate) fn identify(&self, e: &Embedding) -> Identity {
        let people = self.directory.load();
        let threshold = self.limits.load().match_threshold;
        let mut best: HashMap<i64, f32> = HashMap::new();
        for g in self.gallery.load().iter() {
            let s = similarity(e, &g.embedding);
            if s >= threshold {
                best.entry(g.person_id)
                    .and_modify(|b| *b = b.max(s))
                    .or_insert(s);
            }
        }
        let rank = |registered: bool| {
            let mut v: Vec<(i64, f32)> = best
                .iter()
                .filter(|(id, _)| people.get(id).is_some_and(|p| p.registered == registered))
                .map(|(id, s)| (*id, *s))
                .collect();
            v.sort_by(|a, b| b.1.total_cmp(&a.1));
            v
        };
        let registered = rank(true);
        match registered[..] {
            // Never a visitor beside a registered person of the same face:
            // from then on the two would compete for every match.
            [(id, s)] => Identity::Person {
                id,
                registered: true,
                similarity: s,
            },
            [(id, a), (_, b), ..] if a - b >= CLEAR_LEAD => Identity::Person {
                id,
                registered: true,
                similarity: a,
            },
            [_, _, ..] => Identity::Ambiguous,
            [] => match rank(false).first() {
                Some(&(id, similarity)) => Identity::Person {
                    id,
                    registered: false,
                    similarity,
                },
                None => Identity::Stranger,
            },
        }
    }

    /// Merges unregistered visitors whose face matches a registered person's
    /// confirmed samples, and resembles no other registered person more.
    /// Their samples are kept only as far as they could have been learned.
    pub(crate) async fn absorb_visitors(
        &self,
        c: &mut PgConnection,
        person_id: i64,
    ) -> Result<Vec<i64>> {
        let threshold = self.limits.load().match_threshold;
        let rows: Vec<(i64, i64, bool, bool, Vec<u8>, Vec<u8>)> = query_as(
            "SELECT f.id, f.person_id, pe.registered, f.confirmed, f.nonce, f.embedding
             FROM faces f JOIN people pe ON pe.id = f.person_id WHERE f.model = $1",
        )
        .bind(&self.model)
        .fetch_all(&mut *c)
        .await?;
        let cipher = self.cipher()?;
        let mut mine = vec![];
        let mut others = vec![];
        let mut visitors: HashMap<i64, Vec<(i64, Embedding)>> = HashMap::new();
        for (face, person, registered, confirmed, nonce, sealed) in rows {
            let Ok(e) = cipher.open_embedding(Slot::Face(face), &nonce, &sealed) else {
                continue;
            };
            match (person == person_id, registered) {
                (true, _) if confirmed => mine.push(e),
                (true, _) => {}
                (_, true) => others.push(e),
                (_, false) => visitors.entry(person).or_default().push((face, e)),
            }
        }
        let closest = |to: &[Embedding], e: &Embedding| {
            to.iter().map(|m| similarity(m, e)).fold(f32::MIN, f32::max)
        };
        let mut absorbed = vec![];
        for (visitor, samples) in visitors {
            let best = |to: &[Embedding]| {
                samples
                    .iter()
                    .map(|(_, e)| closest(to, e))
                    .fold(f32::MIN, f32::max)
            };
            let s = best(&mine);
            if s < threshold || s <= best(&others) {
                continue;
            }
            let unlike: Vec<i64> = samples
                .iter()
                .filter(|(_, e)| closest(&mine, e) < LEARN_REGISTERED)
                .map(|(id, _)| *id)
                .collect();
            let gone: Vec<FileRef> =
                query_as("DELETE FROM faces WHERE id = ANY($1) RETURNING location_id, crop_path")
                    .bind(unlike)
                    .fetch_all(&mut *c)
                    .await?;
            trash(c, &gone).await?;
            let last_seen = query_scalar("SELECT last_seen_at FROM people WHERE id = $1")
                .bind(visitor)
                .fetch_one(&mut *c)
                .await?;
            move_all(c, visitor, person_id, last_seen).await?;
            absorbed.push(visitor);
        }
        if !absorbed.is_empty() {
            absorbed.sort_unstable();
            self.prune_samples(c, person_id, true, None).await?;
        }
        Ok(absorbed)
    }
}

pub(crate) enum Identity {
    Person {
        id: i64,
        registered: bool,
        similarity: f32,
    },
    /// Several registered people are about equally close.
    Ambiguous,
    Stranger,
}

/// Gives passages, samples, labels and redirections of one person to another
/// and removes the first.
async fn move_all(
    c: &mut PgConnection,
    id: i64,
    into: i64,
    last_seen: Option<DateTime<Utc>>,
) -> Result<()> {
    for q in [
        "UPDATE passages SET person_id = $2 WHERE person_id = $1",
        "UPDATE faces SET person_id = $2 WHERE person_id = $1",
        "INSERT INTO person_labels(person_id, label_id) SELECT $2, label_id FROM person_labels WHERE person_id = $1 ON CONFLICT DO NOTHING",
        "UPDATE person_alias SET new_id = $2 WHERE new_id = $1",
        "INSERT INTO person_alias(old_id, new_id) VALUES ($1,$2)",
    ] {
        query(q).bind(id).bind(into).execute(&mut *c).await?;
    }
    query("UPDATE people SET last_seen_at = greatest(last_seen_at, $2) WHERE id = $1")
        .bind(into)
        .bind(last_seen)
        .execute(&mut *c)
        .await?;
    query("DELETE FROM people WHERE id = $1")
        .bind(id)
        .execute(&mut *c)
        .await?;
    Ok(())
}

/// Removes samples and passages' faces of these people; the images follow
/// after the commit.
pub(crate) async fn erase_biometrics(c: &mut PgConnection, people: &[i64]) -> Result<()> {
    let mut gone: Vec<FileRef> =
        query_as("DELETE FROM faces WHERE person_id = ANY($1) RETURNING location_id, crop_path")
            .bind(people)
            .fetch_all(&mut *c)
            .await?;
    gone.extend(
        query_as::<_, FileRef>(
            "UPDATE passages p SET face_path = NULL, face_nonce = NULL, face_embedding = NULL, face_model = NULL
             FROM (SELECT id, face_path FROM passages WHERE person_id = ANY($1) AND face_path IS NOT NULL FOR UPDATE) old
             WHERE p.id = old.id RETURNING p.location_id, old.face_path",
        )
        .bind(people)
        .fetch_all(&mut *c)
        .await?,
    );
    trash(c, &gone).await
}

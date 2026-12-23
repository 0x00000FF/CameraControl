use crate::{
    Error, FileRef, Label, Result, Store,
    crypto::Slot,
    files,
    labels::labels_of,
    like,
    locations::Location,
    ms, number_in,
    people::{Identity, NEW_VISITOR_QUALITY, erase_biometrics, new_crop_path},
    trash, untrash,
};
use cctv_core::{Direction, FaceSample, Passage};
use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgConnection, Postgres, QueryBuilder, query, query_as, query_scalar};
use std::sync::Arc;

pub(crate) const DIR: &str = "snapshots/passages";

#[derive(Debug, Clone)]
pub struct PersonRef {
    pub id: i64,
    pub name: Option<String>,
    pub temp_no: Option<i64>,
    pub registered: bool,
    pub labels: Vec<Label>,
}

#[derive(Debug, Clone)]
pub struct PassageRow {
    pub id: i64,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub direction: Direction,
    pub person: Option<PersonRef>,
    pub similarity: Option<f32>,
    pub face_quality: Option<f32>,
    pub has_face: bool,
    pub note: String,
}

#[derive(FromRow)]
struct RawPassage {
    id: i64,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    direction: String,
    person_id: Option<i64>,
    person_name: Option<String>,
    temp_no: Option<i64>,
    registered: Option<bool>,
    similarity: Option<f32>,
    face_quality: Option<f32>,
    has_face: bool,
    note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassageKind {
    Registered,
    Unregistered,
    NoFace,
}

#[derive(Debug, Clone, Default)]
pub struct PassageFilter {
    pub from: Option<DateTime<Utc>>,
    pub to: Option<DateTime<Utc>>,
    /// Any of these people.
    pub person_ids: Vec<i64>,
    /// Anyone with any of these labels.
    pub label_ids: Vec<i64>,
    /// Part of a name, label or note.
    pub q: Option<String>,
    pub direction: Option<Direction>,
    pub kind: Option<PassageKind>,
    /// Only passages after this one in newest-first order.
    pub after: Option<(DateTime<Utc>, i64)>,
}

#[derive(Debug, Clone, Default)]
pub struct PassagePatch {
    /// `Some(None)` marks the person as not identified.
    pub person_id: Option<Option<i64>>,
    pub direction: Option<Direction>,
    pub note: Option<String>,
    /// Also add the face to the (registered) person's samples.
    pub learn: bool,
}

#[derive(Debug, Clone, Copy, Default, FromRow)]
pub struct Today {
    pub entered: i64,
    pub left: i64,
    pub unknown: i64,
    pub unregistered: i64,
}

pub(crate) fn direction_str(d: Direction) -> &'static str {
    match d {
        Direction::In => "in",
        Direction::Out => "out",
        Direction::Unknown => "unknown",
    }
}

pub(crate) fn parse_direction(s: &str) -> Direction {
    match s {
        "in" => Direction::In,
        "out" => Direction::Out,
        _ => Direction::Unknown,
    }
}

const PASSAGE: &str = "SELECT p.id, p.started_at, p.ended_at, p.direction, p.person_id, pe.name AS person_name, pe.temp_no,
    pe.registered, p.similarity, p.face_quality, p.face_path IS NOT NULL AS has_face, p.note
    FROM passages p LEFT JOIN people pe ON pe.id = p.person_id WHERE true";

pub(crate) fn push_who(q: &mut QueryBuilder<Postgres>, person_ids: &[i64], label_ids: &[i64]) {
    if !person_ids.is_empty() {
        q.push(" AND p.person_id = ANY(")
            .push_bind(person_ids.to_vec())
            .push(")");
    }
    if !label_ids.is_empty() {
        q.push(" AND p.person_id IN (SELECT person_id FROM person_labels WHERE label_id = ANY(")
            .push_bind(label_ids.to_vec())
            .push("))");
    }
}

impl Store {
    /// Logs a passage. A face vision did not match joins the person it
    /// resembles, or becomes a new unregistered visitor; if it resembles
    /// several registered people alike, the passage names nobody. `run` tells apart equal track ids of
    /// different runs of vision; the same passage is stored only once.
    pub async fn insert_passage(&self, run: i64, p: Arc<Passage>) -> Result<PassageRow> {
        let at = self.active().await?;
        let day = p.started_at.format("%Y/%m/%d");
        let snapshot = (!p.snapshot_jpeg.is_empty())
            .then(files::random_name)
            .transpose()?;
        let snapshot = snapshot.map(|n| format!("{DIR}/{day}/{n}.jpg"));
        let face = match &p.face {
            Some(_) => Some((
                format!("{DIR}/{day}/{}.jpg", files::random_name()?),
                new_crop_path()?,
            )),
            None => None,
        };
        let mut paths: Vec<String> = snapshot.iter().cloned().collect();
        paths.extend(face.iter().flat_map(|(a, b)| [a.clone(), b.clone()]));
        self.announce_files(at.id, &paths).await?;
        let out = self.insert_announced(run, &p, &at, snapshot, face).await;
        // Whatever the transaction did not take is still listed; drop it now.
        // After an unclear commit the list is the truth either way.
        let cleanup = async {
            query("UPDATE trash SET not_before = now() WHERE location_id = $1 AND path = ANY($2)")
                .bind(at.id)
                .bind(&paths)
                .execute(self.db()?)
                .await?;
            self.empty_trash().await
        };
        if let Err(e) = cleanup.await {
            tracing::debug!(error = %e, "unused images stay listed for deletion");
        }
        let id = out?;
        self.passage(id).await
    }

    async fn insert_announced(
        &self,
        run: i64,
        p: &Arc<Passage>,
        at: &Arc<Location>,
        snapshot: Option<String>,
        face: Option<(String, String)>,
    ) -> Result<i64> {
        let (l, src, s, f) = (
            at.clone(),
            p.clone(),
            snapshot.clone(),
            face.as_ref().map(|f| f.0.clone()),
        );
        self.blocking(move |_| {
            if let Some(rel) = s {
                l.dir.write(&rel, &src.snapshot_jpeg, true)?;
            }
            if let (Some(rel), Some(face)) = (f, &src.face) {
                l.dir.write(&rel, &face.crop_jpeg, true)?;
            }
            Ok(())
        })
        .await?;

        let mut pt = self.people_tx().await?;
        let c = &mut *pt.tx;
        let track_no = p.track_id as i64;
        let known: Option<i64> =
            query_scalar("SELECT id FROM passages WHERE run = $1 AND track_no = $2")
                .bind(run)
                .bind(track_no)
                .fetch_optional(&mut *c)
                .await?;
        if let Some(id) = known {
            return Ok(id);
        }

        let started = ms(p.started_at);
        let ended = ms(p.ended_at).max(started);
        // Vision may have matched someone merged, deleted or expired since.
        let mut person: Option<(i64, bool)> = match p.person_id {
            Some(id) => {
                query_as(
                    "SELECT id, registered FROM people WHERE erased_at IS NULL
                     AND id = coalesce((SELECT new_id FROM person_alias WHERE old_id = $1), $1) FOR UPDATE",
                )
                .bind(id)
                .fetch_optional(&mut *c)
                .await?
            }
            None => None,
        };
        let by_vision = person.is_some();
        let mut similarity = person.and(p.similarity);
        if let (None, Some(f)) = (person, &p.face) {
            person = match self.0.identify(&f.embedding) {
                // Vision voted over the whole track and named nobody: one face
                // here must not overrule that with a registered person's name.
                // Only visitors are grouped; anything else waits for an operator.
                Identity::Person {
                    id,
                    registered: false,
                    similarity: s,
                } => {
                    similarity = Some(s);
                    Some((id, false))
                }
                Identity::Person {
                    registered: true, ..
                }
                | Identity::Ambiguous => None,
                Identity::Stranger if f.quality < NEW_VISITOR_QUALITY => None,
                Identity::Stranger => {
                    let id = query_scalar(
                        "INSERT INTO people(temp_no, registered, created_at) VALUES (nextval('temp_no'), false, $1) RETURNING id",
                    )
                    .bind(started)
                    .fetch_one(&mut *c)
                    .await?;
                    Some((id, false))
                }
            };
        }

        let id: i64 = query_scalar("SELECT nextval(pg_get_serial_sequence('passages', 'id'))")
            .fetch_one(&mut *c)
            .await?;
        let sealed = p
            .face
            .as_ref()
            .map(|f| {
                self.0
                    .cipher()?
                    .seal_embedding(Slot::Passage(id), &f.embedding)
                    .map_err(Error::from)
            })
            .transpose()?;
        let (nonce, sealed) = sealed.unzip();
        query(
            "INSERT INTO passages(id, run, track_no, started_at, ended_at, direction, person_id, similarity, face_quality,
                                  location_id, face_path, face_nonce, face_embedding, snapshot_path, face_model)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
        )
        .bind(id)
        .bind(run)
        .bind(track_no)
        .bind(started)
        .bind(ended)
        .bind(direction_str(p.direction))
        .bind(person.map(|p| p.0))
        .bind(similarity)
        .bind(p.face.as_ref().map(|f| f.quality))
        .bind(at.id)
        .bind(face.as_ref().map(|f| &f.0))
        .bind(nonce)
        .bind(sealed)
        .bind(&snapshot)
        .bind(p.face.as_ref().map(|_| &self.0.model))
        .execute(&mut *c)
        .await?;
        if !p.joined_track_ids.is_empty() {
            let joined: Vec<i64> = p.joined_track_ids.iter().map(|t| *t as i64).collect();
            query(
                "INSERT INTO passage_tracks(run, track_no, passage_id)
                 SELECT $1, t, $3 FROM unnest($2::bigint[]) t ON CONFLICT DO NOTHING",
            )
            .bind(run)
            .bind(joined)
            .bind(id)
            .execute(&mut *c)
            .await?;
        }
        let mut used: Vec<String> = snapshot.into_iter().collect();
        used.extend(face.iter().map(|f| f.0.clone()));
        untrash(c, at.id, &used).await?;

        if let Some((person_id, registered)) = person {
            query("UPDATE people SET last_seen_at = greatest(last_seen_at, $2) WHERE id = $1")
                .bind(person_id)
                .bind(ended)
                .execute(&mut *c)
                .await?;
            // A registered person learns only from what vision was sure of.
            if let (Some(f), Some((_, crop))) = (&p.face, face)
                && (by_vision || !registered)
            {
                self.learn_from_passage(c, person_id, registered, id, f, (at, crop))
                    .await?;
            }
        }
        pt.commit().await?;
        Ok(id)
    }

    /// Newest first.
    pub async fn passages(&self, f: &PassageFilter, limit: i64) -> Result<Vec<PassageRow>> {
        let mut q = QueryBuilder::<Postgres>::new(PASSAGE);
        if let Some(t) = f.from {
            q.push(" AND p.started_at >= ").push_bind(t);
        }
        if let Some(t) = f.to {
            q.push(" AND p.started_at < ").push_bind(t);
        }
        push_who(&mut q, &f.person_ids, &f.label_ids);
        if let Some(d) = f.direction {
            q.push(" AND p.direction = ").push_bind(direction_str(d));
        }
        match f.kind {
            Some(PassageKind::Registered) => {
                q.push(" AND pe.registered");
            }
            Some(PassageKind::Unregistered) => {
                q.push(" AND NOT pe.registered");
            }
            Some(PassageKind::NoFace) => {
                q.push(" AND p.person_id IS NULL AND p.face_quality IS NULL");
            }
            None => {}
        }
        if let Some(s) = f.q.as_deref().filter(|s| !s.is_empty()) {
            let no = number_in(s);
            let s = like(s);
            q.push(" AND (pe.temp_no = ").push_bind(no);
            q.push(" OR p.note ILIKE ")
                .push_bind(s.clone())
                .push(" OR pe.name ILIKE ")
                .push_bind(s.clone());
            q.push(
                " OR p.person_id IN (SELECT pl.person_id FROM person_labels pl JOIN labels l ON l.id = pl.label_id
                                     WHERE l.name ILIKE ",
            )
            .push_bind(s)
            .push("))");
        }
        if let Some((t, id)) = f.after {
            q.push(" AND (p.started_at, p.id) < (")
                .push_bind(t)
                .push(", ")
                .push_bind(id)
                .push(")");
        }
        q.push(" ORDER BY p.started_at DESC, p.id DESC LIMIT ")
            .push_bind(limit);
        let mut c = self.db()?.acquire().await?;
        load(&mut c, q).await
    }

    pub async fn passage(&self, id: i64) -> Result<PassageRow> {
        let mut q = QueryBuilder::<Postgres>::new(PASSAGE);
        q.push(" AND p.id = ").push_bind(id);
        let mut c = self.db()?.acquire().await?;
        load(&mut c, q).await?.pop().ok_or(Error::NotFound)
    }

    /// Also returns unregistered visitors found to be the same person as the
    /// one who learned the face.
    pub async fn update_passage(
        &self,
        id: i64,
        patch: PassagePatch,
    ) -> Result<(PassageRow, Vec<i64>)> {
        // Needed only for `learn`, but files are announced outside the change.
        let crop = if patch.learn {
            let (at, crop) = (self.active().await?, new_crop_path()?);
            self.announce_files(at.id, std::slice::from_ref(&crop))
                .await?;
            Some((at, crop))
        } else {
            None
        };
        let mut pt = self.people_tx().await?;
        let c = &mut *pt.tx;
        let (old, location, face_path): (Option<i64>, Option<i64>, Option<String>) = query_as(
            "SELECT person_id, location_id, face_path FROM passages WHERE id = $1 FOR UPDATE",
        )
        .bind(id)
        .fetch_one(&mut *c)
        .await?;
        query("UPDATE passages SET direction = coalesce($2, direction), note = coalesce($3, note) WHERE id = $1")
            .bind(id)
            .bind(patch.direction.map(direction_str))
            .bind(patch.note)
            .execute(&mut *c)
            .await?;
        let new = patch.person_id.unwrap_or(old);
        if new != old {
            if let Some(p) = new {
                let seen = query(
                    "UPDATE people SET last_seen_at = greatest(last_seen_at, (SELECT ended_at FROM passages WHERE id = $2))
                     WHERE id = $1 AND erased_at IS NULL",
                )
                .bind(p)
                .bind(id)
                .execute(&mut *c)
                .await?;
                if seen.rows_affected() == 0 {
                    return Err(Error::Conflict("unknown_person"));
                }
            }
            // A corrected match has no similarity.
            query("UPDATE passages SET person_id = $2, similarity = NULL WHERE id = $1")
                .bind(id)
                .bind(new)
                .execute(&mut *c)
                .await?;
            forget_passage(c, id, old).await?;
            if new.is_none() {
                // Nobody it could belong to, so no reason to keep it.
                query(
                    "UPDATE passages SET face_path = NULL, face_nonce = NULL, face_embedding = NULL, face_model = NULL, face_quality = NULL
                     WHERE id = $1",
                )
                .bind(id)
                .execute(&mut *c)
                .await?;
                trash(c, location.zip(face_path).as_slice()).await?;
            }
        }
        let absorbed = match crop {
            Some(crop) => self.learn_confirmed(c, id, crop).await?,
            None => vec![],
        };
        pt.commit().await?;
        Ok((self.passage(id).await?, absorbed))
    }

    /// Adds the passage's face to its registered person's samples.
    async fn learn_confirmed(
        &self,
        c: &mut PgConnection,
        id: i64,
        (at, crop): (Arc<Location>, String),
    ) -> Result<Vec<i64>> {
        type Row = (
            Option<i64>,
            Option<bool>,
            Option<i64>,
            Option<String>,
            Option<Vec<u8>>,
            Option<Vec<u8>>,
            Option<f32>,
            Option<String>,
        );
        let (person, registered, location, path, nonce, sealed, quality, model): Row = query_as(
            "SELECT p.person_id, pe.registered, p.location_id, p.face_path, p.face_nonce, p.face_embedding, p.face_quality, p.face_model
             FROM passages p LEFT JOIN people pe ON pe.id = p.person_id WHERE p.id = $1",
        )
        .bind(id)
        .fetch_one(&mut *c)
        .await?;
        let (Some(person), Some(true)) = (person, registered) else {
            return Err(Error::Conflict("not_registered"));
        };
        let (Some(path), Some(nonce), Some(sealed)) = (path, nonce, sealed) else {
            return Err(Error::Conflict("no_face"));
        };
        if model.as_ref() != Some(&self.0.model) {
            return Err(Error::Conflict("old_face_model"));
        }
        let had =
            query("UPDATE faces SET confirmed = true WHERE passage_id = $1 AND person_id = $2")
                .bind(id)
                .bind(person)
                .execute(&mut *c)
                .await?;
        if had.rows_affected() > 0 {
            return self.0.absorb_visitors(c, person).await;
        }
        let face = FaceSample {
            embedding: self
                .0
                .cipher()?
                .open_embedding(Slot::Passage(id), &nonce, &sealed)?,
            quality: quality.unwrap_or(0.0),
            crop_jpeg: self.file(location.zip(Some(path))).await?,
        };
        let row = self
            .insert_sample(c, person, true, Some(id), &face, (&at, crop))
            .await?;
        self.0.prune_samples(c, person, true, Some(row.id)).await?;
        self.0.absorb_visitors(c, person).await
    }

    pub async fn delete_passage(&self, id: i64) -> Result<()> {
        let mut pt = self.people_tx().await?;
        let c = &mut *pt.tx;
        let person: Option<i64> =
            query_scalar("SELECT person_id FROM passages WHERE id = $1 FOR UPDATE")
                .bind(id)
                .fetch_one(&mut *c)
                .await?;
        let gone: Vec<FileRef> = query_as("DELETE FROM faces WHERE passage_id = $1 AND NOT confirmed RETURNING location_id, crop_path")
            .bind(id)
            .fetch_all(&mut *c)
            .await?;
        trash(c, &gone).await?;
        let (location, face, snapshot): (Option<i64>, Option<String>, Option<String>) = query_as(
            "DELETE FROM passages WHERE id = $1 RETURNING location_id, face_path, snapshot_path",
        )
        .bind(id)
        .fetch_one(&mut *c)
        .await?;
        trash(
            c,
            &face
                .into_iter()
                .chain(snapshot)
                .filter_map(|p| Some((location?, p)))
                .collect::<Vec<_>>(),
        )
        .await?;
        drop_if_unused(c, person).await?;
        pt.commit().await
    }

    pub async fn passage_face(&self, id: i64) -> Result<Vec<u8>> {
        let (location, path): (Option<i64>, Option<String>) =
            query_as("SELECT location_id, face_path FROM passages WHERE id = $1")
                .bind(id)
                .fetch_one(self.db()?)
                .await?;
        self.file(location.zip(path)).await
    }

    pub async fn passage_snapshot(&self, id: i64) -> Result<Vec<u8>> {
        let (location, path): (Option<i64>, Option<String>) =
            query_as("SELECT location_id, snapshot_path FROM passages WHERE id = $1")
                .bind(id)
                .fetch_one(self.db()?)
                .await?;
        self.file(location.zip(path)).await
    }

    pub async fn today(&self, since: DateTime<Utc>) -> Result<Today> {
        Ok(query_as(
            "SELECT count(*) FILTER (WHERE direction = 'in') AS entered,
                    count(*) FILTER (WHERE direction = 'out') AS \"left\",
                    count(*) FILTER (WHERE direction = 'unknown') AS unknown,
                    count(*) FILTER (WHERE NOT pe.registered) AS unregistered
             FROM passages p LEFT JOIN people pe ON pe.id = p.person_id WHERE p.started_at >= $1",
        )
        .bind(since)
        .fetch_one(self.db()?)
        .await?)
    }
}

/// Takes back what a person learned from a passage that was not theirs.
async fn forget_passage(c: &mut PgConnection, passage: i64, person: Option<i64>) -> Result<()> {
    let Some(p) = person else { return Ok(()) };
    let gone: Vec<FileRef> = query_as("DELETE FROM faces WHERE passage_id = $1 AND person_id = $2 RETURNING location_id, crop_path")
        .bind(passage)
        .bind(p)
        .fetch_all(&mut *c)
        .await?;
    trash(c, &gone).await?;
    drop_if_unused(c, person).await
}

/// An unregistered visitor exists only through passages.
async fn drop_if_unused(c: &mut PgConnection, person: Option<i64>) -> Result<()> {
    let unused: Option<i64> = query_scalar(
        "SELECT id FROM people WHERE id = $1 AND NOT registered AND NOT EXISTS (SELECT 1 FROM passages WHERE person_id = $1)",
    )
    .bind(person)
    .fetch_optional(&mut *c)
    .await?;
    if let Some(id) = unused {
        erase_biometrics(c, &[id]).await?;
        query("DELETE FROM people WHERE id = $1")
            .bind(id)
            .execute(c)
            .await?;
    }
    Ok(())
}

async fn load(c: &mut PgConnection, mut q: QueryBuilder<Postgres>) -> Result<Vec<PassageRow>> {
    let rows: Vec<RawPassage> = q.build_query_as().fetch_all(&mut *c).await?;
    let mut ids: Vec<i64> = rows.iter().filter_map(|r| r.person_id).collect();
    ids.sort_unstable();
    ids.dedup();
    let labels = labels_of(c, &ids).await?;
    Ok(rows
        .into_iter()
        .map(|r| PassageRow {
            id: r.id,
            started_at: r.started_at,
            ended_at: r.ended_at,
            direction: parse_direction(&r.direction),
            person: r.person_id.map(|id| PersonRef {
                id,
                name: r.person_name,
                temp_no: r.temp_no,
                registered: r.registered.unwrap_or(false),
                labels: labels.get(&id).cloned().unwrap_or_default(),
            }),
            similarity: r.similarity,
            face_quality: r.face_quality,
            has_face: r.has_face,
            note: r.note,
        })
        .collect())
}

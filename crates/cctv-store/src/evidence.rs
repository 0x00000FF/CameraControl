//! Digests of recordings and the queue of external timestamps.
use crate::{Error, Result, Store, ms};
use cctv_core::config::{Settings, TimestampService};
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{FromRow, PgConnection, query, query_as, query_scalar, types::Json};
use std::path::PathBuf;

pub type Sha256 = [u8; 32];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Integrity {
    Ok,
    Mismatch,
    Missing,
    /// Known digest, not compared with the file since it came (back).
    Unchecked,
}
impl Integrity {
    pub(crate) fn parse(s: &str) -> Self {
        match s {
            "ok" => Self::Ok,
            "mismatch" => Self::Mismatch,
            "missing" => Self::Missing,
            _ => Self::Unchecked,
        }
    }
}

/// A recording as its digest remembers it.
#[derive(Debug, Clone)]
pub struct Evidence {
    pub id: i64,
    /// None when the footage is gone.
    pub recording_id: Option<i64>,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub bytes: i64,
    pub had_motion: bool,
    pub sha256: Sha256,
    pub integrity: Integrity,
}

#[derive(FromRow)]
struct RawEvidence {
    id: i64,
    recording_id: Option<i64>,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    bytes: i64,
    had_motion: bool,
    sha256: Vec<u8>,
    state: String,
}
impl TryFrom<RawEvidence> for Evidence {
    type Error = Error;
    fn try_from(r: RawEvidence) -> Result<Self> {
        Ok(Self {
            id: r.id,
            recording_id: r.recording_id,
            started_at: r.started_at,
            ended_at: r.ended_at,
            bytes: r.bytes,
            had_motion: r.had_motion,
            sha256: digest(r.sha256)?,
            integrity: Integrity::parse(&r.state),
        })
    }
}

fn digest(v: Vec<u8>) -> Result<Sha256> {
    v.try_into()
        .map_err(|_| Error::Internal(anyhow::anyhow!("damaged digest")))
}

const EVIDENCE: &str = "SELECT e.id, r.id AS recording_id, e.started_at, e.ended_at, e.bytes, e.had_motion, e.sha256, e.state
    FROM evidence e LEFT JOIN recordings r ON r.location_id = e.location_id AND r.path = e.path";

#[derive(Debug, Clone)]
pub struct ToHash {
    pub recording_id: i64,
    pub file: PathBuf,
    /// Hashed before; this is a check.
    pub again: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hashed {
    /// The first digest of this recording.
    New,
    Same,
    /// The file is not what it was. The stored digest stays.
    Mismatch(Sha256),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StampState {
    Queued,
    Pending,
    Confirmed,
    Failed,
}
impl StampState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Pending => "pending",
            Self::Confirmed => "confirmed",
            Self::Failed => "failed",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "pending" => Self::Pending,
            "confirmed" => Self::Confirmed,
            "failed" => Self::Failed,
            _ => Self::Queued,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Stamp {
    pub evidence_id: i64,
    pub service: TimestampService,
    pub state: StampState,
    /// As cctv-attest serialises it.
    pub proof: Option<Value>,
    pub time: Option<DateTime<Utc>>,
    pub bitcoin_block: Option<i64>,
    /// `{code, params, message}`.
    pub error: Option<Value>,
}

#[derive(FromRow)]
struct RawStamp {
    evidence_id: i64,
    service: Json<TimestampService>,
    status: String,
    proof: Option<Value>,
    attested_at: Option<DateTime<Utc>>,
    bitcoin_block: Option<i64>,
    error: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct StampJob {
    pub stamp: Stamp,
    pub sha256: Sha256,
    /// Requests made since it was queued, or since the proof is pending.
    pub tries: i32,
    pub queued_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, FromRow)]
pub struct IntegrityCheck {
    pub total: i64,
    pub unchecked: i64,
    pub mismatched: i64,
    pub missing: i64,
}

fn enabled(s: &Settings) -> Vec<&TimestampService> {
    s.timestamping
        .services
        .iter()
        .filter(|x| s.timestamping.enabled && x.enabled)
        .collect()
}

/// Takes new settings into account: requests to services no longer wanted
/// are dropped, unless they have delivered already.
pub(crate) async fn apply_settings(c: &mut PgConnection, s: &Settings) -> Result<()> {
    query(
        "UPDATE settings SET stamping_since = CASE WHEN $1 THEN coalesce(stamping_since, now()) END",
    )
    .bind(s.timestamping.enabled)
    .execute(&mut *c)
    .await?;
    let wanted = enabled(s);
    let ids: Vec<&str> = wanted.iter().map(|x| x.id.as_str()).collect();
    query("DELETE FROM stamps WHERE proof IS NULL AND service_id <> ALL($1)")
        .bind(ids)
        .execute(&mut *c)
        .await?;
    for x in wanted {
        query("UPDATE stamps SET service = $2 WHERE proof IS NULL AND service_id = $1 AND service <> $2")
            .bind(&x.id)
            .bind(Json(without_login(x)))
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}

/// As kept with every recording: the login stays in the settings alone.
fn without_login(x: &TimestampService) -> TimestampService {
    TimestampService {
        auth: None,
        ..x.clone()
    }
}

async fn enqueue(c: &mut PgConnection, evidence_id: i64, s: &Settings) -> Result<u64> {
    let mut n = 0;
    for x in enabled(s) {
        n += query(
            "INSERT INTO stamps(evidence_id, service_id, service, status, queued_at, next_at)
             VALUES ($1,$2,$3,'queued',now(),now())
             ON CONFLICT (evidence_id, service_id) DO UPDATE SET service = excluded.service, status = 'queued', error = NULL,
                 tries = 0, queued_at = now(), next_at = now()
             WHERE stamps.proof IS NULL",
        )
        .bind(evidence_id)
        .bind(&x.id)
        .bind(Json(without_login(x)))
        .execute(&mut *c)
        .await?
        .rows_affected();
    }
    Ok(n)
}

impl Store {
    /// Recordings on mounted disks whose digest is missing or to be checked:
    /// new ones first, latest first. `skip` are recordings that failed.
    pub async fn to_hash(&self, skip: &[i64], limit: i64) -> Result<Vec<ToHash>> {
        let present = self.present().await?;
        let ids: Vec<i64> = present.iter().map(|l| l.id).collect();
        let rows: Vec<(i64, i64, String, bool)> = query_as(
            "SELECT r.id, r.location_id, r.path, e.id IS NOT NULL FROM recordings r
             LEFT JOIN evidence e ON e.location_id = r.location_id AND e.path = r.path
             WHERE (e.id IS NULL OR e.state = 'unchecked') AND r.location_id = ANY($1) AND r.id <> ALL($2)
             ORDER BY e.id IS NOT NULL, r.started_at DESC LIMIT $3",
        )
        .bind(ids)
        .bind(skip)
        .bind(limit)
        .fetch_all(self.db()?)
        .await?;
        let mut out = vec![];
        for (recording_id, location, path, again) in rows {
            if let Some(l) = present.iter().find(|l| l.id == location) {
                out.push(ToHash {
                    recording_id,
                    file: l.dir.root().join(path),
                    again,
                });
            }
        }
        Ok(out)
    }

    /// Stores the digest of a recording and queues its timestamps, or, if it
    /// has one, compares.
    pub async fn put_digest(&self, recording_id: i64, sha256: &Sha256) -> Result<Hashed> {
        let mut tx = self.db()?.begin().await?;
        // Holds off retention, so that a digest is never without origin.
        query("SELECT 1 FROM recordings WHERE id = $1 FOR UPDATE")
            .bind(recording_id)
            .fetch_one(&mut *tx)
            .await?;
        let new: Option<(i64, DateTime<Utc>)> = query_as(
            "INSERT INTO evidence(location_id, path, sha256, started_at, ended_at, bytes, had_motion, state, checked_at)
             SELECT location_id, path, $2, started_at, ended_at, bytes, had_motion, 'ok', now() FROM recordings WHERE id = $1
             ON CONFLICT DO NOTHING RETURNING id, ended_at",
        )
        .bind(recording_id)
        .bind(&sha256[..])
        .fetch_optional(&mut *tx)
        .await?;
        let result = match new {
            Some((id, ended)) => {
                let s: Option<(Json<Settings>, Option<DateTime<Utc>>)> =
                    query_as("SELECT value, stamping_since FROM settings")
                        .fetch_optional(&mut *tx)
                        .await?;
                if let Some((s, Some(since))) = s
                    && ended >= since
                {
                    enqueue(&mut tx, id, &s).await?;
                }
                Hashed::New
            }
            None => {
                let known: Vec<u8> = query_scalar(
                    "UPDATE evidence e SET state = CASE WHEN sha256 = $2 THEN 'ok' ELSE 'mismatch' END, checked_at = now()
                     FROM recordings r WHERE r.id = $1 AND r.location_id = e.location_id AND r.path = e.path
                     RETURNING e.sha256",
                )
                .bind(recording_id)
                .bind(&sha256[..])
                .fetch_one(&mut *tx)
                .await?;
                let known = digest(known)?;
                if known == *sha256 {
                    Hashed::Same
                } else {
                    Hashed::Mismatch(known)
                }
            }
        };
        tx.commit().await?;
        Ok(result)
    }

    pub async fn evidence(&self, recording_id: i64) -> Result<Option<Evidence>> {
        let row: Option<RawEvidence> =
            query_as(sqlx::AssertSqlSafe(format!("{EVIDENCE} WHERE r.id = $1")))
                .bind(recording_id)
                .fetch_optional(self.db()?)
                .await?;
        row.map(TryInto::try_into).transpose()
    }

    pub async fn find_digest(&self, sha256: &Sha256) -> Result<Evidence> {
        let row: RawEvidence = query_as(sqlx::AssertSqlSafe(format!(
            "{EVIDENCE} WHERE e.sha256 = $1 ORDER BY e.id LIMIT 1"
        )))
        .bind(&sha256[..])
        .fetch_one(self.db()?)
        .await?;
        row.try_into()
    }

    /// Oldest request first.
    pub async fn stamps(&self, evidence_ids: &[i64]) -> Result<Vec<Stamp>> {
        let rows: Vec<RawStamp> = query_as(
            "SELECT evidence_id, service, status, proof, attested_at, bitcoin_block, error FROM stamps
             WHERE evidence_id = ANY($1) ORDER BY evidence_id, queued_at, service_id",
        )
        .bind(evidence_ids)
        .fetch_all(self.db()?)
        .await?;
        Ok(rows.into_iter().map(stamp).collect())
    }

    /// Queues again all enabled services that have not delivered a proof.
    pub async fn restamp(&self, recording_id: i64) -> Result<u64> {
        let e = self
            .evidence(recording_id)
            .await?
            .ok_or(Error::Conflict("not_hashed_yet"))?;
        let (s, _) = self.settings().await?;
        if enabled(&s).is_empty() {
            return Err(Error::Conflict("timestamping_off"));
        }
        let mut tx = self.db()?.begin().await?;
        let n = enqueue(&mut tx, e.id, &s).await?;
        tx.commit().await?;
        Ok(n)
    }

    /// The next request to make, leaving out some services. Its service holds
    /// the login, unlike those of `stamps`.
    pub async fn due_stamp(&self, now: DateTime<Utc>, not: &[String]) -> Result<Option<StampJob>> {
        let row: Option<(i64, Vec<u8>, i32, DateTime<Utc>, String)> = query_as(
            "SELECT s.evidence_id, e.sha256, s.tries, s.queued_at, s.service_id
             FROM stamps s JOIN evidence e ON e.id = s.evidence_id
             WHERE s.next_at <= $1 AND s.service_id <> ALL($2) ORDER BY s.next_at LIMIT 1",
        )
        .bind(now)
        .bind(not)
        .fetch_optional(self.db()?)
        .await?;
        let Some((id, sha256, tries, queued_at, service)) = row else {
            return Ok(None);
        };
        let mut stamp = self
            .stamps(&[id])
            .await?
            .into_iter()
            .find(|s| s.service.id == service)
            .ok_or(Error::NotFound)?;
        if stamp.proof.is_none() {
            // With its login. Address and login come from the same version of
            // the settings, so that no login goes to a former address.
            let (now, _) = self.settings().await?;
            let now = now.timestamping.services;
            if let Some(x) = now.into_iter().find(|x| x.id == service) {
                stamp.service = x;
            }
        }
        Ok(Some(StampJob {
            stamp,
            sha256: digest(sha256)?,
            tries,
            queued_at,
        }))
    }

    /// Stores the outcome of a request. `next_at` is when to ask again.
    pub async fn save_stamp(
        &self,
        s: &Stamp,
        tries: i32,
        next_at: Option<DateTime<Utc>>,
    ) -> Result<()> {
        // Never replaces a proof by none.
        query(
            "UPDATE stamps SET status = $3, proof = coalesce($4, proof), attested_at = $5, bitcoin_block = $6, error = $7,
                 tries = $8, next_at = $9 WHERE evidence_id = $1 AND service_id = $2",
        )
        .bind(s.evidence_id)
        .bind(&s.service.id)
        .bind(s.state.as_str())
        .bind(&s.proof)
        .bind(s.time.map(ms))
        .bind(s.bitcoin_block)
        .bind(&s.error)
        .bind(tries)
        .bind(next_at)
        .execute(self.db()?)
        .await?;
        Ok(())
    }

    /// Has every recording with a digest read again. Returns how many.
    pub async fn start_integrity_check(&self) -> Result<u64> {
        Ok(query(
            "UPDATE evidence e SET state = 'unchecked' FROM recordings r
             WHERE r.location_id = e.location_id AND r.path = e.path",
        )
        .execute(self.db()?)
        .await?
        .rows_affected())
    }

    pub async fn integrity_check(&self) -> Result<IntegrityCheck> {
        Ok(query_as(
            "SELECT count(*) FILTER (WHERE r.id IS NOT NULL OR e.state = 'missing') AS total,
                    count(*) FILTER (WHERE r.id IS NOT NULL AND e.state = 'unchecked') AS unchecked,
                    count(*) FILTER (WHERE r.id IS NOT NULL AND e.state = 'mismatch') AS mismatched,
                    count(*) FILTER (WHERE e.state = 'missing') AS missing
             FROM evidence e LEFT JOIN recordings r ON r.location_id = e.location_id AND r.path = e.path",
        )
        .fetch_one(self.db()?)
        .await?)
    }
}

fn stamp(r: RawStamp) -> Stamp {
    Stamp {
        evidence_id: r.evidence_id,
        service: r.service.0,
        state: StampState::parse(&r.status),
        proof: r.proof,
        time: r.attested_at,
        bitcoin_block: r.bitcoin_block,
        error: r.error,
    }
}

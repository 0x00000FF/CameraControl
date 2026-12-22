//! Pause of everything that deletes by itself, except the expiry of
//! unregistered visitors' faces. Kept in `meta`, which every
//! version of the schema has, so that restoring a backup can set it in the
//! same transaction that brings the data.
use crate::{Error, Result, Store};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, query, query_as, query_scalar};

/// Held shared by each transaction that deletes what a pause protects, exclusively when a pause
/// begins: once that has committed, no deletion is under way any more.
const LOCK: i64 = 0x6363_7476;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldReason {
    /// Old footage met a new system.
    Reinstalled,
    Manual,
}
impl HoldReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reinstalled => "reinstalled",
            Self::Manual => "manual",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hold {
    pub reason: HoldReason,
    pub since: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, FromRow)]
pub struct WouldDelete {
    pub recordings: i64,
    pub passages: i64,
    pub bytes: i64,
    pub oldest_at: Option<DateTime<Utc>>,
}

/// The value stored under `retention_hold`.
pub(crate) fn hold_value(reason: HoldReason) -> String {
    json!({"reason": reason.as_str(), "since": Utc::now()}).to_string()
}

async fn read(c: &mut PgConnection) -> Result<Option<Hold>> {
    let v: Option<Vec<u8>> = query_scalar("SELECT value FROM meta WHERE key = 'retention_hold'")
        .fetch_optional(c)
        .await?;
    Ok(v.map(|v| {
        // Whatever it says, it is a hold.
        let v: Value = serde_json::from_slice(&v).unwrap_or_default();
        Hold {
            reason: if v["reason"] == "manual" {
                HoldReason::Manual
            } else {
                HoldReason::Reinstalled
            },
            since: v["since"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .unwrap_or(DateTime::UNIX_EPOCH),
        }
    }))
}

/// Whether this transaction may delete. If so, no pause begins before it ends.
pub(crate) async fn may_delete(c: &mut PgConnection) -> Result<bool> {
    query("SELECT pg_advisory_xact_lock_shared($1)")
        .bind(LOCK)
        .execute(&mut *c)
        .await?;
    Ok(read(c).await?.is_none())
}

/// A manual pause does not replace one after a reinstall.
pub(crate) async fn set_hold(c: &mut PgConnection, reason: HoldReason) -> Result<()> {
    query("SELECT pg_advisory_xact_lock($1)")
        .bind(LOCK)
        .execute(&mut *c)
        .await?;
    if read(&mut *c)
        .await?
        .is_some_and(|h| h.reason == HoldReason::Reinstalled || h.reason == reason)
    {
        return Ok(());
    }
    query(
        "INSERT INTO meta(key, value) VALUES ('retention_hold', $1) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
    )
    .bind(hold_value(reason).into_bytes())
    .execute(c)
    .await?;
    Ok(())
}

impl Store {
    pub async fn hold(&self) -> Result<Option<Hold>> {
        read(&mut *self.db()?.acquire().await?).await
    }

    /// When this returns, nothing is deleted any more but what users delete and
    /// the faces of unregistered visitors whose time is up.
    pub async fn pause_retention(&self) -> Result<()> {
        let mut tx = self.db()?.begin().await?;
        set_hold(&mut tx, HoldReason::Manual).await?;
        Ok(tx.commit().await?)
    }

    pub async fn resume_retention(&self) -> Result<()> {
        let mut tx = self.db()?.begin().await?;
        query("SELECT pg_advisory_xact_lock($1)")
            .bind(LOCK)
            .execute(&mut *tx)
            .await?;
        query("DELETE FROM meta WHERE key = 'retention_hold'")
            .execute(&mut *tx)
            .await?;
        // Set aside by `adopt`.
        query("UPDATE trash SET not_before = now() WHERE not_before = 'infinity'")
            .execute(&mut *tx)
            .await?;
        Ok(tx.commit().await?)
    }

    /// What the next upkeep would take, by age and, on the disk in use, for
    /// free space.
    pub async fn would_delete(&self, now: DateTime<Utc>) -> Result<WouldDelete> {
        let (retention, min_free) = {
            let l = self.0.limits.load();
            (l.retention, l.min_free)
        };
        let cutoff = now - retention.max(Duration::zero());
        let (location, need) = match (self.active().await, self.disk().await) {
            (Ok(l), Ok(d)) => (
                l.id,
                crate::retention::wanted_free(min_free, d.total).saturating_sub(d.free),
            ),
            (Err(Error::StorageUnavailable(_)), _) | (_, Err(Error::StorageUnavailable(_))) => {
                (0, 0)
            }
            (Err(e), _) | (_, Err(e)) => return Err(e),
        };
        Ok(query_as(
            "WITH r AS (
               SELECT started_at, bytes FROM (
                 SELECT started_at, ended_at, bytes, location_id,
                        sum(bytes) OVER (PARTITION BY location_id ORDER BY started_at, id) - bytes AS before
                 FROM recordings) x
               WHERE ended_at < $1 OR (location_id = $2 AND before < $3)),
             p AS (SELECT started_at FROM passages
                   WHERE started_at < $1 AND (snapshot_path IS NOT NULL OR face_path IS NOT NULL))
             SELECT (SELECT count(*) FROM r) AS recordings, (SELECT count(*) FROM p) AS passages,
                    (SELECT coalesce(sum(bytes), 0) FROM r)::bigint AS bytes,
                    least((SELECT min(started_at) FROM r), (SELECT min(started_at) FROM p)) AS oldest_at",
        )
        .bind(cutoff)
        .bind(location)
        .bind(i64::try_from(need).unwrap_or(i64::MAX))
        .fetch_one(self.db()?)
        .await?)
    }
}

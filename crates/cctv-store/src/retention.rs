use crate::{
    FileRef, Result, Store, files,
    hold::may_delete,
    locations::Location,
    people::erase_biometrics,
    timeline::{delete_hour, hour_floor, preview_hours},
    trash,
};
use chrono::{DateTime, Duration, Utc};
use sqlx::{query, query_as, query_scalar};
use std::{
    collections::{BTreeMap, HashMap},
    os::unix::fs::MetadataExt,
    sync::Arc,
};

const BATCH: i64 = 200;

/// Settings are checked against the disk in use. On a smaller one left from
/// before a move, the same limit could never be met and would delete
/// everything.
pub(crate) fn wanted_free(min_free: u64, total: u64) -> u64 {
    if min_free < total {
        min_free
    } else {
        total / 10
    }
}

impl Store {
    /// Erases the biometrics of unregistered visitors not seen for the
    /// configured time. Their passages stay. A promise to these people, so no
    /// pause of deletion holds it up. Returns how many it erased.
    pub async fn erase_expired(&self, now: DateTime<Utc>) -> Result<usize> {
        let mut p = self.people_tx().await?;
        let ids: Vec<i64> = query_scalar(
            "UPDATE people SET erased_at = $1
             WHERE NOT registered AND erased_at IS NULL AND coalesce(last_seen_at, created_at) <= $2 RETURNING id",
        )
        .bind(now)
        .bind(now - self.0.limits.load().unknown_ttl)
        .fetch_all(&mut *p.tx)
        .await?;
        erase_biometrics(&mut p.tx, &ids).await?;
        let unnamed: Vec<FileRef> = query_as(
            "UPDATE passages p SET face_path = NULL, face_nonce = NULL, face_embedding = NULL, face_model = NULL
             FROM (SELECT id, face_path FROM passages
                   WHERE person_id IS NULL AND face_path IS NOT NULL AND ended_at <= $1 FOR UPDATE) old
             WHERE p.id = old.id RETURNING p.location_id, old.face_path",
        )
        .bind(now - self.0.limits.load().unknown_ttl)
        .fetch_all(&mut *p.tx)
        .await?;
        if ids.is_empty() && unnamed.is_empty() {
            return Ok(0);
        }
        trash(&mut p.tx, &unnamed).await?;
        p.commit().await?;
        // Remove the dead rows now; tables this small may never reach the
        // threshold of autovacuum.
        for q in ["VACUUM faces", "VACUUM passages"] {
            if let Err(e) = query(q).execute(self.db()?).await {
                tracing::warn!("{q}: {e}");
            }
        }
        tracing::info!(
            count = ids.len(),
            "erased the faces of unregistered visitors"
        );
        Ok(ids.len())
    }

    /// One round of upkeep on every mounted disk: expiry, retention by age,
    /// free space, retries of failed deletions.
    pub async fn maintain(&self, now: DateTime<Utc>) -> Result<()> {
        self.maintain_with_free(now, None).await
    }

    /// `maintain` with free space given instead of measured, for tests.
    #[doc(hidden)]
    pub async fn maintain_with_free(&self, now: DateTime<Utc>, free: Option<u64>) -> Result<()> {
        query("DELETE FROM sessions WHERE expires_at <= $1")
            .bind(now)
            .execute(self.db()?)
            .await?;
        self.erase_expired(now).await?;
        if self.hold().await?.is_some() {
            // Finishes only that and what users have deleted. That the pause
            // may begin right after this line is why every transaction below
            // asks again.
            return self.empty_trash().await;
        }
        let locations = self.present().await?;
        self.expire_by_age(now, &locations).await?;
        let min_free = self.0.limits.load().min_free;
        let measured = locations.clone();
        let disks = self
            .blocking(move |_| {
                let mut disks: BTreeMap<u64, (u64, Vec<Arc<Location>>)> = BTreeMap::new();
                for l in measured {
                    let d = l.dir.disk()?;
                    let need =
                        wanted_free(min_free, d.total).saturating_sub(free.unwrap_or(d.free));
                    let dev = std::fs::metadata(l.dir.root())?.dev();
                    disks.entry(dev).or_insert((need, vec![])).1.push(l);
                }
                Ok(disks)
            })
            .await?;
        for (need, locations) in disks.into_values() {
            self.free_space(need, &locations).await?;
        }
        let mut tx = self.db()?.begin().await?;
        if !may_delete(&mut tx).await? {
            return Ok(());
        }
        // Unregistered visitors live only through their passages.
        query(
            "DELETE FROM people p WHERE NOT registered AND erased_at IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM passages WHERE person_id = p.id)",
        )
        .execute(&mut *tx)
        .await?;
        // Boxes are of use only with footage. The last hour is spared: its
        // recording may not be finished or indexed yet.
        query(
            "DELETE FROM track_chunks WHERE ended_at < least((SELECT min(started_at) FROM recordings), $1 - interval '1 hour')",
        )
        .bind(now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        self.empty_trash().await
    }

    async fn expire_by_age(&self, now: DateTime<Utc>, locations: &[Arc<Location>]) -> Result<()> {
        let cutoff = now - self.0.limits.load().retention;
        loop {
            let mut tx = self.db()?.begin().await?;
            if !may_delete(&mut tx).await? {
                return Ok(());
            }
            let mut gone: Vec<FileRef> = query_as(
                "DELETE FROM recordings WHERE id IN (SELECT id FROM recordings WHERE ended_at < $1 ORDER BY started_at LIMIT $2)
                 RETURNING location_id, path",
            )
            .bind(cutoff)
            .bind(BATCH)
            .fetch_all(&mut *tx)
            .await?;
            let old: Vec<i64> = query_scalar(
                "SELECT id FROM passages WHERE started_at < $1 AND (snapshot_path IS NOT NULL OR face_path IS NOT NULL)
                 ORDER BY started_at LIMIT $2 FOR UPDATE",
            )
            .bind(cutoff)
            .bind(BATCH)
            .fetch_all(&mut *tx)
            .await?;
            gone.extend(drop_images(&mut tx, &old).await?);
            trash(&mut tx, &gone).await?;
            tx.commit().await?;
            if gone.is_empty() {
                break;
            }
            self.empty_trash().await?;
        }
        let mut tx = self.db()?.begin().await?;
        query("SET LOCAL idle_in_transaction_session_timeout = 0")
            .execute(&mut *tx)
            .await?;
        if !may_delete(&mut tx).await? {
            return Ok(());
        }
        for q in [
            "DELETE FROM motion WHERE ended_at < $1",
            "DELETE FROM outages WHERE ended_at < $1",
        ] {
            query(q).bind(cutoff).execute(&mut *tx).await?;
        }
        let locations = locations.to_vec();
        self.blocking(move |_| {
            for l in &locations {
                for (_, rel) in preview_hours(&l.dir)?
                    .iter()
                    .take_while(|h| h.0 + Duration::hours(1) <= cutoff)
                {
                    delete_hour(&l.dir, rel)?;
                }
            }
            Ok(())
        })
        .await?;
        Ok(tx.commit().await?)
    }

    /// Deletes the oldest footage and images of one disk until `need` bytes
    /// are freed.
    /// Counts file sizes rather than asking the filesystem again, which may
    /// report freed blocks late and would make this delete too much.
    async fn free_space(&self, need: u64, locations: &[Arc<Location>]) -> Result<()> {
        if need == 0 {
            return Ok(());
        }
        tracing::warn!(
            bytes = need,
            "a disk has less free space than storage.min_free_gb; deleting the oldest footage"
        );
        let this_hour = hour_floor(Utc::now())?;
        let mut freed = 0u64;
        let ids: Vec<i64> = locations.iter().map(|l| l.id).collect();
        let dirs: Arc<HashMap<i64, Arc<Location>>> =
            Arc::new(locations.iter().map(|l| (l.id, l.clone())).collect());
        while freed < need {
            let recordings: Vec<(i64, DateTime<Utc>, i64, String)> = query_as(
                "SELECT id, started_at, location_id, path FROM recordings WHERE location_id = ANY($2)
                 ORDER BY started_at LIMIT $1",
            )
            .bind(BATCH)
            .bind(&ids)
            .fetch_all(self.db()?)
            .await?;
            let passages: Vec<(i64, DateTime<Utc>, i64, Option<String>, Option<String>)> = query_as(
                "SELECT id, started_at, location_id, snapshot_path, face_path FROM passages
                 WHERE (snapshot_path IS NOT NULL OR face_path IS NOT NULL) AND location_id = ANY($2)
                 ORDER BY started_at LIMIT $1",
            )
            .bind(BATCH)
            .bind(&ids)
            .fetch_all(self.db()?)
            .await?;
            enum Item {
                Recording(i64, FileRef),
                Passage(i64, Vec<FileRef>),
                Previews(FileRef),
            }
            // Where a list was cut off, later items of the others have to wait.
            let full = |n: usize, last: Option<DateTime<Utc>>| {
                (n as i64 == BATCH).then_some(last).flatten()
            };
            let horizon = [
                full(recordings.len(), recordings.last().map(|r| r.1)),
                full(passages.len(), passages.last().map(|p| p.1)),
            ]
            .into_iter()
            .flatten()
            .min();
            let all = dirs.clone();
            let hours = self
                .blocking(move |_| {
                    let mut out = vec![];
                    for l in all.values() {
                        out.extend(
                            preview_hours(&l.dir)?
                                .into_iter()
                                .map(|(t, rel)| (t, (l.id, rel))),
                        );
                    }
                    Ok(out)
                })
                .await?;
            let mut items: Vec<(DateTime<Utc>, Item)> = vec![];
            items.extend(
                recordings
                    .into_iter()
                    .map(|(id, t, l, p)| (t, Item::Recording(id, (l, p)))),
            );
            items.extend(passages.into_iter().map(|(id, t, l, a, b)| {
                (
                    t,
                    Item::Passage(id, a.into_iter().chain(b).map(|p| (l, p)).collect()),
                )
            }));
            items.extend(
                hours
                    .into_iter()
                    .filter(|h| h.0 < this_hour)
                    .map(|(t, p)| (t, Item::Previews(p))),
            );
            items.retain(|i| horizon.is_none_or(|h| i.0 <= h));
            items.sort_by_key(|i| i.0);
            if items.is_empty() {
                tracing::error!("nothing left to delete, yet the disk is still too full");
                break;
            }
            // Previews go right there, so ask before.
            let mut tx = self.db()?.begin().await?;
            if !may_delete(&mut tx).await? {
                return Ok(());
            }
            // Pick on the blocking pool, where file sizes can be read.
            let start = freed;
            let all = dirs.clone();
            let (now_freed, recs, pass) = self
                .blocking(move |_| {
                    let size = |(l, p): &FileRef| {
                        all[l]
                            .dir
                            .resolve(p)
                            .and_then(|p| Ok(std::fs::metadata(p)?.len()))
                            .unwrap_or(0)
                    };
                    let (mut freed, mut recs, mut pass) = (start, vec![], vec![]);
                    for (_, item) in items {
                        if freed >= need {
                            break;
                        }
                        match item {
                            Item::Recording(id, p) => {
                                freed += size(&p);
                                recs.push(id);
                            }
                            Item::Passage(id, p) => {
                                freed += p.iter().map(size).sum::<u64>();
                                pass.push(id);
                            }
                            Item::Previews((l, rel)) => freed += delete_hour(&all[&l].dir, &rel)?,
                        }
                    }
                    Ok((freed, recs, pass))
                })
                .await?;
            freed = now_freed;
            let mut gone: Vec<FileRef> =
                query_as("DELETE FROM recordings WHERE id = ANY($1) RETURNING location_id, path")
                    .bind(&recs)
                    .fetch_all(&mut *tx)
                    .await?;
            gone.extend(drop_images(&mut tx, &pass).await?);
            trash(&mut tx, &gone).await?;
            tx.commit().await?;
            self.empty_trash().await?;
            tracing::info!(
                recordings = recs.len(),
                passages = pass.len(),
                freed,
                "deleted old footage"
            );
        }
        Ok(())
    }
}

/// Takes the images off passages; the log entries stay.
async fn drop_images(c: &mut sqlx::PgConnection, ids: &[i64]) -> Result<Vec<FileRef>> {
    let rows: Vec<(i64, Option<String>, Option<String>)> = query_as(
        "UPDATE passages p SET snapshot_path = NULL, face_path = NULL, face_nonce = NULL, face_embedding = NULL, face_model = NULL
         FROM (SELECT id, snapshot_path, face_path FROM passages WHERE id = ANY($1)) old
         WHERE p.id = old.id RETURNING p.location_id, old.snapshot_path, old.face_path",
    )
    .bind(ids)
    .fetch_all(c)
    .await?;
    Ok(rows
        .into_iter()
        .flat_map(|(l, a, b)| a.into_iter().chain(b).map(move |p| (l, p)))
        .collect())
}

impl files::DataDir {
    /// Directories below `rel` that hold no directories themselves.
    pub(crate) fn leaf_dirs(&self, rel: &str) -> anyhow::Result<Vec<String>> {
        let mut out = vec![];
        let mut stack = vec![rel.to_owned()];
        while let Some(d) = stack.pop() {
            let mut leaf = true;
            let entries = match std::fs::read_dir(self.root().join(&d)) {
                Ok(e) => e,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            // An hour's directory holds hundreds of files; look no further
            // than its depth: previews/YYYY/MM/DD/HH.
            if d.split('/').count() < 5 {
                for e in entries {
                    let e = e?;
                    if e.file_type()?.is_dir()
                        && let Some(n) = e.file_name().to_str()
                    {
                        leaf = false;
                        stack.push(format!("{d}/{n}"));
                    }
                }
            }
            if leaf && d != rel {
                out.push(d);
            }
        }
        Ok(out)
    }
}

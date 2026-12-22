use crate::{
    Error, FileRef, Integrity, Result, Store, locations::Location, ms, not_found_if_missing,
};
use anyhow::{Context, Result as AnyResult, ensure};
use cctv_core::SegmentClosed;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use sqlx::{AssertSqlSafe, FromRow, query, query_as, query_scalar};
use std::{
    collections::HashSet,
    fs::File,
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) const DIR: &str = "recordings";
/// Start time in recordings' file names; written by cctv-capture.
const NAME: &str = "%Y-%m-%dT%H-%M-%S%.3f%z";
/// Consecutive files may be this far apart and still count as continuous.
const SEAM: Duration = Duration::seconds(1);

#[derive(Debug, Clone, FromRow)]
pub struct RecordingRow {
    pub id: i64,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub bytes: i64,
    pub had_motion: bool,
    /// Set once it has been hashed.
    pub evidence_id: Option<i64>,
    pub sha256: Option<Vec<u8>>,
    state: Option<String>,
}
impl RecordingRow {
    pub fn integrity(&self) -> Option<Integrity> {
        self.state.as_deref().map(Integrity::parse)
    }
}

const RECORDING: &str = "SELECT r.id, r.started_at, r.ended_at, r.bytes, r.had_motion, e.id AS evidence_id, e.sha256, e.state
    FROM recordings r LEFT JOIN evidence e ON e.location_id = r.location_id AND e.path = r.path";

#[derive(Debug, Clone, Default, FromRow)]
pub struct RecordingStats {
    pub bytes: i64,
    pub oldest_at: Option<DateTime<Utc>>,
}

/// First `YYYY/MM/DD` in a relative path.
pub(crate) fn day_of(rel: &str) -> Option<NaiveDate> {
    let parts: Vec<&str> = rel.split('/').collect();
    parts.windows(3).find_map(|w| {
        (w[0].len() == 4).then(|| {
            NaiveDate::from_ymd_opt(w[0].parse().ok()?, w[1].parse().ok()?, w[2].parse().ok()?)
        })?
    })
}

pub(crate) fn start_from_name(rel: &str) -> Option<DateTime<Utc>> {
    let stem = Path::new(rel).file_name()?.to_str()?.strip_suffix(".mp4")?;
    let stem = stem.split('_').next()?;
    DateTime::parse_from_str(stem, NAME)
        .ok()
        .map(|t| t.to_utc())
}

/// Duration from the movie header, without reading the footage.
fn mp4_times(f: &File) -> AnyResult<(Option<DateTime<Utc>>, Duration)> {
    let size = f.metadata()?.len();
    let header = |at: u64| -> AnyResult<([u8; 4], u64, u64)> {
        let mut h = [0u8; 16];
        f.read_exact_at(&mut h[..8], at)?;
        let kind = [h[4], h[5], h[6], h[7]];
        let (len, head) = match u32::from_be_bytes([h[0], h[1], h[2], h[3]]) {
            1 => {
                f.read_exact_at(&mut h[8..], at + 8)?;
                (u64::from_be_bytes(h[8..].try_into()?), 16)
            }
            0 => (size - at, 8),
            n => (n.into(), 8),
        };
        ensure!(
            len >= head && at.checked_add(len).is_some_and(|e| e <= size),
            "damaged box"
        );
        Ok((kind, head, len))
    };
    let find = |mut at: u64, end: u64, want: &[u8; 4]| -> AnyResult<(u64, u64)> {
        while at + 8 <= end {
            let (kind, head, len) = header(at)?;
            if &kind == want {
                return Ok((at + head, at + len));
            }
            at += len;
        }
        anyhow::bail!("no {} box", String::from_utf8_lossy(want))
    };
    let (at, end) = find(0, size, b"moov")?;
    let (at, _) = find(at, end, b"mvhd")?;
    let mut b = [0u8; 32];
    f.read_exact_at(&mut b, at)?;
    let u32_at = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]) as u64;
    // Seconds since 1904.
    let created = if b[0] == 1 {
        (u32_at(4) << 32) | u32_at(8)
    } else {
        u32_at(4)
    };
    let created = created
        .checked_sub(2_082_844_800)
        .filter(|s| *s > 0)
        .and_then(|s| DateTime::from_timestamp(s as i64, 0));
    let (scale, duration) = if b[0] == 1 {
        (u32_at(20), (u32_at(24) << 32) | u32_at(28))
    } else {
        (u32_at(12), u32_at(16))
    };
    ensure!(
        scale > 0 && duration > 0 && duration / scale < 86_400,
        "implausible duration"
    );
    Ok((
        created,
        Duration::milliseconds((duration * 1000 / scale) as i64),
    ))
}

/// Start and length of a finished recording, from the file. Its name has the
/// start to the millisecond, but counts only if the header agrees: names
/// change when files are copied about.
pub(crate) fn probe(path: &Path, rel: &str) -> AnyResult<(DateTime<Utc>, Duration)> {
    let name = start_from_name(rel);
    // An unreadable file still takes space and must age out.
    let (created, length) = mp4_times(&File::open(path)?).unwrap_or_else(|e| {
        tracing::warn!(path = rel, "recording has no readable header: {e:#}");
        (None, Duration::zero())
    });
    let start = match (name, created) {
        (Some(n), Some(c)) if (n - c).abs() > Duration::seconds(2) => c,
        (Some(n), _) => n,
        (None, c) => c.context("neither its name nor its header says when it was made")?,
    };
    Ok((start, length))
}

impl Store {
    /// Indexes a finished file. It may lie in a directory that has been
    /// replaced meanwhile.
    pub async fn index_segment(&self, s: &SegmentClosed) -> Result<()> {
        let path = s.path.clone();
        let (location, rel) = self
            .blocking(move |i| {
                let all = i.locations.load();
                let l = all
                    .values()
                    .find(|l| path.starts_with(l.dir.root().join(DIR)));
                let l = l.with_context(|| {
                    format!("{} is not in a recordings directory", path.display())
                })?;
                Ok((l.id, l.dir.relative(&path)?))
            })
            .await?;
        query(
            "INSERT INTO recordings(location_id, path, started_at, ended_at, bytes, had_motion) VALUES ($1,$2,$3,$4,$5,$6)
             ON CONFLICT (location_id, path) DO UPDATE SET started_at = excluded.started_at, ended_at = excluded.ended_at,
                 bytes = excluded.bytes, had_motion = excluded.had_motion",
        )
        .bind(location)
        .bind(rel)
        .bind(ms(s.started_at))
        .bind(ms(s.ended_at).max(ms(s.started_at)))
        .bind(s.bytes as i64)
        .bind(s.had_motion)
        .execute(self.db()?)
        .await?;
        Ok(())
    }

    /// Indexes finished files the database does not know, and drops entries
    /// whose file is gone, on every mounted disk. Safe while recording: open
    /// files end in `.part`.
    pub async fn reconcile_recordings(&self) -> Result<()> {
        let mut broken = 0;
        for l in self.present().await? {
            broken += self.reconcile(&l).await?;
        }
        self.0
            .broken
            .store(broken, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Files that capture could neither finish nor repair, as of the last
    /// reconciliation.
    pub fn broken_files(&self) -> usize {
        self.0.broken.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Start of the file being written now, if any.
    pub async fn open_recording(&self) -> Result<Option<DateTime<Utc>>> {
        let l = self.active().await?;
        self.blocking(move |_| {
            // Its day in whatever time zone names the directories.
            let mut dir = l.dir.root().join(DIR);
            for _ in 0..3 {
                let names = std::fs::read_dir(&dir)?
                    .flatten()
                    .filter_map(|e| e.file_name().into_string().ok());
                match names
                    .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
                    .max()
                {
                    Some(n) => dir.push(n),
                    None => return Ok(None),
                }
            }
            let names = std::fs::read_dir(&dir)?
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok());
            Ok(names
                .filter_map(|n| start_from_name(n.strip_suffix(".part")?))
                .max())
        })
        .await
    }

    async fn reconcile(&self, l: &Arc<Location>) -> Result<usize> {
        // Query first, then look at the disk: a recording finished in between
        // is found on disk, and the insert below leaves its entry alone.
        let set = async |q: &'static str| -> Result<HashSet<String>> {
            Ok(query_scalar(q)
                .bind(l.id)
                .fetch_all(self.db()?)
                .await?
                .into_iter()
                .collect())
        };
        let known = set("SELECT path FROM recordings WHERE location_id = $1").await?;
        let at = l.clone();
        let files = self
            .blocking(move |_| {
                let files = at.dir.walk(DIR)?;
                // Afterwards, in case it went away during the walk.
                ensure!(
                    at.is_present(),
                    "{} is not mounted any more",
                    at.dir.root().display()
                );
                Ok(files)
            })
            .await?;
        let broken = files.iter().filter(|p| p.ends_with(".broken")).count();
        let on_disk: HashSet<String> = files.into_iter().filter(|p| p.ends_with(".mp4")).collect();
        let doomed = set("SELECT path FROM trash WHERE location_id = $1").await?;

        let gone: Vec<&String> = known.difference(&on_disk).collect();
        if !gone.is_empty() {
            tracing::warn!(
                count = gone.len(),
                "indexed recordings are missing on disk; removing them from the index"
            );
            query(
                "WITH gone AS (DELETE FROM recordings WHERE location_id = $1 AND path = ANY($2) RETURNING path)
                 UPDATE evidence SET state = 'missing' WHERE location_id = $1 AND path IN (SELECT path FROM gone)",
            )
            .bind(l.id)
            .bind(gone)
            .execute(self.db()?)
            .await?;
        }
        let mut added = 0;
        for rel in on_disk.difference(&known).filter(|p| !doomed.contains(*p)) {
            let (at, r) = (l.clone(), rel.clone());
            let probed = self
                .blocking(move |_| {
                    let path = at.dir.resolve(&r)?;
                    let (start, length) = probe(&path, &r)?;
                    Ok((start, length, std::fs::metadata(path)?.len()))
                })
                .await;
            match probed {
                // Whether it moved is not in the file; assume it matters.
                Ok((start, length, bytes)) => {
                    // If it was here before, it has to prove it is the same.
                    added += query(
                        "WITH new AS (INSERT INTO recordings(location_id, path, started_at, ended_at, bytes, had_motion)
                                      VALUES ($1,$2,$3,$4,$5,true) ON CONFLICT DO NOTHING RETURNING path),
                         back AS (UPDATE evidence SET state = 'unchecked' WHERE location_id = $1 AND path IN (SELECT path FROM new))
                         SELECT path FROM new",
                    )
                    .bind(l.id)
                    .bind(rel)
                    .bind(ms(start))
                    .bind(ms(start + length))
                    .bind(bytes as i64)
                    .execute(self.db()?)
                    .await?
                    .rows_affected();
                }
                Err(Error::Internal(e)) => tracing::warn!(path = rel, "not indexed: {e:#}"),
                Err(e) => return Err(e),
            }
        }
        if added > 0 {
            tracing::info!(added, "indexed recordings found on disk");
        }
        Ok(broken)
    }

    /// Recordings that overlap the range, oldest first.
    pub async fn recordings(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<RecordingRow>> {
        Ok(query_as(AssertSqlSafe(format!(
            "{RECORDING} WHERE r.span && tstzrange($1, $2, '[)') ORDER BY r.started_at, r.id"
        )))
        .bind(from)
        .bind(to)
        .fetch_all(self.db()?)
        .await?)
    }

    pub async fn recording(&self, id: i64) -> Result<(RecordingRow, PathBuf)> {
        let row: RecordingRow = query_as(AssertSqlSafe(format!("{RECORDING} WHERE r.id = $1")))
            .bind(id)
            .fetch_one(self.db()?)
            .await?;
        let (location, rel): FileRef =
            query_as("SELECT location_id, path FROM recordings WHERE id = $1")
                .bind(id)
                .fetch_one(self.db()?)
                .await?;
        let l = self.location(location).await?;
        let path = self
            .blocking(move |_| l.dir.resolve(&rel))
            .await
            .map_err(not_found_if_missing)?;
        Ok((row, path))
    }

    /// The recording showing a moment, and the position in it. A moment in
    /// the seam between two files belongs to the nearer end.
    pub async fn recording_at(&self, t: DateTime<Utc>) -> Result<(i64, f64)> {
        let (id, started_at, ended_at): (i64, DateTime<Utc>, DateTime<Utc>) = query_as(
            "SELECT id, started_at, ended_at FROM recordings
             WHERE span && tstzrange($1, $2, '[]')
             ORDER BY (started_at <= $3 AND ended_at > $3) DESC,
                      least(abs(extract(epoch FROM started_at - $3)), abs(extract(epoch FROM ended_at - $3)))
             LIMIT 1",
        )
        .bind(t - SEAM)
        .bind(t + SEAM)
        .bind(t)
        .fetch_one(self.db()?)
        .await?;
        let offset = (t.min(ended_at) - started_at).max(Duration::zero());
        Ok((id, offset.num_milliseconds() as f64 / 1000.0))
    }

    pub async fn recording_stats(&self) -> Result<RecordingStats> {
        Ok(query_as("SELECT coalesce(sum(bytes), 0)::bigint AS bytes, min(started_at) AS oldest_at FROM recordings")
            .fetch_one(self.db()?)
            .await?)
    }
}

impl Store {
    /// Bytes per second that recording took lately, pauses included: over a
    /// day or a week, whichever was busier. None with less than an hour to
    /// judge by.
    pub async fn recording_rate(&self, now: DateTime<Utc>) -> Result<Option<f64>> {
        let mut most: Option<f64> = None;
        for days in [1, 7] {
            let (bytes, first): (i64, Option<DateTime<Utc>>) = query_as(
                "SELECT coalesce(sum(bytes), 0)::bigint, min(started_at) FROM recordings
                 WHERE started_at >= $1 AND started_at < $2",
            )
            .bind(now - Duration::days(days))
            .bind(now)
            .fetch_one(self.db()?)
            .await?;
            let Some(span) = first.map(|t| now - t).filter(|s| *s >= Duration::hours(1)) else {
                continue;
            };
            let rate = bytes as f64 / span.num_seconds() as f64;
            most = Some(most.map_or(rate, |m| m.max(rate)));
        }
        Ok(most)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let t = start_from_name("recordings/2026/12/22/2026-12-22T21-03-00.123+0900.mp4").unwrap();
        assert_eq!(t.to_rfc3339(), "2026-12-22T12:03:00.123+00:00");
        assert_eq!(
            start_from_name("a/2026-12-22T21-03-00.123+0900_2.mp4"),
            Some(t)
        );
        assert_eq!(start_from_name("a/x.mp4"), None);
        assert_eq!(
            day_of("snapshots/passages/2026/12/22/x.jpg"),
            NaiveDate::from_ymd_opt(2026, 12, 22)
        );
        assert_eq!(day_of("snapshots/faces/x.jpg"), None);
    }
}

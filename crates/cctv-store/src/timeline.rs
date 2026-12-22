use crate::{
    Error, Result, Store,
    files::DataDir,
    ms,
    passages::{parse_direction, push_who},
};
use anyhow::{Context, Result as AnyResult};
use cctv_core::Direction;
use chrono::{DateTime, Duration, DurationRound, Utc};
use sqlx::{FromRow, Postgres, QueryBuilder, query, query_as};

pub(crate) const DIR: &str = "previews";
/// Distance of preview images.
pub const PREVIEW_SECONDS: i64 = 10;
/// Intervals per list beyond which the closest are merged.
const MAX_SPANS: usize = 2000;

#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct Span {
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct MotionSpan {
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub peak: f32,
    pub reason: MotionReason,
}

/// Why footage was kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, sqlx::Type)]
#[sqlx(type_name = "text", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum MotionReason {
    Motion,
    /// Somebody in view who did not move enough to count as motion.
    Person,
}

#[derive(Debug, Clone, FromRow)]
struct IdSpan {
    id: i64,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct TimelinePassage {
    pub id: i64,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub direction: Direction,
    pub person_id: Option<i64>,
    pub name: Option<String>,
    pub temp_no: Option<i64>,
    pub registered: bool,
    pub color: Option<String>,
}

#[derive(FromRow)]
struct RawPassage {
    id: i64,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    direction: String,
    person_id: Option<i64>,
    name: Option<String>,
    temp_no: Option<i64>,
    registered: bool,
    color: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Timeline {
    pub offline: Vec<Span>,
    /// Id of the first recording, and the time covered.
    pub recordings: Vec<(i64, Span)>,
    pub motion: Vec<MotionSpan>,
    pub passages: Vec<TimelinePassage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutageKind {
    Camera,
    Server,
}

trait Interval {
    fn start(&self) -> DateTime<Utc>;
    fn end(&self) -> DateTime<Utc>;
    fn absorb(&mut self, next: Self);
}
impl Interval for Span {
    fn start(&self) -> DateTime<Utc> {
        self.started_at
    }
    fn end(&self) -> DateTime<Utc> {
        self.ended_at
    }
    fn absorb(&mut self, n: Self) {
        self.ended_at = self.ended_at.max(n.ended_at);
    }
}
impl Interval for IdSpan {
    fn start(&self) -> DateTime<Utc> {
        self.started_at
    }
    fn end(&self) -> DateTime<Utc> {
        self.ended_at
    }
    fn absorb(&mut self, n: Self) {
        self.ended_at = self.ended_at.max(n.ended_at);
    }
}
impl Interval for MotionSpan {
    fn start(&self) -> DateTime<Utc> {
        self.started_at
    }
    fn end(&self) -> DateTime<Utc> {
        self.ended_at
    }
    fn absorb(&mut self, n: Self) {
        self.ended_at = self.ended_at.max(n.ended_at);
        self.peak = self.peak.max(n.peak);
        if n.reason == MotionReason::Motion {
            self.reason = n.reason;
        }
    }
}

fn join<T: Interval>(spans: Vec<T>, gap: Duration) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    for s in spans {
        match out.last_mut() {
            Some(last) if s.start() - last.end() <= gap => last.absorb(s),
            _ => out.push(s),
        }
    }
    out
}

/// Leaves short lists alone. Long ones are merged across the smallest gaps
/// first, so that the longest, which matter most, stay visible.
fn condense<T: Interval>(spans: Vec<T>) -> Vec<T> {
    if spans.len() <= MAX_SPANS {
        return spans;
    }
    // Files of one continuous recording touch each other.
    let spans = join(spans, Duration::seconds(1));
    if spans.len() <= MAX_SPANS {
        return spans;
    }
    let mut gaps = vec![];
    let mut end = spans[0].end();
    for s in &spans[1..] {
        gaps.push(s.start() - end);
        end = end.max(s.end());
    }
    let nth = spans.len() - MAX_SPANS - 1;
    let gap = *gaps.select_nth_unstable(nth).1;
    join(spans, gap)
}

impl Store {
    pub async fn timeline(
        &self,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
        person_ids: &[i64],
        label_ids: &[i64],
    ) -> Result<Timeline> {
        let db = self.db()?;
        let offline = query_as::<_, Span>(
            "SELECT started_at, ended_at FROM outages WHERE span && tstzrange($1, $2, '[)') ORDER BY started_at",
        )
        .bind(from)
        .bind(to)
        .fetch_all(db);
        let recordings = query_as::<_, IdSpan>(
            "SELECT id, started_at, ended_at FROM recordings WHERE span && tstzrange($1, $2, '[)') ORDER BY started_at, id",
        )
        .bind(from)
        .bind(to)
        .fetch_all(db);
        let motion = query_as::<_, MotionSpan>(
            "SELECT started_at, ended_at, peak, reason FROM motion WHERE span && tstzrange($1, $2, '[)') ORDER BY started_at",
        )
        .bind(from)
        .bind(to)
        .fetch_all(db);
        let mut q = QueryBuilder::<Postgres>::new(
            "SELECT p.id, p.started_at, p.ended_at, p.direction, p.person_id, pe.name, pe.temp_no,
                    coalesce(pe.registered, false) AS registered, c.color
             FROM passages p LEFT JOIN people pe ON pe.id = p.person_id
             LEFT JOIN (SELECT DISTINCT ON (pl.person_id) pl.person_id, l.color FROM person_labels pl
                        JOIN labels l ON l.id = pl.label_id ORDER BY pl.person_id, l.id) c ON c.person_id = p.person_id
             WHERE p.span && tstzrange(",
        );
        q.push_bind(from).push(", ").push_bind(to).push(", '[)')");
        push_who(&mut q, person_ids, label_ids);
        q.push(" ORDER BY p.started_at, p.id");
        let passages = async { q.build_query_as::<RawPassage>().fetch_all(db).await };
        let (offline, recordings, motion, passages) =
            tokio::try_join!(offline, recordings, motion, passages)?;
        Ok(Timeline {
            offline: condense(join(offline, Duration::zero())),
            recordings: condense(recordings)
                .into_iter()
                .map(|r| {
                    (
                        r.id,
                        Span {
                            started_at: r.started_at,
                            ended_at: r.ended_at,
                        },
                    )
                })
                .collect(),
            motion: condense(motion),
            passages: passages
                .into_iter()
                .map(|p| TimelinePassage {
                    id: p.id,
                    started_at: p.started_at,
                    ended_at: p.ended_at,
                    direction: parse_direction(&p.direction),
                    person_id: p.person_id,
                    name: p.name,
                    temp_no: p.temp_no,
                    registered: p.registered,
                    color: p.color,
                })
                .collect(),
        })
    }

    /// Records motion. Called again with the same start, it extends it.
    pub async fn put_motion(&self, m: &MotionSpan) -> Result<()> {
        let start = ms(m.started_at);
        query(
            "INSERT INTO motion(started_at, ended_at, peak, reason) VALUES ($1,$2,$3,$4) ON CONFLICT (started_at)
             DO UPDATE SET ended_at = greatest(motion.ended_at, excluded.ended_at), peak = greatest(motion.peak, excluded.peak)",
        )
        .bind(start)
        .bind(ms(m.ended_at).max(start))
        .bind(m.peak)
        .bind(m.reason)
        .execute(self.db()?)
        .await?;
        Ok(())
    }

    /// Records time without a camera. Called again with the same start, it
    /// extends it.
    pub async fn put_outage(&self, kind: OutageKind, s: &Span) -> Result<()> {
        let start = ms(s.started_at);
        query(
            "INSERT INTO outages(kind, started_at, ended_at) VALUES ($1,$2,$3) ON CONFLICT (kind, started_at)
             DO UPDATE SET ended_at = greatest(outages.ended_at, excluded.ended_at)",
        )
        .bind(match kind {
            OutageKind::Camera => "camera",
            OutageKind::Server => "server",
        })
        .bind(start)
        .bind(ms(s.ended_at).max(start))
        .execute(self.db()?)
        .await?;
        Ok(())
    }

    /// Notes that the server is alive and returns the previous note.
    pub async fn heartbeat(&self, now: DateTime<Utc>) -> Result<Option<DateTime<Utc>>> {
        let mut tx = self.db()?.begin().await?;
        let last = sqlx::query_scalar("SELECT at FROM heartbeat FOR UPDATE")
            .fetch_optional(&mut *tx)
            .await?;
        query("INSERT INTO heartbeat(at) VALUES ($1) ON CONFLICT (one) DO UPDATE SET at = excluded.at")
            .bind(ms(now))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(last)
    }

    /// Previews need no index: `previews/YYYY/MM/DD/HH/<unix ms>.jpg`, UTC.
    pub async fn put_preview(&self, at: DateTime<Utc>, jpeg: Vec<u8>) -> Result<()> {
        let l = self.active().await?;
        self.blocking(move |_| {
            // They are many and replaceable: not worth a flush each.
            l.dir.write(
                &format!("{}/{}.jpg", hour_dir(at), at.timestamp_millis()),
                &jpeg,
                false,
            )
        })
        .await
    }

    pub async fn preview(&self, t: DateTime<Utc>) -> Result<Vec<u8>> {
        let within = Duration::seconds(30);
        let locations = self.present().await?;
        self.blocking(move |_| {
            let mut dirs = vec![hour_dir(t - within), hour_dir(t + within)];
            dirs.dedup();
            let mut best: Option<(i64, &DataDir, String)> = None;
            for (l, d) in locations
                .iter()
                .flat_map(|l| dirs.iter().map(move |d| (l, d)))
            {
                for rel in l.dir.walk(d)? {
                    let Some(at) = preview_time(&rel) else {
                        continue;
                    };
                    let off = (at - t.timestamp_millis()).abs();
                    if off <= within.num_milliseconds() && best.as_ref().is_none_or(|b| off < b.0) {
                        best = Some((off, &l.dir, rel));
                    }
                }
            }
            best.map(|(_, dir, rel)| dir.read(&rel)).transpose()
        })
        .await?
        .ok_or(Error::NotFound)
    }
}

fn hour_dir(t: DateTime<Utc>) -> String {
    format!("{DIR}/{}", t.format("%Y/%m/%d/%H"))
}

fn preview_time(rel: &str) -> Option<i64> {
    rel.rsplit('/').next()?.strip_suffix(".jpg")?.parse().ok()
}

/// Hours that have previews, oldest first, with their start.
pub(crate) fn preview_hours(dir: &DataDir) -> AnyResult<Vec<(DateTime<Utc>, String)>> {
    let mut out: Vec<_> = dir
        .leaf_dirs(DIR)?
        .into_iter()
        .filter_map(|rel| {
            let t = chrono::NaiveDateTime::parse_from_str(
                &format!("{rel}:00:00"),
                "previews/%Y/%m/%d/%H:%M:%S",
            )
            .ok()?;
            Some((t.and_utc(), rel))
        })
        .collect();
    out.sort();
    Ok(out)
}

/// Deletes an hour of previews; returns the bytes freed.
pub(crate) fn delete_hour(dir: &DataDir, rel: &str) -> AnyResult<u64> {
    let mut freed = 0;
    for f in dir.walk(rel)? {
        freed += std::fs::metadata(dir.resolve(&f)?)
            .map(|m| m.len())
            .unwrap_or(0);
        dir.delete(&f)?;
    }
    dir.prune_parents(&format!("{rel}/x"));
    Ok(freed)
}

pub(crate) fn hour_floor(t: DateTime<Utc>) -> AnyResult<DateTime<Utc>> {
    t.duration_trunc(Duration::hours(1))
        .context("time out of range")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start: i64, end: i64) -> Span {
        let t = |s| DateTime::from_timestamp(s, 0).unwrap();
        Span {
            started_at: t(start),
            ended_at: t(end),
        }
    }

    #[test]
    fn short_lists_are_untouched() {
        let v = vec![span(0, 60), span(60, 120)];
        assert_eq!(condense(v.clone()), v);
    }

    #[test]
    fn continuous_footage_becomes_one_span_and_real_gaps_stay() {
        // 31 days of minutes with one minute missing.
        let v: Vec<_> = (0..44_640)
            .filter(|i| *i != 20_000)
            .map(|i| span(i * 60, i * 60 + 60))
            .collect();
        assert_eq!(
            condense(v),
            [span(0, 1_200_000), span(1_200_060, 44_640 * 60)]
        );
    }

    #[test]
    fn smallest_gaps_go_first() {
        // 10000 clips 100 s apart; every tenth gap is much longer.
        let mut t = 0;
        let v: Vec<_> = (0..10_000)
            .map(|i| {
                t += if i % 10 == 0 { 5000 } else { 100 };
                span(t, t + 20)
            })
            .collect();
        let c = condense(v);
        assert_eq!(c.len(), 1000);
        assert!(
            c.windows(2)
                .all(|w| (w[1].started_at - w[0].ended_at).num_seconds() > 4000)
        );
    }
}

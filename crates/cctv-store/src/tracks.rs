//! Boxes of people over time, for drawing on recorded video.
//!
//! A chunk's `points` are little-endian records: `u32` milliseconds after the
//! chunk's start, a `u8` with bit 0 for a body and bit 1 for a face, then
//! x, y, w, h as `u16` fractions of 65535 for each of those present.
use crate::{Result, Store, ms};
use cctv_core::NormRect;
use chrono::{DateTime, Duration, Utc};
use sqlx::{FromRow, query, query_as};
use std::collections::BTreeMap;

const BODY: u8 = 1;
const FACE: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackPoint {
    pub at: DateTime<Utc>,
    pub body: Option<NormRect>,
    pub face: Option<NormRect>,
}

/// Some seconds of one track, in time order.
#[derive(Debug, Clone)]
pub struct TrackChunk {
    pub run: i64,
    pub track_id: u64,
    pub points: Vec<TrackPoint>,
}

#[derive(Debug, Clone)]
pub struct TrackRow {
    pub run: i64,
    pub track_id: u64,
    pub passage_id: Option<i64>,
    pub person: Option<TrackPerson>,
    pub similarity: Option<f32>,
    pub points: Vec<TrackPoint>,
}

#[derive(Debug, Clone)]
pub struct TrackPerson {
    pub id: i64,
    pub name: Option<String>,
    pub temp_no: Option<i64>,
    pub registered: bool,
    pub color: Option<String>,
}

#[derive(FromRow)]
struct Raw {
    run: i64,
    track_no: i64,
    started_at: DateTime<Utc>,
    points: Vec<u8>,
    passage_id: Option<i64>,
    similarity: Option<f32>,
    person_id: Option<i64>,
    name: Option<String>,
    temp_no: Option<i64>,
    registered: Option<bool>,
    color: Option<String>,
}

fn encode(points: &[TrackPoint], start: DateTime<Utc>) -> Vec<u8> {
    let mut out = Vec::with_capacity(points.len() * 21);
    for p in points {
        let after = (ms(p.at) - start)
            .num_milliseconds()
            .clamp(0, u32::MAX.into()) as u32;
        out.extend(after.to_le_bytes());
        out.push(if p.body.is_some() { BODY } else { 0 } | if p.face.is_some() { FACE } else { 0 });
        for r in [p.body, p.face].into_iter().flatten() {
            for v in [r.x, r.y, r.w, r.h] {
                out.extend(((v.clamp(0.0, 1.0) * 65535.0).round() as u16).to_le_bytes());
            }
        }
    }
    out
}

fn decode(mut b: &[u8], start: DateTime<Utc>) -> Vec<TrackPoint> {
    fn rect(b: &mut &[u8]) -> Option<NormRect> {
        let mut v = [0f32; 4];
        for v in &mut v {
            let (n, rest) = b.split_first_chunk::<2>()?;
            // Four decimals are finer than a pixel and keep the JSON short.
            *v = (u16::from_le_bytes(*n) as f32 / 65535.0 * 10_000.0).round() / 10_000.0;
            *b = rest;
        }
        Some(NormRect {
            x: v[0],
            y: v[1],
            w: v[2],
            h: v[3],
        })
    }
    let mut out = vec![];
    while let Some((head, rest)) = b.split_first_chunk::<5>() {
        b = rest;
        let after = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        let body = if head[4] & BODY != 0 {
            rect(&mut b)
        } else {
            None
        };
        let face = if head[4] & FACE != 0 {
            rect(&mut b)
        } else {
            None
        };
        out.push(TrackPoint {
            at: start + Duration::milliseconds(after.into()),
            body,
            face,
        });
    }
    out
}

impl Store {
    /// Stores chunks. Storing one again changes nothing.
    pub async fn put_tracks(&self, chunks: &[TrackChunk]) -> Result<()> {
        let (mut runs, mut nos, mut starts, mut ends, mut data) =
            (vec![], vec![], vec![], vec![], vec![]);
        for c in chunks {
            let (Some(first), Some(last)) = (c.points.first(), c.points.last()) else {
                continue;
            };
            let start = ms(first.at);
            runs.push(c.run);
            nos.push(c.track_id as i64);
            starts.push(start);
            ends.push(ms(last.at).max(start));
            data.push(encode(&c.points, start));
        }
        query(
            "INSERT INTO track_chunks(run, track_no, started_at, ended_at, points)
             SELECT * FROM unnest($1::bigint[], $2::bigint[], $3::timestamptz[], $4::timestamptz[], $5::bytea[])
             ON CONFLICT DO NOTHING",
        )
        .bind(runs)
        .bind(nos)
        .bind(starts)
        .bind(ends)
        .bind(data)
        .execute(self.db()?)
        .await?;
        Ok(())
    }

    /// Tracks seen in `[from, to)` with their boxes of that time, and the
    /// identity their passages have now.
    pub async fn tracks(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<TrackRow>> {
        let rows: Vec<Raw> = query_as(
            "SELECT c.run, c.track_no, c.started_at, c.points, p.id AS passage_id, p.similarity,
                    pe.id AS person_id, pe.name, pe.temp_no, pe.registered,
                    (SELECT l.color FROM person_labels pl JOIN labels l ON l.id = pl.label_id
                     WHERE pl.person_id = pe.id ORDER BY l.id LIMIT 1) AS color
             FROM track_chunks c
             LEFT JOIN passages p ON p.id = coalesce(
                 (SELECT o.id FROM passages o WHERE o.run = c.run AND o.track_no = c.track_no),
                 (SELECT j.passage_id FROM passage_tracks j WHERE j.run = c.run AND j.track_no = c.track_no))
             LEFT JOIN people pe ON pe.id = p.person_id
             WHERE c.span && tstzrange($1, $2, '[)') ORDER BY c.started_at",
        )
        .bind(from)
        .bind(to)
        .fetch_all(self.db()?)
        .await?;
        let mut out: BTreeMap<(i64, i64), TrackRow> = BTreeMap::new();
        for r in rows {
            let track = out.entry((r.run, r.track_no)).or_insert_with(|| TrackRow {
                run: r.run,
                track_id: r.track_no as u64,
                passage_id: r.passage_id,
                similarity: r.similarity,
                person: r.person_id.map(|id| TrackPerson {
                    id,
                    name: r.name,
                    temp_no: r.temp_no,
                    registered: r.registered.unwrap_or(false),
                    color: r.color,
                }),
                points: vec![],
            });
            track.points.extend(
                decode(&r.points, r.started_at)
                    .into_iter()
                    .filter(|p| p.at >= from && p.at < to),
            );
        }
        Ok(out.into_values().filter(|t| !t.points.is_empty()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_data_does_not_panic() {
        let t = DateTime::from_timestamp(0, 0).unwrap();
        let r = Some(NormRect {
            x: 0.5,
            y: 1.5,
            w: -1.0,
            h: 0.25,
        });
        let b = encode(
            &[TrackPoint {
                at: t,
                body: r,
                face: r,
            }],
            t,
        );
        assert_eq!(b.len(), 21);
        let p = decode(&b, t)[0];
        assert_eq!(
            p.body,
            Some(NormRect {
                x: 0.5,
                y: 1.0,
                w: 0.0,
                h: 0.25
            })
        );
        for n in 0..21 {
            decode(&b[..n], t);
        }
    }
}

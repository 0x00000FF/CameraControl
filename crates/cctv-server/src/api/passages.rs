use super::view;
use crate::{
    App,
    auth::User,
    error::{ApiError, ApiResult, Body, Path},
    util::{self, Params, nullable},
};
use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use cctv_core::Direction;
use cctv_store::{PassageFilter, PassageKind, PassagePatch, PassageRow};
use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use futures_util::stream;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Registered,
    Unregistered,
    NoFace,
}

fn filter(q: &Params) -> Result<PassageFilter, ApiError> {
    Ok(PassageFilter {
        from: q.time("from")?,
        to: q.time("to")?,
        person_ids: q.ids("person_id")?,
        label_ids: q.ids("label_id")?,
        q: q.get("q").map(|s| s.trim().chars().take(100).collect()),
        direction: q.word("direction")?,
        kind: q.word("kind")?.map(|k| match k {
            Kind::Registered => PassageKind::Registered,
            Kind::Unregistered => PassageKind::Unregistered,
            Kind::NoFace => PassageKind::NoFace,
        }),
        after: None,
    })
}

fn cursor(s: &str) -> Option<(DateTime<Utc>, i64)> {
    let (t, id) = s.split_once('.')?;
    Some((
        DateTime::from_timestamp_millis(t.parse().ok()?)?,
        id.parse().ok()?,
    ))
}

pub async fn list(State(app): State<App>, _: User, q: Params) -> ApiResult<Json<Value>> {
    let mut f = filter(&q)?;
    f.after = q
        .get("cursor")
        .map(|c| cursor(c).ok_or_else(|| ApiError::invalid("bad cursor")))
        .transpose()?;
    let limit = q.number("limit")?.unwrap_or(50).clamp(1, 500);
    let mut rows = app.store.passages(&f, limit + 1).await?;
    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let next = rows
        .last()
        .filter(|_| more)
        .map(|r| format!("{}.{}", r.started_at.timestamp_millis(), r.id));
    Ok(Json(
        json!({"items": rows.iter().map(view::passage).collect::<Vec<_>>(), "next_cursor": next}),
    ))
}

pub async fn show(State(app): State<App>, _: User, Path(id): Path<i64>) -> ApiResult<Json<Value>> {
    Ok(Json(view::passage(&app.store.passage(id).await?)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    #[serde(default, deserialize_with = "nullable")]
    person_id: Option<Option<i64>>,
    #[serde(default, deserialize_with = "nullable")]
    direction: Option<Option<Direction>>,
    #[serde(default, deserialize_with = "nullable")]
    note: Option<Option<String>>,
    #[serde(default)]
    learn: bool,
}

pub async fn update(
    State(app): State<App>,
    u: User,
    Path(id): Path<i64>,
    Body(b): Body<Patch>,
) -> ApiResult<Json<Value>> {
    let note = b
        .note
        .map(|n| util::note(&n.unwrap_or_default()))
        .transpose()?;
    let mut detail = json!({"id": id, "learn": b.learn});
    if let Some(p) = b.person_id {
        detail["person_id"] = json!(p);
    }
    let direction = b.direction.map(|d| d.unwrap_or(Direction::Unknown));
    if let Some(d) = direction {
        detail["direction"] = json!(d);
    }
    if note.is_some() {
        detail["note"] = true.into();
    }
    let patch = PassagePatch {
        person_id: b.person_id,
        direction,
        note,
        learn: b.learn,
    };
    let (row, absorbed) = app.store.update_passage(id, patch).await?;
    app.audit(&u, "passage_update", detail.to_string()).await;
    super::people::audit_absorbed(&app, &u, row.person.as_ref().map(|p| p.id), &absorbed).await;
    Ok(Json(view::passage(&row)))
}

pub async fn remove(State(app): State<App>, u: User, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    app.store.delete_passage(id).await?;
    app.audit(&u, "passage_delete", json!({"id": id}).to_string())
        .await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn face(State(app): State<App>, _: User, Path(id): Path<i64>) -> ApiResult {
    Ok(super::jpeg(app.store.passage_face(id).await?))
}

pub async fn snapshot(State(app): State<App>, _: User, Path(id): Path<i64>) -> ApiResult {
    Ok(super::jpeg(app.store.passage_snapshot(id).await?))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Lang {
    Ko,
    En,
    Ja,
}

impl Lang {
    fn pick(self, words: [&'static str; 3]) -> &'static str {
        words[self as usize]
    }
}

/// Quoted, and never a formula: spreadsheets run cells that begin like one.
fn cell(s: &str) -> String {
    let guard = if s.trim_start().starts_with(['=', '+', '-', '@']) || s.starts_with(['\t', '\r']) {
        "'"
    } else {
        ""
    };
    format!("\"{guard}{}\"", s.replace('"', "\"\""))
}

fn csv_head(l: Lang, tz: Tz) -> String {
    let w = [
        ["번호", "No.", "番号"],
        ["시작", "Start", "開始"],
        ["종료", "End", "終了"],
        ["방향", "Direction", "方向"],
        ["이름", "Name", "氏名"],
        ["구분", "Status", "区分"],
        ["라벨", "Labels", "ラベル"],
        ["유사도", "Similarity", "類似度"],
        ["메모", "Note", "メモ"],
    ];
    let cells = w.iter().enumerate().map(|(i, w)| match i {
        1 | 2 => cell(&format!("{} ({})", l.pick(*w), tz.name())),
        _ => cell(l.pick(*w)),
    });
    // Excel takes UTF-8 only with a byte order mark.
    format!("\u{feff}{}\r\n", cells.collect::<Vec<_>>().join(","))
}

fn csv_row(p: &PassageRow, l: Lang, tz: Tz) -> String {
    let time =
        |t: DateTime<Utc>| cell(&t.with_timezone(&tz).format("%Y-%m-%d %H:%M:%S").to_string());
    let direction = l.pick(match p.direction {
        Direction::In => ["들어옴", "In", "入室"],
        Direction::Out => ["나감", "Out", "退室"],
        Direction::Unknown => ["알 수 없음", "Unknown", "不明"],
    });
    let (name, kind, labels) = match &p.person {
        Some(x) => (
            x.name.clone().unwrap_or_else(|| {
                format!(
                    "{} #{}",
                    l.pick(["미등록", "Unregistered", "未登録"]),
                    x.temp_no.unwrap_or_default()
                )
            }),
            if x.registered {
                ["등록", "Registered", "登録"]
            } else {
                ["미등록", "Unregistered", "未登録"]
            },
            x.labels
                .iter()
                .map(|l| l.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        ),
        None => (
            String::new(),
            ["식별 안 됨", "Not identified", "未識別"],
            String::new(),
        ),
    };
    let similarity = p.similarity.map(|s| format!("{s:.3}")).unwrap_or_default();
    format!(
        "{},{},{},{},{},{},{},{similarity},{}\r\n",
        p.id,
        time(p.started_at),
        time(p.ended_at),
        cell(direction),
        cell(&name),
        cell(l.pick(kind)),
        cell(&labels),
        cell(&p.note)
    )
}

pub async fn csv(State(app): State<App>, u: User, q: Params) -> ApiResult<Response> {
    const PAGE: i64 = 500;
    let f = filter(&q)?;
    let lang = q.word("lang")?.unwrap_or(Lang::Ko);
    let tz = app.timezone();
    let next = |f: &PassageFilter, rows: &[PassageRow]| {
        let last = rows.last().filter(|_| rows.len() as i64 == PAGE)?;
        Some(PassageFilter {
            after: Some((last.started_at, last.id)),
            ..f.clone()
        })
    };
    // The first page before the answer starts, so that errors have a status.
    let rows = app.store.passages(&f, PAGE).await?;
    let first = csv_head(lang, tz)
        + &rows
            .iter()
            .map(|r| csv_row(r, lang, tz))
            .collect::<String>();
    let used = |k: &str| q.get(k).map(|v| (k.to_owned(), json!(v)));
    let detail: serde_json::Map<String, Value> = [
        "from",
        "to",
        "person_id",
        "label_id",
        "q",
        "direction",
        "kind",
    ]
    .into_iter()
    .filter_map(used)
    .collect();
    app.audit(&u, "passage_export", Value::Object(detail).to_string())
        .await;
    let rest = stream::try_unfold(next(&f, &rows), move |f| {
        let store = app.store.clone();
        async move {
            let Some(f) = f else {
                return Ok::<_, cctv_store::Error>(None);
            };
            let rows = store.passages(&f, PAGE).await?;
            let text: String = rows.iter().map(|r| csv_row(r, lang, tz)).collect();
            Ok(Some((text, next(&f, &rows))))
        }
    });
    let body = futures_util::StreamExt::chain(stream::once(async { Ok(first) }), rest);
    let name = Utc::now()
        .with_timezone(&tz)
        .format("passages-%Y%m%d-%H%M.csv");
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        axum::body::Body::from_stream(body),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells() {
        assert_eq!(cell("a\"b,\n"), "\"a\"\"b,\n\"");
        for s in ["=1+1", "+1", "-1", "@x", "\t=1", " =1"] {
            assert!(cell(s).starts_with("\"'"), "{s:?}");
        }
        assert_eq!(cell("김철수"), "\"김철수\"");
    }
}

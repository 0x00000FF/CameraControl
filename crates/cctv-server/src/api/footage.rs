use super::view;
use crate::{
    App,
    auth::User,
    error::{ApiError, ApiResult, Path, codes},
    util::{Params, rfc3339, tidy},
};
use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderValue, header},
    response::IntoResponse,
};
use cctv_store::Span;
use chrono::Duration;
use serde_json::{Value, json};
use tower::ServiceExt;
use tower_http::services::ServeFile;

fn span(s: &Span) -> Value {
    json!({"started_at": rfc3339(s.started_at), "ended_at": rfc3339(s.ended_at)})
}

pub async fn timeline(State(app): State<App>, _: User, q: Params) -> ApiResult<Json<Value>> {
    let (from, to) = q.range(Duration::days(31) + Duration::hours(2))?;
    let t = app.store.timeline(from, to, &q.ids("person_id")?, &q.ids("label_id")?).await?;
    let recordings = t.recordings.iter().map(|(id, s)| {
        let mut v = span(s);
        v["id"] = json!(id);
        v
    });
    let motion = t.motion.iter().map(|m| {
        json!({"started_at": rfc3339(m.started_at), "ended_at": rfc3339(m.ended_at), "peak": m.peak})
    });
    let passages = t.passages.iter().map(|p| {
        json!({
            "id": p.id,
            "started_at": rfc3339(p.started_at),
            "ended_at": rfc3339(p.ended_at),
            "direction": p.direction,
            "person_id": p.person_id,
            "name": p.name,
            "temp_no": p.temp_no,
            "registered": p.registered,
            "color": p.color,
        })
    });
    Ok(Json(tidy(json!({
        "mode": app.settings.load().0.recording.mode,
        "offline": t.offline.iter().map(span).collect::<Vec<_>>(),
        "recordings": recordings.collect::<Vec<_>>(),
        "motion": motion.collect::<Vec<_>>(),
        "passages": passages.collect::<Vec<_>>(),
    }))))
}

pub async fn thumb(State(app): State<App>, _: User, q: Params) -> ApiResult {
    let t = q.time("t")?.ok_or_else(|| ApiError::invalid("t is missing"))?;
    Ok(super::jpeg(app.store.preview(t).await?))
}

pub async fn tracks(State(app): State<App>, _: User, q: Params) -> ApiResult<Json<Value>> {
    let (from, to) = q.range(Duration::minutes(10))?;
    let pending = app.tracks.snapshot(from, to);
    let rows = app.tracks.complete(&app.store, app.store.tracks(from, to).await?, pending);
    let tracks = rows.iter().map(|r| {
        let points = r.points.iter().map(|p| json!({"t": (p.at - from).num_milliseconds(), "body": p.body, "face": p.face}));
        json!({
            "track_id": format!("{:x}-{}", r.run, r.track_id),
            "passage_id": r.passage_id,
            "person": r.person.as_ref().map(|p| json!({
                "id": p.id, "name": p.name, "temp_no": p.temp_no, "registered": p.registered, "color": p.color,
            })),
            "similarity": r.similarity,
            "points": points.collect::<Vec<_>>(),
        })
    });
    Ok(Json(tidy(json!({"tracks": tracks.collect::<Vec<_>>()}))))
}

pub async fn recordings(State(app): State<App>, _: User, q: Params) -> ApiResult<Json<Value>> {
    // A local day has up to 25 hours.
    let (from, to) = q.range(Duration::hours(25))?;
    Ok(Json(app.store.recordings(from, to).await?.iter().map(view::recording).collect()))
}

pub async fn at(State(app): State<App>, _: User, q: Params) -> ApiResult<Json<Value>> {
    let t = q.time("t")?.ok_or_else(|| ApiError::invalid("t is missing"))?;
    let (id, offset) = app.store.recording_at(t).await?;
    Ok(Json(json!({"id": id, "offset_s": offset})))
}

/// `/api/recordings/{id}` describes, `/api/recordings/{id}.mp4` plays.
pub async fn recording(State(app): State<App>, u: User, Path(file): Path<String>, q: Params, req: Request) -> ApiResult {
    let Some(id) = file.strip_suffix(".mp4") else {
        let id = super::file_id(&file, "")?;
        return Ok(Json(view::recording(&app.store.recording(id).await?.0)).into_response());
    };
    let id: i64 = id.parse().map_err(|_| ApiError::not_found())?;
    let (row, path) = app.store.recording(id).await?;
    let download = q.flag("download");
    let range = req.headers().get(header::RANGE).and_then(|r| r.to_str().ok());
    // A player asks for many ranges; the first tells that it began.
    if range.is_none_or(|r| r.starts_with("bytes=0-")) {
        let detail = json!({"id": id, "started_at": rfc3339(row.started_at)}).to_string();
        app.audit(&u, if download { "recording_export" } else { "recording_play" }, detail).await;
    }
    let mime = "video/mp4".parse().map_err(ApiError::internal)?;
    let mut r = ServeFile::new_with_mime(&path, &mime).oneshot(req).await.into_response();
    if r.status() == 404 {
        return Err(codes::NOT_FOUND.into());
    }
    if download {
        let name = row.started_at.with_timezone(&app.timezone()).format("cctv-%Y%m%d-%H%M%S%z.mp4");
        let v = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")).map_err(ApiError::internal)?;
        r.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    Ok(r)
}

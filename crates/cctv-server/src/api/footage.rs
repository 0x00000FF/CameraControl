use super::view;
use crate::{
    App,
    auth::User,
    error::{ApiError, ApiResult, Path, codes},
    run::evidence::{digest, stamp_view, verdict},
    util::{Params, rfc3339, tidy},
};
use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderValue, header},
    response::IntoResponse,
};
use cctv_attest::Proof;
use cctv_core::config::TimestampService;
use cctv_store::{RecordingRow, Span, Stamp};
use chrono::{DateTime, Duration, Utc};
use data_encoding::{HEXLOWER, HEXLOWER_PERMISSIVE};
use serde_json::{Value, json};
use std::collections::HashMap;
use tower::ServiceExt;
use tower_http::services::ServeFile;

fn span(s: &Span) -> Value {
    json!({"started_at": rfc3339(s.started_at), "ended_at": rfc3339(s.ended_at)})
}

pub async fn timeline(State(app): State<App>, _: User, q: Params) -> ApiResult<Json<Value>> {
    let (from, to) = q.range(Duration::days(31) + Duration::hours(2))?;
    let t = app
        .store
        .timeline(from, to, &q.ids("person_id")?, &q.ids("label_id")?)
        .await?;
    let recordings = t.recordings.iter().map(|(id, s)| {
        let mut v = span(s);
        v["id"] = json!(id);
        v
    });
    let motion = t.motion.iter().map(|m| {
        json!({"started_at": rfc3339(m.started_at), "ended_at": rfc3339(m.ended_at), "peak": m.peak, "reason": m.reason})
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
    let t = q
        .time("t")?
        .ok_or_else(|| ApiError::invalid("t is missing"))?;
    Ok(super::jpeg(app.store.preview(t).await?))
}

pub async fn tracks(State(app): State<App>, _: User, q: Params) -> ApiResult<Json<Value>> {
    let (from, to) = q.range(Duration::minutes(10))?;
    let pending = app.tracks.snapshot(from, to);
    let rows = app
        .tracks
        .complete(&app.store, app.store.tracks(from, to).await?, pending);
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
    let rows = app.store.recordings(from, to).await?;
    let hashed: Vec<i64> = rows.iter().filter_map(|r| r.evidence_id).collect();
    let mut stamps: HashMap<i64, Vec<Stamp>> = HashMap::new();
    for s in app.store.stamps(&hashed).await? {
        stamps.entry(s.evidence_id).or_default().push(s);
    }
    let of = |r: &RecordingRow| {
        r.evidence_id
            .and_then(|id| stamps.get(&id))
            .map_or(&[][..], Vec::as_slice)
    };
    Ok(Json(
        rows.iter().map(|r| view::recording(r, of(r))).collect(),
    ))
}

pub async fn at(State(app): State<App>, _: User, q: Params) -> ApiResult<Json<Value>> {
    let t = q
        .time("t")?
        .ok_or_else(|| ApiError::invalid("t is missing"))?;
    let (id, offset) = app.store.recording_at(t).await?;
    Ok(Json(json!({"id": id, "offset_s": offset})))
}

fn export_name(app: &App, t: DateTime<Utc>) -> String {
    t.with_timezone(&app.timezone())
        .format("cctv-%Y%m%d-%H%M%S%z.mp4")
        .to_string()
}

fn attachment(name: &str) -> Result<HeaderValue, ApiError> {
    HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")).map_err(ApiError::internal)
}

/// Reads the file again and checks every proof.
pub async fn verify(
    State(app): State<App>,
    u: User,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let (_, file) = app.store.recording(id).await?;
    let ok = digest(&app, id, file).await.map_err(ApiError::internal)?;
    let e = app.store.evidence(id).await?.ok_or(codes::NOT_HASHED_YET)?;
    let stamps = app.store.stamps(&[e.id]).await?;
    let checked = stamps.iter().map(|s| {
        let (valid, reason) = verdict(&app, s, &e.sha256);
        let mut v = stamp_view(s);
        v["valid"] = valid.into();
        v["reason"] = json!(reason);
        v
    });
    let checked: Vec<Value> = checked.collect();
    app.audit(
        &u,
        "recording_verify",
        json!({"id": id, "sha256_ok": ok}).to_string(),
    )
    .await;
    Ok(Json(
        json!({"sha256": HEXLOWER.encode(&e.sha256), "sha256_ok": ok, "timestamps": checked}),
    ))
}

pub async fn restamp(
    State(app): State<App>,
    u: User,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    let queued = app.store.restamp(id).await?;
    app.stamp.notify_one();
    app.audit(
        &u,
        "recording_timestamp",
        json!({"id": id, "queued": queued}).to_string(),
    )
    .await;
    let (row, _) = app.store.recording(id).await?;
    let stamps = app.store.stamps(row.evidence_id.as_slice()).await?;
    Ok(Json(view::recording(&row, &stamps)))
}

pub async fn proof(State(app): State<App>, u: User, Path(id): Path<i64>) -> ApiResult {
    app.store.recording(id).await?;
    let e = app.store.evidence(id).await?.ok_or(codes::NOT_HASHED_YET)?;
    let stamps = app.store.stamps(&[e.id]).await?;
    let name = export_name(&app, e.started_at);
    let zip = {
        let name = name.clone();
        tokio::task::spawn_blocking(move || {
            let proofs: Vec<(TimestampService, Proof)> = stamps
                .into_iter()
                .filter_map(|s| Some((s.service, serde_json::from_value(s.proof?).ok()?)))
                .collect();
            let refs: Vec<_> = proofs.iter().map(|(s, p)| (s, p)).collect();
            cctv_attest::bundle(&name, &e.sha256, &refs)
        })
    };
    let zip = zip
        .await
        .map_err(ApiError::internal)?
        .map_err(ApiError::internal)?;
    app.audit(&u, "proof_export", json!({"id": id}).to_string())
        .await;
    let name = attachment(&name.replace(".mp4", "-proof.zip"))?;
    let kind = HeaderValue::from_static("application/zip");
    Ok((
        [
            (header::CONTENT_TYPE, kind),
            (header::CONTENT_DISPOSITION, name),
        ],
        zip,
    )
        .into_response())
}

/// Whether a file came from here, by the digest the browser computed.
pub async fn find(State(app): State<App>, u: User, q: Params) -> ApiResult<Json<Value>> {
    let given = q.get("sha256").and_then(|s| {
        HEXLOWER_PERMISSIVE
            .decode(s.as_bytes())
            .ok()?
            .try_into()
            .ok()
    });
    let given: [u8; 32] = given.ok_or_else(|| ApiError::invalid("sha256 must be 64 hex digits"))?;
    let found = app.store.find_digest(&given).await;
    let detail = json!({"sha256": HEXLOWER.encode(&given), "found": found.is_ok()});
    app.audit(&u, "digest_lookup", detail.to_string()).await;
    let e = found?;
    Ok(Json(view::evidence(&e, &app.store.stamps(&[e.id]).await?)))
}

pub async fn integrity(State(app): State<App>, _: User) -> ApiResult<Json<Value>> {
    let c = app.store.integrity_check().await?;
    Ok(Json(json!({
        "running": c.unchecked > 0,
        "checked": c.total - c.unchecked,
        "total": c.total,
        "mismatched": c.mismatched,
        "missing": c.missing,
    })))
}

pub async fn check_integrity(State(app): State<App>, u: User) -> ApiResult<Json<Value>> {
    let n = app.store.start_integrity_check().await?;
    app.hash.notify_one();
    app.audit(&u, "integrity_check", json!({"recordings": n}).to_string())
        .await;
    integrity(State(app), u).await
}

/// `/api/recordings/{id}` describes, `/api/recordings/{id}.mp4` plays.
pub async fn recording(
    State(app): State<App>,
    u: User,
    Path(file): Path<String>,
    q: Params,
    req: Request,
) -> ApiResult {
    let Some(id) = file.strip_suffix(".mp4") else {
        let id = super::file_id(&file, "")?;
        let (row, _) = app.store.recording(id).await?;
        let stamps = app.store.stamps(row.evidence_id.as_slice()).await?;
        return Ok(Json(view::recording(&row, &stamps)).into_response());
    };
    let id: i64 = id.parse().map_err(|_| ApiError::not_found())?;
    let (row, path) = app.store.recording(id).await?;
    let download = q.flag("download");
    let range = req
        .headers()
        .get(header::RANGE)
        .and_then(|r| r.to_str().ok());
    // A player asks for many ranges; the first tells that it began.
    if range.is_none_or(|r| r.starts_with("bytes=0-")) {
        let detail = json!({"id": id, "started_at": rfc3339(row.started_at)}).to_string();
        app.audit(
            &u,
            if download {
                "recording_export"
            } else {
                "recording_play"
            },
            detail,
        )
        .await;
    }
    let mime = "video/mp4".parse().map_err(ApiError::internal)?;
    let mut r = ServeFile::new_with_mime(&path, &mime)
        .oneshot(req)
        .await
        .into_response();
    if r.status() == 404 {
        return Err(codes::NOT_FOUND.into());
    }
    if download {
        r.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            attachment(&export_name(&app, row.started_at))?,
        );
    }
    Ok(r)
}

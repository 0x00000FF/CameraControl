use super::view;
use crate::{App, auth::User, error::ApiResult, util::{Params, rfc3339, tidy}};
use axum::{Json, extract::State};
use cctv_store::{Disk, RecordingStats, Today};
use chrono::{DateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::{Value, json};
use std::{
    sync::{Mutex, atomic::Ordering},
    time::{Duration, Instant},
};

/// What takes a query or a look at the disk; kept while either is away.
#[derive(Clone, Default)]
struct Slow {
    at: Option<Instant>,
    disk: Option<Disk>,
    recordings: RecordingStats,
    today: Today,
    /// Start of the file being written.
    open_since: Option<DateTime<Utc>>,
}
#[derive(Default)]
pub struct Cache(Mutex<Slow>);

/// Midnight where the camera is, or the first moment after it on days that
/// begin with a clock change.
pub fn midnight(now: DateTime<Utc>, tz: Tz) -> DateTime<Utc> {
    let day = now.with_timezone(&tz).date_naive();
    (0..24)
        .find_map(|h| tz.from_local_datetime(&day.and_time(NaiveTime::from_hms_opt(h, 0, 0)?)).earliest())
        .map_or(now, |t| t.to_utc())
}

async fn slow(app: &App) -> Slow {
    let get = || app.status.0.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = get().clone();
    if s.at.is_some_and(|t| t.elapsed() < Duration::from_millis(1500)) {
        return s;
    }
    let since = midnight(Utc::now(), app.timezone());
    let all = async { tokio::join!(app.store.disk(), app.store.recording_stats(), app.store.today(since), app.store.open_recording()) };
    if let Ok((disk, recordings, today, open)) = tokio::time::timeout(Duration::from_secs(3), all).await {
        s.disk = disk.ok();
        s.recordings = recordings.unwrap_or(s.recordings);
        s.today = today.unwrap_or(s.today);
        s.open_since = open.ok().flatten();
    }
    s.at = Some(Instant::now());
    *get() = s.clone();
    s
}

pub fn missing(s: &cctv_core::config::Settings) -> Vec<&'static str> {
    let mut m = vec![];
    if s.camera.device.is_none() {
        m.push("camera.device");
    }
    if s.storage.data_dir.is_none() {
        m.push("storage.data_dir");
    }
    m
}

pub async fn status(app: &App) -> Value {
    let slow = slow(app).await;
    let s = &app.settings.load().0;
    let mut capture = json!(*app.hub.stats.borrow());
    let mut recording = json!(s.recording);
    let open = slow.open_since.filter(|_| capture["recording"] == true);
    recording["current_started_at"] = json!(open.map(rfc3339));
    let backup = app.backups.get();
    capture["error"] = json!(app.supervisor.capture_error());
    tidy(json!({
        "capture": capture,
        "recording": recording,
        "motion": *app.hub.motion.borrow(),
        "vision": {
            "enabled": s.vision.enabled,
            "ok": app.hub.vision_ok.load(Ordering::Relaxed),
            "avg_ms": app.hub.vision_ms(),
        },
        "storage": {
            "total_bytes": slow.disk.as_ref().map_or(0, |d| d.total),
            "free_bytes": slow.disk.as_ref().map_or(0, |d| d.free),
            "recordings_bytes": slow.recordings.bytes,
            "oldest_at": slow.recordings.oldest_at.map(rfc3339),
            "retention_days": s.storage.retention_days,
            "error": app.supervisor.storage_error(),
            // Interrupted recordings that could not be repaired.
            "broken_files": app.store.broken_files(),
        },
        "backup": {"last_at": backup.last_at.map(rfc3339), "error": backup.error},
        "uptime_s": app.started.elapsed().as_secs(),
        "today": {
            "in": slow.today.entered,
            "out": slow.today.left,
            "unknown_direction": slow.today.unknown,
            "unregistered": slow.today.unregistered,
        },
        "camera": {
            "name": s.camera.name,
            "width": s.camera.width,
            "height": s.camera.height,
            "fps": s.camera.fps,
            "door": s.camera.door,
        },
        "missing": missing(s),
    }))
}

pub async fn show(State(app): State<App>, _: User) -> Json<Value> {
    Json(status(&app).await)
}

pub async fn message(app: &App) -> String {
    let mut v = status(app).await;
    v["type"] = "status".into();
    v.to_string()
}

/// To every open event stream, every two seconds.
pub async fn broadcast(app: App) {
    while !app.stop.is_cancelled() {
        if app.hub.events.receiver_count() > 0 {
            app.hub.publish(message(&app).await);
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

pub async fn audit(State(app): State<App>, _: User, q: Params) -> ApiResult<Json<Value>> {
    let limit = q.number("limit")?.unwrap_or(50).clamp(1, 200);
    let mut rows = app.store.audit_log(q.number("cursor")?, limit + 1).await?;
    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let next = rows.last().filter(|_| more).map(|r| r.id.to_string());
    Ok(Json(json!({"items": rows.iter().map(view::audit).collect::<Vec<_>>(), "next_cursor": next})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midnights() {
        let at = |s: &str, tz| midnight(s.parse().unwrap(), tz).to_rfc3339();
        assert_eq!(at("2026-12-22T16:00:00Z", chrono_tz::Asia::Seoul), "2026-12-22T15:00:00+00:00");
        // Clocks went from 00:00 to 01:00 that day.
        assert_eq!(at("2018-11-04T12:00:00Z", chrono_tz::America::Sao_Paulo), "2018-11-04T03:00:00+00:00");
    }
}

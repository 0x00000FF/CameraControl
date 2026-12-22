//! Backups, the recovery key and the pause of deletion.
use crate::{
    App,
    auth::{Recent, User},
    error::{ApiError, ApiResult, codes},
    reinstall::would_delete,
    run::backup,
    util::rfc3339,
};
use axum::{Json, extract::State};
use chrono::{Duration, Utc};
use serde_json::{Value, json};

pub async fn backups(State(app): State<App>, _: User) -> ApiResult<Json<Value>> {
    let all = app.store.backups().await?;
    let items: Vec<Value> = all
        .iter()
        .map(|b| json!({"name": b.name, "at": rfc3339(b.at), "bytes": b.bytes, "ok": b.ok}))
        .collect();
    Ok(Json(
        json!({"items": items, "last_error": app.backups.get().error}),
    ))
}

pub async fn back_up(State(app): State<App>, u: User) -> ApiResult<Json<Value>> {
    // On its own, so that a browser that leaves does not stop it.
    let a = app.clone();
    let work = tokio::spawn(async move {
        let made = backup::make(&a).await;
        let detail = match &made {
            Ok(b) => json!({"name": b.name}),
            Err(e) => json!({"error": e.problem().code}),
        };
        a.audit(&u, "backup", detail.to_string()).await;
        made.map(|_| u)
    });
    let u = work.await.map_err(ApiError::internal)??;
    backups(State(app), u).await
}

/// Nobody should come upon it at a desk left alone for a minute.
pub async fn recovery_key(State(app): State<App>, u: User) -> ApiResult<Json<Value>> {
    if Utc::now() - u.auth_at > Duration::minutes(1) {
        return Err(codes::REAUTH_REQUIRED.into());
    }
    let key = app.store.recovery_key().await?;
    app.audit(&u, "recovery_key", "").await;
    Ok(Json(json!({ "recovery_key": *key.text() })))
}

pub async fn retention(State(app): State<App>, _: User) -> ApiResult<Json<Value>> {
    let hold = app.store.hold().await?;
    let w = app.store.would_delete(Utc::now()).await?;
    Ok(Json(json!({
        "paused": hold.is_some(),
        "reason": hold.map(|h| h.reason.as_str()),
        "would_delete": would_delete(&w),
    })))
}

pub async fn pause(State(app): State<App>, Recent(u): Recent) -> ApiResult<Json<Value>> {
    app.store.pause_retention().await?;
    app.audit(&u, "retention_pause", "").await;
    retention(State(app), u).await
}

pub async fn resume(State(app): State<App>, Recent(u): Recent) -> ApiResult<Json<Value>> {
    let w = app.store.would_delete(Utc::now()).await?;
    app.store.resume_retention().await?;
    app.audit(&u, "retention_resume", would_delete(&w).to_string())
        .await;
    retention(State(app), u).await
}

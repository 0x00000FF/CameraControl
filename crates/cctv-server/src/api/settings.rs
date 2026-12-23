use super::status::missing;
use crate::{
    App,
    auth::{Recent, User},
    error::{ApiError, ApiResult, Body, Fields, Problem, codes},
    login,
    run::supervisor::affected,
    util::Params,
    validate,
};
use axum::{Json, extract::State};
use cctv_core::config::{Config, Settings, system_timezone};
use cctv_store::NewAudit;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

pub async fn show(State(app): State<App>, _: User) -> Json<Value> {
    let now = app.settings.load();
    Json(json!({
        "settings": login::shown(&now.0),
        "version": now.1,
        "system_timezone": system_timezone().name(),
        "missing": missing(&now.0),
    }))
}

#[derive(Deserialize)]
pub struct Change {
    version: i64,
    settings: Value,
}

fn field(name: &str, p: Problem) -> ApiError {
    ApiError::fields(Fields::from([(name.to_owned(), p)]))
}

pub async fn update(
    State(app): State<App>,
    Recent(u): Recent,
    q: Params,
    Body(b): Body<Change>,
) -> ApiResult<Json<Value>> {
    let current = app.settings.load_full();
    // Before stored secrets are filled in.
    if b.version != current.1 {
        return Err(codes::VERSION_CONFLICT.into());
    }
    let new = login::read_settings(b.settings, &current.0).map_err(ApiError::fields)?;
    let force = q.flag("force");
    // On its own, so that a browser that leaves does not stop it halfway.
    let work = tokio::spawn(apply(app, u, b.version, new, force));
    work.await.map_err(ApiError::internal)?.map(Json)
}

async fn apply(
    app: App,
    u: User,
    version: i64,
    new: Settings,
    force: bool,
) -> Result<Value, ApiError> {
    let mut running = app.supervisor.running.lock().await;
    let current = app.settings.load_full();
    let (old, now) = (&current.0, current.1);
    if version != now || app.store.settings().await?.1 != now {
        return Err(codes::VERSION_CONFLICT.into());
    }
    let (a, o, n) = (app.clone(), old.clone(), new.clone());
    let bad = tokio::task::spawn_blocking(move || {
        validate::settings(&*a.devices, a.store.roots(), &o, &n)
    });
    let bad = bad.await.map_err(ApiError::internal)?;
    if !bad.is_empty() {
        return Err(ApiError::fields(bad));
    }

    let what = affected(old, &new);
    let moved = new.storage.data_dir != old.storage.data_dir;
    if moved
        && let Some(dir) = &new.storage.data_dir
        && let Err(e) = app.store.use_directory(dir).await
    {
        reselect(&app, old).await;
        let e = ApiError::from(e);
        let outage = e.problem().code == codes::DATABASE_UNAVAILABLE.code;
        return Err(if outage {
            e
        } else {
            field("storage.data_dir", e.into_problem())
        });
    }
    running.switch(&app, &new, what).await;
    // Without a disk nothing can start, which says nothing about the camera.
    let testable =
        Config::assemble(&app.boot, &new).is_some() && app.supervisor.storage_error().is_none();
    let mut failed = None;
    if what.prove && !force && testable && !running.proves_itself(&app).await {
        let why = app
            .supervisor
            .capture_error()
            .and_then(|p| p.params.get("detail")?.as_str().map(str::to_owned));
        failed = Some(ApiError::from(codes::CAMERA_FAILED).with(
            "detail",
            why.unwrap_or_else(|| "No picture within 10 s.".into()),
        ));
    }
    if failed.is_none() {
        let detail = validate::changes(old, &new).to_string();
        let audit = NewAudit {
            username: Some(u.name.clone()),
            action: "settings_update",
            detail,
            ip: Some(u.ip.to_string()),
        };
        match app.store.save_settings(version, &new, audit).await {
            Ok(v) => {
                app.store.configure(&new);
                app.settings.store(Arc::new((new.clone(), v)));
                app.stamp.notify_one();
                let mut restarted = vec![];
                if what.capture {
                    restarted.push("capture");
                }
                if what.vision {
                    restarted.push("vision");
                }
                return Ok(
                    json!({"settings": login::shown(&new), "version": v, "restarted": restarted}),
                );
            }
            Err(e) => failed = Some(e.into()),
        }
    }
    if moved {
        reselect(&app, old).await;
    }
    running.switch(&app, old, what).await;
    Err(failed.unwrap_or_else(|| codes::INTERNAL.into()))
}

/// Back to the directory in the old settings.
async fn reselect(app: &App, old: &Settings) {
    let back = match &old.storage.data_dir {
        Some(d) => app.store.use_directory(d).await,
        None => {
            app.store.use_no_directory();
            Ok(())
        }
    };
    if let Err(e) = back {
        tracing::error!("returning to the old storage directory: {e:#}");
    }
}

async fn blocking<T: Send + 'static>(
    app: &App,
    f: impl FnOnce(&App) -> T + Send + 'static,
) -> Result<T, ApiError> {
    let app = app.clone();
    tokio::task::spawn_blocking(move || f(&app))
        .await
        .map_err(ApiError::internal)
}

pub async fn cameras(State(app): State<App>, _: User) -> ApiResult<Json<Value>> {
    Ok(Json(json!(blocking(&app, |a| a.devices.cameras()).await?)))
}

/// The camera of the settings, or with `?device=` another one that exists.
async fn camera(app: &App, q: &Params) -> Result<PathBuf, ApiError> {
    let chosen = app.settings.load().0.camera.device.clone();
    let Some(d) = q.get("device").map(PathBuf::from) else {
        return chosen.ok_or_else(|| codes::UNKNOWN_CAMERA.into());
    };
    if Some(&d) == chosen.as_ref()
        || blocking(app, |a| a.devices.cameras())
            .await?
            .iter()
            .any(|c| c.device == d)
    {
        return Ok(d);
    }
    Err(codes::UNKNOWN_CAMERA.into())
}

pub async fn controls(State(app): State<App>, _: User, q: Params) -> ApiResult<Json<Value>> {
    let d = camera(&app, &q).await?;
    let c = blocking(&app, move |a| a.devices.controls(&d)).await?;
    Ok(Json(c.map_err(|e| {
        ApiError::detail(codes::CAMERA_UNAVAILABLE, e)
    })?))
}

pub async fn set_controls(
    State(app): State<App>,
    Recent(u): Recent,
    q: Params,
    Body(values): Body<BTreeMap<String, i64>>,
) -> ApiResult<Json<Value>> {
    let d = camera(&app, &q).await?;
    let detail = json!(values).to_string();
    let at = d.clone();
    let done = blocking(&app, move |a| a.devices.set_controls(&at, &values)).await?;
    done.map_err(|e| ApiError::detail(codes::CONTROL_FAILED, e))?;
    app.audit(&u, "camera_controls", detail).await;
    let c = blocking(&app, move |a| a.devices.controls(&d)).await?;
    Ok(Json(c.map_err(|e| {
        ApiError::detail(codes::CAMERA_UNAVAILABLE, e)
    })?))
}

#[derive(Default)]
pub struct EncoderCache(tokio::sync::Mutex<Option<(Instant, Value)>>);

pub async fn encoders(State(app): State<App>, _: User) -> ApiResult<Json<Value>> {
    let mut kept = app.encoders.0.lock().await;
    if let Some((at, v)) = &*kept
        && at.elapsed() < Duration::from_secs(300)
    {
        return Ok(Json(v.clone()));
    }
    let all = blocking(&app, |a| a.devices.encoders(&a.boot)).await?;
    let v: Value = all
        .into_iter()
        .map(|e| {
            json!({
                "encoder": e.encoder, "codec": e.codec, "available": e.available,
                "reason": e.reason.map(|r| Problem::detail(codes::ENCODER_UNAVAILABLE, r)),
            })
        })
        .collect();
    *kept = Some((Instant::now(), v.clone()));
    Ok(Json(v))
}

pub async fn volumes(State(app): State<App>, _: User) -> ApiResult<Json<Value>> {
    let all = blocking(&app, |a| a.store.roots().volumes()).await?;
    let show = |v: &cctv_store::Volume| json!({"path": v.path, "fs": v.fs, "total_bytes": v.total, "free_bytes": v.free, "writable": v.writable});
    Ok(Json(all.iter().map(show).collect()))
}

fn directory(d: &cctv_store::Directory) -> Value {
    json!({"name": d.name, "path": d.path, "writable": d.writable})
}

pub async fn directories(State(app): State<App>, _: User, q: Params) -> ApiResult<Json<Value>> {
    let path = PathBuf::from(
        q.get("path")
            .ok_or_else(|| ApiError::invalid("path is missing"))?,
    );
    let all = blocking(&app, move |a| a.store.roots().list(&path)).await??;
    Ok(Json(all.iter().map(directory).collect()))
}

#[derive(Deserialize)]
pub struct NewDirectory {
    path: PathBuf,
}

pub async fn create_directory(
    State(app): State<App>,
    Recent(u): Recent,
    Body(b): Body<NewDirectory>,
) -> ApiResult<Json<Value>> {
    let path = b.path.clone();
    let d = blocking(&app, move |a| a.store.roots().create(&path)).await??;
    app.audit(&u, "directory_create", shown(&d.path)).await;
    Ok(Json(directory(&d)))
}

fn shown(p: &Path) -> String {
    json!({"path": p}).to_string()
}

pub async fn timestamp_presets(_: User) -> Json<Value> {
    Json(json!(cctv_attest::presets()))
}

/// Has a random digest stamped.
pub async fn timestamp_test(
    State(app): State<App>,
    u: User,
    Body(b): Body<Value>,
) -> ApiResult<Json<Value>> {
    let url = b["url"].as_str().unwrap_or_default().to_owned();
    let s = login::read_service(b, &app.settings.load().0);
    let s = s.and_then(|s| {
        let bad = validate::service(&s);
        if bad.is_empty() { Ok(s) } else { Err(bad) }
    });
    let began = Instant::now();
    let result = match s {
        Err(bad) => Err(bad
            .into_values()
            .next()
            .unwrap_or(Problem::new(codes::INVALID_VALUE))),
        Ok(s) => {
            let work = tokio::time::timeout(
                Duration::from_secs(25),
                app.attest.stamp(&s, &crate::util::random()),
            )
            .await;
            let work = work.unwrap_or_else(|_| {
                Err(cctv_attest::Reason::Timeout {
                    host: s.url.clone(),
                })
            });
            work.map_err(|e| Problem::from(&e))
        }
    };
    let ms = began.elapsed().as_millis() as u64;
    app.audit(
        &u,
        "timestamp_test",
        json!({"url": url, "ok": result.is_ok()}).to_string(),
    )
    .await;
    let time = result
        .as_ref()
        .ok()
        .and_then(|p| p.time)
        .map(crate::util::rfc3339);
    Ok(Json(
        json!({"ok": result.is_ok(), "time": time, "latency_ms": ms, "error": result.err()}),
    ))
}

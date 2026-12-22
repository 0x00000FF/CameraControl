//! /api/install, reached through HAProxy over a Unix socket.
use crate::{
    checks, disks,
    host::Host,
    paths::{self, Use},
    problem::{ApiError, problem},
    wizard::{Change, Given, Wizard},
};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Query, Request, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{Next, from_fn_with_state},
    response::{
        IntoResponse, Response, Sse,
        sse::{Event, KeepAlive},
    },
    routing::{get, post, put},
};
use futures_util::stream;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{net::IpAddr, path::PathBuf, sync::Arc, time::Duration};
use zeroize::Zeroizing;

type App = Arc<Wizard>;
type Result<T, E = ApiError> = std::result::Result<T, E>;
const COOKIE: &str = "cctv_install";

pub fn router(w: App) -> Router {
    let inner = Router::new()
        .route("/state", get(state))
        .route("/checks", get(check_host))
        .route("/license", get(async || include_str!("../../../LICENSE")))
        .route("/choices", put(choose))
        .route("/volumes", get(volumes))
        .route("/directories", get(directories))
        .route("/directory", post(check_directory))
        .route("/inspection", get(inspection).post(inspect))
        .route("/run", post(run))
        .route("/events", get(events))
        .route("/recovery-key", get(recovery_key))
        .route("/recovery-key/stored", post(recovery_key_stored))
        .route("/finish", post(finish))
        .layer(from_fn_with_state(w.clone(), signed_in));
    Router::new()
        .route(
            "/api/install",
            get(async || Json(json!({ "pending": true }))),
        )
        .route("/api/install/session", post(sign_in))
        .nest("/api/install", inner)
        .fallback(async || {
            ApiError(
                StatusCode::NOT_FOUND,
                problem("not_found", "no such address"),
                None,
            )
        })
        .layer(from_fn_with_state(w.clone(), same_origin))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(w)
}

fn text<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name)?.to_str().ok()
}

/// Names under which this may be opened. Another name leading here belongs to
/// someone else's page, trying to act through the browser.
fn is_own_name(host: &Host, authority: &str) -> bool {
    let name = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => authority.split(':').next().unwrap_or(""),
    };
    let name = name.to_ascii_lowercase();
    name == "localhost"
        || name.parse::<IpAddr>().is_ok()
        || name.ends_with(".ts.net")
        || (!host.name.is_empty() && name == host.name.to_ascii_lowercase())
}

async fn same_origin(State(w): State<App>, r: Request, next: Next) -> Response {
    let h = r.headers();
    let host = text(h, "host").unwrap_or("");
    let own = is_own_name(&w.host, host);
    let origin = h.get(header::ORIGIN).map(|o| {
        o.to_str()
            .ok()
            .and_then(|o| o.split_once("://"))
            .is_some_and(|(_, o)| o == host)
    });
    let site = text(h, "sec-fetch-site").is_none_or(|s| s == "same-origin" || s == "none");
    let reads = matches!(*r.method(), Method::GET | Method::HEAD);
    if !own || !site || !origin.unwrap_or(reads) {
        return ApiError(
            StatusCode::FORBIDDEN,
            problem("wrong_origin", "not allowed from this address"),
            None,
        )
        .into_response();
    }
    let mut response = next.run(r).await;
    let set = [
        (header::CACHE_CONTROL, "no-store"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    response
        .headers_mut()
        .extend(set.map(|(k, v)| (k, HeaderValue::from_static(v))));
    response
}

async fn signed_in(State(w): State<App>, r: Request, next: Next) -> Response {
    let cookies = r
        .headers()
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|c| c.to_str().ok())
        .flat_map(|c| c.split("; "));
    if cookies
        .filter_map(|c| c.strip_prefix(COOKIE)?.strip_prefix('='))
        .any(|s| w.is_signed_in(s))
    {
        return next.run(r).await;
    }
    ApiError(
        StatusCode::UNAUTHORIZED,
        problem("token_needed", "enter the installation token"),
        None,
    )
    .into_response()
}

fn body<T>(b: Result<Json<T>, JsonRejection>) -> Result<T> {
    // The error could quote what was sent.
    b.map(|Json(b)| b).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            problem("bad_request", "unreadable request"),
            None,
        )
    })
}

/// Disk access can hang on network shares; it must not hold up the rest.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    let limit = Duration::from_secs(20);
    match tokio::time::timeout(limit, tokio::task::spawn_blocking(f)).await {
        Ok(Ok(t)) => Ok(t),
        _ => Err(ApiError(
            StatusCode::GATEWAY_TIMEOUT,
            problem("disk_silent", "the disk does not answer"),
            None,
        )),
    }
}

#[derive(Deserialize)]
struct Token {
    token: Zeroizing<String>,
}

async fn sign_in(
    State(w): State<App>,
    h: HeaderMap,
    b: Result<Json<Token>, JsonRejection>,
) -> Result<Response> {
    let b = body(b)?;
    // The last address is the one HAProxy added.
    let who = h
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .and_then(|f| f.to_str().ok())
        .and_then(|f| f.rsplit(',').next())
        .unwrap_or("")
        .trim()
        .to_owned();
    let allowed = w
        .throttle
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attempt(&who);
    if let Err(wait) = allowed {
        let s = wait.as_secs_f64().ceil() as u64;
        let p = problem("throttled", format!("too many attempts; wait {s} s")).with("seconds", s);
        return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, p, Some(s)));
    }
    let Some(session) = w.sign_in(&b.token).map_err(crate::problem::Problem::from)? else {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            problem("invalid_token", "wrong installation token"),
            None,
        ));
    };
    w.throttle
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .success(&who);
    let secure = if text(&h, "x-forwarded-proto") == Some("https") {
        "; Secure"
    } else {
        ""
    };
    let cookie =
        format!("{COOKIE}={session}; Path=/api/install; HttpOnly; SameSite=Strict{secure}");
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

/// Where the page was opened. A proxy with HTTPS, such as `tailscale serve`,
/// keeps the name in Host and says so.
fn page(h: &HeaderMap) -> Option<String> {
    let scheme = if text(h, "x-forwarded-proto") == Some("https") {
        "https"
    } else {
        "http"
    };
    Some(format!("{scheme}://{}", text(h, "host")?))
}

async fn state(State(w): State<App>, h: HeaderMap) -> Result<Json<Value>> {
    Ok(Json(blocking(move || w.state(page(&h).as_deref())).await?))
}

async fn check_host(State(w): State<App>) -> Json<Value> {
    Json(json!({ "checks": checks::all(&w.host).await }))
}

async fn choose(
    State(w): State<App>,
    h: HeaderMap,
    b: Result<Json<Change>, JsonRejection>,
) -> Result<Json<Value>> {
    let b = body(b)?;
    let state = blocking(move || w.change(b).map(|()| w.state(page(&h).as_deref()))).await??;
    Ok(Json(state))
}

async fn volumes(State(w): State<App>) -> Result<Json<Value>> {
    Ok(Json(json!(
        blocking(move || disks::volumes(&w.host.root)).await?
    )))
}

#[derive(Deserialize)]
struct At {
    path: PathBuf,
}

async fn directories(State(w): State<App>, Query(q): Query<At>) -> Result<Json<Value>> {
    let (path, directories) = blocking(move || paths::list(&w.host, &q.path)).await??;
    Ok(Json(json!({ "path": path, "directories": directories })))
}

#[derive(Deserialize)]
struct Wanted {
    #[serde(rename = "use")]
    used: Use,
    path: PathBuf,
}

async fn check_directory(
    State(w): State<App>,
    b: Result<Json<Wanted>, JsonRejection>,
) -> Result<Json<Value>> {
    let b = body(b)?;
    Ok(Json(json!(
        blocking(move || w.check(b.used, &b.path)).await??
    )))
}

#[derive(Deserialize)]
struct Inspect {
    recovery_key: Option<Zeroizing<String>>,
}

async fn inspect(
    State(w): State<App>,
    b: Result<Json<Inspect>, JsonRejection>,
) -> Result<StatusCode> {
    let b = body(b)?;
    w.inspect(b.recovery_key)?;
    Ok(StatusCode::ACCEPTED)
}

async fn inspection(State(w): State<App>) -> Json<Value> {
    Json(w.inspection())
}

#[derive(Deserialize)]
struct Run {
    password: Option<Zeroizing<String>>,
    recovery_key: Option<Zeroizing<String>>,
    #[serde(default)]
    again: bool,
}

async fn run(
    State(w): State<App>,
    h: HeaderMap,
    b: Result<Json<Run>, JsonRejection>,
) -> Result<StatusCode> {
    let b = body(b)?;
    // Behind another proxy the scheme in Origin is still the one in use.
    let origin = text(&h, "origin").map(str::to_owned);
    // tokio::spawn needs the runtime's context, which blocking threads have.
    blocking(move || {
        w.run(
            Given {
                password: b.password,
                recovery_key: b.recovery_key,
            },
            b.again,
            origin.as_deref(),
        )
    })
    .await??;
    Ok(StatusCode::ACCEPTED)
}

async fn events(
    State(w): State<App>,
    h: HeaderMap,
) -> Sse<impl stream::Stream<Item = Result<Event, axum::Error>>> {
    let seen = text(&h, "last-event-id")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let changes = w.runner.follow();
    let events = stream::unfold(
        (w, changes, seen, true),
        |(w, mut changes, mut seen, first)| async move {
            if !first {
                changes.changed().await.ok()?;
                // Builds print fast; the page needs a few updates a second.
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            changes.mark_unchanged();
            let log = w.runner.log_after(seen);
            seen = log.last().map_or(seen, |l| l.seq);
            let event = Event::default().id(seen.to_string()).json_data(
                json!({ "progress": w.runner.progress(), "log": log, "now": crate::run::now_ms() }),
            );
            Some((event, (w, changes, seen, false)))
        },
    );
    Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}

async fn recovery_key(State(w): State<App>) -> Json<Value> {
    Json(json!({ "recovery_key": w.recovery_key().as_ref().map(|k| k.as_str()) }))
}

async fn recovery_key_stored(State(w): State<App>) -> StatusCode {
    w.recovery_key_stored();
    StatusCode::NO_CONTENT
}

async fn finish(State(w): State<App>) -> Result<StatusCode> {
    w.close()?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let t = tempfile::tempdir().unwrap();
        let mut h = crate::host::tests::host(t.path());
        h.name = "Recorder".into();
        for good in [
            "localhost:8000",
            "127.0.0.1",
            "[::1]:8000",
            "192.168.0.4:8000",
            "recorder:8000",
            "recorder.tail1.ts.net",
        ] {
            assert!(is_own_name(&h, good), "{good}");
        }
        for bad in [
            "",
            "evil.example",
            "localhost.evil.example:8000",
            "ts.net.evil.example",
        ] {
            assert!(!is_own_name(&h, bad), "{bad}");
        }
    }
}

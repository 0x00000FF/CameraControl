//! Routes of docs/API.md.
pub mod footage;
pub mod keep;
pub mod live;
pub mod passages;
pub mod people;
pub mod security;
pub mod session;
pub mod settings;
pub mod status;
pub mod view;

use crate::{
    App, auth,
    error::{ApiError, codes},
};
use axum::{
    Router,
    extract::{DefaultBodyLimit, Request},
    http::{HeaderName, HeaderValue, header},
    middleware::{Next, from_fn, from_fn_with_state},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post, put},
};
use std::time::Duration;
use tower_http::{catch_panic::CatchPanicLayer, compression::CompressionLayer};

pub const MAX_BODY: usize = 64 * 1024;
pub const MAX_UPLOAD: usize = 20 * 1024 * 1024;

pub fn router(app: App) -> Router {
    let uploads = Router::new()
        .route(
            "/api/people/{id}/faces",
            get(people::faces).post(people::add_face),
        )
        .route("/api/faces/search", post(people::search))
        .layer(DefaultBodyLimit::max(MAX_UPLOAD));
    // Long lists of similar entries, a tenth of the size when compressed.
    let lists = Router::new()
        .route("/api/passages", get(passages::list))
        .route("/api/people", get(people::list).post(people::create))
        .route("/api/timeline", get(footage::timeline))
        .route("/api/tracks", get(footage::tracks))
        .route("/api/recordings", get(footage::recordings))
        .layer(CompressionLayer::new());
    Router::new()
        .route(
            "/api/session",
            get(session::show)
                .post(session::sign_in)
                .delete(session::sign_out),
        )
        .route("/api/session/totp", post(session::totp))
        .route("/api/session/recovery", post(session::recovery))
        .route(
            "/api/session/passkey/options",
            post(session::passkey_options),
        )
        .route("/api/session/passkey", post(session::passkey))
        .route("/api/setup", post(session::setup))
        .route("/api/password", put(session::change_password))
        .route("/api/security", get(security::show))
        .route("/api/security/reauth", post(security::reauth))
        .route(
            "/api/security/reauth/options",
            post(security::reauth_options),
        )
        .route("/api/security/totp", delete(security::totp_off))
        .route("/api/security/totp/begin", post(security::totp_begin))
        .route("/api/security/totp/confirm", post(security::totp_confirm))
        .route(
            "/api/security/recovery-codes",
            post(security::recovery_codes),
        )
        .route(
            "/api/security/passkeys/options",
            post(security::passkey_options),
        )
        .route("/api/security/passkeys", post(security::passkey_add))
        .route(
            "/api/security/passkeys/{id}",
            patch(security::passkey_rename).delete(security::passkey_delete),
        )
        .route("/api/security/recovery-key", post(keep::recovery_key))
        .route("/api/backups", get(keep::backups).post(keep::back_up))
        .route("/api/retention", get(keep::retention))
        .route("/api/retention/pause", post(keep::pause))
        .route("/api/retention/resume", post(keep::resume))
        .route("/api/status", get(status::show))
        .route("/api/live", get(live::video))
        .route("/api/live/snapshot.jpg", get(live::snapshot))
        .route("/api/events", get(live::events))
        .route("/api/passages.csv", get(passages::csv))
        .route(
            "/api/passages/{id}",
            get(passages::show)
                .patch(passages::update)
                .delete(passages::remove),
        )
        .route("/api/passages/{id}/face.jpg", get(passages::face))
        .route("/api/passages/{id}/snapshot.jpg", get(passages::snapshot))
        .route(
            "/api/labels",
            get(people::labels).post(people::create_label),
        )
        .route(
            "/api/labels/{id}",
            patch(people::update_label).delete(people::delete_label),
        )
        .route(
            "/api/people/{id}",
            get(people::show)
                .patch(people::update)
                .delete(people::remove),
        )
        .route("/api/people/{id}/labels", put(people::set_labels))
        .route("/api/people/{id}/register", post(people::register))
        .route("/api/people/{id}/merge", post(people::merge))
        .route("/api/people/{id}/faces/{face}", delete(people::delete_face))
        .route("/api/faces/{file}", get(people::face_image))
        .route("/api/timeline/thumb.jpg", get(footage::thumb))
        .route("/api/recordings/at", get(footage::at))
        .route("/api/recordings/{id}", get(footage::recording))
        .route("/api/recordings/{id}/verify", post(footage::verify))
        .route("/api/recordings/{id}/timestamp", post(footage::restamp))
        .route("/api/recordings/{id}/proof.zip", get(footage::proof))
        .route("/api/verify", get(footage::find))
        .route(
            "/api/integrity",
            get(footage::integrity).post(footage::check_integrity),
        )
        .route(
            "/api/settings/timestamp-presets",
            get(settings::timestamp_presets),
        )
        .route(
            "/api/settings/timestamp-test",
            post(settings::timestamp_test),
        )
        .route("/api/settings", get(settings::show).put(settings::update))
        .route("/api/settings/cameras", get(settings::cameras))
        .route(
            "/api/settings/camera/controls",
            get(settings::controls).put(settings::set_controls),
        )
        .route("/api/settings/encoders", get(settings::encoders))
        .route("/api/settings/storage/volumes", get(settings::volumes))
        .route(
            "/api/settings/storage/directories",
            get(settings::directories).post(settings::create_directory),
        )
        .route("/api/audit", get(status::audit))
        .merge(lists)
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .merge(uploads)
        .fallback(async || ApiError::not_found())
        .method_not_allowed_fallback(async || ApiError::from(codes::METHOD_NOT_ALLOWED))
        .layer(from_fn_with_state(app.clone(), auth::check_origin))
        .layer(from_fn(limit_time))
        .layer(CatchPanicLayer::custom(|_| {
            ApiError::internal("a handler panicked").into_response()
        }))
        .layer(from_fn(headers))
        .with_state(app)
}

/// Until the answer begins; its body may take longer. Changing settings
/// stops, starts and tries the camera, maybe twice; a backup copies a lot.
async fn limit_time(req: Request, next: Next) -> Response {
    let limit = if matches!(req.uri().path(), "/api/settings" | "/api/backups") {
        90
    } else {
        30
    };
    match tokio::time::timeout(Duration::from_secs(limit), next.run(req)).await {
        Ok(r) => r,
        Err(_) => ApiError::from(codes::TIMEOUT).into_response(),
    }
}

async fn headers(req: Request, next: Next) -> Response {
    let mut r = next.run(req).await;
    let h = r.headers_mut();
    for (name, value) in [
        // Answers are data and pictures, never pages.
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; frame-ancestors 'none'; sandbox",
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "same-origin"),
        (
            HeaderName::from_static("cross-origin-resource-policy"),
            "same-origin",
        ),
    ] {
        h.insert(name, HeaderValue::from_static(value));
    }
    // Erased faces must not live on in a browser's cache.
    h.entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    r
}

pub fn jpeg(data: Vec<u8>) -> Response {
    ([(header::CONTENT_TYPE, "image/jpeg")], data).into_response()
}

/// `123.jpg` with the extension wanted.
pub fn file_id(file: &str, extension: &str) -> Result<i64, ApiError> {
    file.strip_suffix(extension)
        .and_then(|s| s.parse().ok())
        .ok_or_else(ApiError::not_found)
}

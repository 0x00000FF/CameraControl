use crate::{
    App,
    auth::{self, ClientIp, PENDING, SESSION, User, password, throttle::Attempt, totp as otp},
    error::{ApiError, ApiResult, Body, codes},
    util,
};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{AppendHeaders, IntoResponse, Response},
};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::IpAddr;
use webauthn_rs::prelude::{Passkey, PublicKeyCredential};

pub const MIN_PASSWORD: usize = 10;
const MAX_PASSWORD: usize = 256;

pub async fn show(State(app): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    let session = match auth::cookie(&h, SESSION) {
        Some(t) => app.store.session(util::sha256(t)).await?,
        None => None,
    };
    let setup_required = session.is_none() && !app.store.has_users().await?;
    Ok(Json(json!({
        "authenticated": session.is_some(),
        "setup_required": setup_required,
        "username": session.map(|s| s.username),
        "timezone": app.timezone().name(),
        "camera_name": app.settings.load().0.camera.name,
        "passkeys_available": app.auth.passkeys.unavailable_reason().is_none(),
    })))
}

fn wrong_login() -> ApiError {
    ApiError::from(codes::INVALID_CREDENTIALS)
}

pub fn wrong_code() -> ApiError {
    ApiError::from(codes::INVALID_CODE)
}

pub fn check_new_password(p: &str) -> Result<(), ApiError> {
    let n = p.chars().count();
    if n > MAX_PASSWORD {
        return Err(ApiError::from(codes::PASSWORD_TOO_LONG).with("max", MAX_PASSWORD));
    }
    if n < MIN_PASSWORD {
        return Err(ApiError::from(codes::WEAK_PASSWORD).with("min", MIN_PASSWORD));
    }
    Ok(())
}

/// Makes a session and the answer that carries it.
async fn begin_session(
    app: &App,
    h: &HeaderMap,
    user_id: i64,
    username: &str,
    status: Response,
) -> ApiResult {
    // A cookie from before must not live on beside the new session.
    if let Some(old) = auth::cookie(h, SESSION).map(util::sha256) {
        app.store.delete_session(old).await?;
        app.auth.close_sockets(&[old]);
    }
    let token = util::token();
    let hours = app.auth.session_hours as i64;
    app.store
        .create_session(
            util::sha256(&token),
            user_id,
            Utc::now() + Duration::hours(hours),
        )
        .await?;
    let mut cookies = vec![
        app.auth.cookie(SESSION, &token, "/", hours * 3600),
        app.auth.cookie(PENDING, "", "/api/session", 0),
    ];
    if app.auth.known_device(h, username).is_none() {
        cookies.extend(app.auth.device_cookie(username));
    }
    let cookies: Vec<(_, HeaderValue)> = cookies
        .into_iter()
        .map(|c| (header::SET_COOKIE, c))
        .collect();
    Ok((AppendHeaders(cookies), status).into_response())
}

fn ok() -> Response {
    Json(json!({"status": "ok"})).into_response()
}

#[derive(Deserialize)]
pub struct Setup {
    setup_token: String,
    username: String,
    password: String,
}

pub async fn setup(
    State(app): State<App>,
    ClientIp(ip): ClientIp,
    h: HeaderMap,
    Body(b): Body<Setup>,
) -> ApiResult {
    if app.store.has_users().await? {
        return Err(cctv_store::Error::Conflict("already_set_up").into());
    }
    let attempt = app
        .auth
        .throttle
        .begin_ip(ip)
        .map_err(ApiError::throttled)?;
    if !app.auth.check_setup_token(&b.setup_token) {
        return Err(codes::INVALID_SETUP_TOKEN.into());
    }
    app.auth.throttle.success(attempt);
    let username = util::name(&b.username, "username", 64)?;
    check_new_password(&b.password)?;
    let hash = password::hash(b.password).await;
    let id = app.store.create_first_user(&username, &hash).await?;
    app.auth.end_setup();
    app.audit_as(Some(username.clone()), ip, "setup", "first administrator")
        .await;
    begin_session(
        &app,
        &h,
        id,
        &username,
        StatusCode::NO_CONTENT.into_response(),
    )
    .await
}

#[derive(Deserialize)]
pub struct Login {
    username: String,
    password: String,
}

pub async fn sign_in(
    State(app): State<App>,
    ClientIp(ip): ClientIp,
    h: HeaderMap,
    Body(b): Body<Login>,
) -> ApiResult {
    let name = b.username.trim();
    if name.len() > 256 || b.password.len() > MAX_PASSWORD * 4 {
        return Err(wrong_login());
    }
    let device = app.auth.known_device(&h, name);
    let attempt = app
        .auth
        .throttle
        .begin(ip, name, device)
        .map_err(ApiError::throttled)?;
    let user = app.store.user(name).await?;
    let good = password::verify(
        b.password.clone(),
        user.as_ref().map(|u| u.password_hash.clone()),
    )
    .await;
    let Some(user) = user.filter(|_| good) else {
        // Not the name that was typed: it may be a password.
        app.audit_as(None, ip, "login_failed", "password").await;
        return Err(wrong_login());
    };
    if password::is_outdated(&user.password_hash) {
        let new = password::hash(b.password).await;
        app.store
            .upgrade_password_hash(user.id, &user.password_hash, &new)
            .await?;
    }
    if user.totp_enabled {
        // Earlier failures stay counted until the second factor is right.
        app.auth.throttle.cancel(attempt);
        let body = Json(json!({"status": "second_factor", "methods": ["totp", "recovery"]}));
        return Ok(([(header::SET_COOKIE, app.auth.new_pending(user.id))], body).into_response());
    }
    app.auth.throttle.success(attempt);
    app.audit_as(Some(user.username.clone()), ip, "login", "password")
        .await;
    begin_session(&app, &h, user.id, &user.username, ok()).await
}

#[derive(Deserialize)]
pub struct Code {
    pub code: String,
}

pub async fn totp(app: State<App>, ip: ClientIp, h: HeaderMap, Body(b): Body<Code>) -> ApiResult {
    second_factor(app, ip, h, b.code, false).await
}

pub async fn recovery(
    app: State<App>,
    ip: ClientIp,
    h: HeaderMap,
    Body(b): Body<Code>,
) -> ApiResult {
    second_factor(app, ip, h, b.code, true).await
}

async fn second_factor(
    State(app): State<App>,
    ClientIp(ip): ClientIp,
    h: HeaderMap,
    code: String,
    recovery: bool,
) -> ApiResult {
    let expired = || ApiError::from(codes::PENDING_EXPIRED);
    let (key, user_id) = app.auth.try_pending(&h).ok_or_else(expired)?;
    let user = app.store.user_by_id(user_id).await?.ok_or_else(expired)?;
    let attempt = begin_code(&app, &h, ip, &user.username)?;
    let good = if recovery {
        spend_recovery(&app, user_id, &code).await?
    } else {
        spend_totp(&app, user_id, &code).await?
    };
    if !good {
        app.audit_as(
            Some(user.username),
            ip,
            "login_failed",
            if recovery { "recovery code" } else { "totp" },
        )
        .await;
        return Err(wrong_code());
    }
    if !app.auth.end_pending(&key) {
        return Err(expired());
    }
    app.auth.throttle.success(attempt);
    app.audit_as(
        Some(user.username.clone()),
        ip,
        "login",
        if recovery {
            "password, recovery code"
        } else {
            "password, totp"
        },
    )
    .await;
    begin_session(&app, &h, user_id, &user.username, ok()).await
}

/// Codes are counted apart from passwords, whose success would reset them.
pub fn begin_code(
    app: &App,
    h: &HeaderMap,
    ip: IpAddr,
    username: &str,
) -> Result<Attempt, ApiError> {
    let device = app
        .auth
        .known_device(h, username)
        .map(|d| format!("code:{d}"));
    app.auth
        .throttle
        .begin(ip, &format!("code:{username}"), device)
        .map_err(ApiError::throttled)
}

pub async fn spend_totp(app: &App, user_id: i64, code: &str) -> Result<bool, ApiError> {
    let Some(t) = app.store.totp(user_id).await? else {
        return Ok(false);
    };
    match otp::verify(&t.secret, code, Utc::now().timestamp()) {
        Some(step) => Ok(app.store.spend_totp_step(user_id, step).await?),
        None => Ok(false),
    }
}

pub async fn spend_recovery(app: &App, user_id: i64, code: &str) -> Result<bool, ApiError> {
    Ok(app
        .store
        .spend_recovery_code(user_id, recovery_hash(code))
        .await?)
}

/// Forgives case, blanks and dashes.
pub fn recovery_hash(code: &str) -> [u8; 32] {
    util::sha256(
        code.chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_uppercase(),
    )
}

pub async fn passkey_options(
    State(app): State<App>,
    ClientIp(ip): ClientIp,
) -> ApiResult<Json<Value>> {
    let attempt = app
        .auth
        .throttle
        .begin_ip(ip)
        .map_err(ApiError::throttled)?;
    app.auth.throttle.cancel(attempt);
    let (id, options) = app.auth.passkeys.start_sign_in()?;
    Ok(Json(json!({"challenge_id": id, "options": options})))
}

#[derive(Deserialize)]
pub struct Assertion {
    pub challenge_id: String,
    pub credential: PublicKeyCredential,
}

pub async fn passkey(
    State(app): State<App>,
    ClientIp(ip): ClientIp,
    h: HeaderMap,
    Body(b): Body<Assertion>,
) -> ApiResult {
    let attempt = app
        .auth
        .throttle
        .begin_ip(ip)
        .map_err(ApiError::throttled)?;
    let state = app.auth.passkeys.take_sign_in(&b.challenge_id)?;
    let checked = async {
        let (handle, cred) = app.auth.passkeys.identify(&b.credential)?;
        let user = app
            .store
            .user_by_handle(handle)
            .await?
            .ok_or_else(unknown_passkey)?;
        let (id, key, stored) = find_passkey(&app, user.id, &cred).await?;
        let result = app
            .auth
            .passkeys
            .finish_sign_in(state, &b.credential, &key)?;
        count_use(&app, id, key, stored, &result).await?;
        Ok::<_, ApiError>(user)
    };
    let user = match checked.await {
        Ok(u) => u,
        Err(e) => {
            app.audit_as(
                None,
                ip,
                "login_failed",
                format!("passkey: {}", e.problem().code),
            )
            .await;
            return Err(e);
        }
    };
    app.auth.throttle.success(attempt);
    app.audit_as(Some(user.username.clone()), ip, "login", "passkey")
        .await;
    begin_session(&app, &h, user.id, &user.username, ok()).await
}

fn unknown_passkey() -> ApiError {
    ApiError::from(codes::UNKNOWN_PASSKEY)
}

pub async fn find_passkey(
    app: &App,
    user_id: i64,
    cred: &[u8],
) -> Result<(i64, Passkey, String), ApiError> {
    for row in app.store.passkeys(user_id).await? {
        let key: Passkey = serde_json::from_str(&row.credential).map_err(ApiError::internal)?;
        if key.cred_id().as_slice() == cred {
            return Ok((row.id, key, row.credential));
        }
    }
    Err(unknown_passkey())
}

/// Stores the new signature counter. The library has refused one that did not
/// grow, the sign of a copied key.
pub async fn count_use(
    app: &App,
    id: i64,
    mut key: Passkey,
    stored: String,
    result: &webauthn_rs::prelude::AuthenticationResult,
) -> Result<(), ApiError> {
    key.update_credential(result);
    let new = serde_json::to_string(&key).map_err(ApiError::internal)?;
    if !app.store.use_passkey(id, &stored, &new).await? {
        return Err(codes::PASSKEY_FAILED.into());
    }
    Ok(())
}

pub async fn sign_out(State(app): State<App>, u: User) -> ApiResult {
    app.store.delete_session(u.session).await?;
    app.auth.close_sockets(&[u.session]);
    app.audit(&u, "logout", "").await;
    Ok((
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, app.auth.cookie(SESSION, "", "/", 0))],
    )
        .into_response())
}

#[derive(Deserialize)]
pub struct PasswordChange {
    current_password: String,
    new_password: String,
}

pub async fn change_password(
    State(app): State<App>,
    h: HeaderMap,
    u: User,
    Body(b): Body<PasswordChange>,
) -> ApiResult<StatusCode> {
    let user = app
        .store
        .user_by_id(u.id)
        .await?
        .ok_or(codes::UNAUTHORIZED)?;
    if user.totp_enabled {
        // The password alone must not suffice to replace it.
        u.require_recent()?;
    }
    check_new_password(&b.new_password)?;
    let device = app.auth.known_device(&h, &u.name);
    let attempt = app
        .auth
        .throttle
        .begin(u.ip, &u.name, device)
        .map_err(ApiError::throttled)?;
    if !password::verify(b.current_password, Some(user.password_hash)).await {
        return Err(codes::WRONG_PASSWORD.into());
    }
    app.auth.throttle.success(attempt);
    let hash = password::hash(b.new_password).await;
    let ended = app.store.set_password(u.id, &hash, u.session).await?;
    app.auth.close_sockets(&ended);
    app.audit(
        &u,
        "password_change",
        format!("other sessions ended: {}", ended.len()),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

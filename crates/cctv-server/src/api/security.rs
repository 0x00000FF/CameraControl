use super::{
    session::{self, Assertion, Code},
    view,
};
use crate::{
    App,
    auth::{Recent, User, password, totp},
    error::{ApiError, ApiResult, Body, Path, Problem, codes},
    util,
};
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use chrono::{Duration, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use webauthn_rs::prelude::{Passkey, RegisterPublicKeyCredential};

const RECOVERY_CODES: usize = 10;

pub async fn show(State(app): State<App>, u: User) -> ApiResult<Json<Value>> {
    let user = app
        .store
        .user_by_id(u.id)
        .await?
        .ok_or(codes::UNAUTHORIZED)?;
    let keys = app.store.passkeys(u.id).await?;
    let why = app.auth.passkeys.unavailable_reason().map(Problem::new);
    Ok(Json(json!({
        "totp_enabled": user.totp_enabled,
        "recovery_codes_left": app.store.recovery_codes_left(u.id).await?,
        "passkeys": keys.iter().map(view::passkey).collect::<Vec<_>>(),
        "passkeys_available": why.is_none(),
        "passkeys_unavailable_reason": why,
    })))
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Reauth {
    Passkey(Box<Assertion>),
    Password {
        password: String,
        code: Option<String>,
    },
}

pub async fn reauth(
    State(app): State<App>,
    h: HeaderMap,
    u: User,
    Body(b): Body<Reauth>,
) -> ApiResult<StatusCode> {
    let how = match b {
        Reauth::Password { password, code } => {
            with_password(&app, &h, &u, password, code).await?;
            "password"
        }
        Reauth::Passkey(a) => {
            let result = app
                .auth
                .passkeys
                .finish_reauth(u.id, &a.challenge_id, &a.credential)?;
            let (id, key, stored) =
                session::find_passkey(&app, u.id, result.cred_id().as_ref()).await?;
            session::count_use(&app, id, key, stored, &result).await?;
            "passkey"
        }
    };
    app.store.mark_authenticated(u.session).await?;
    app.audit(&u, "reauth", how).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Failures are 403: the session itself is still good.
async fn with_password(
    app: &App,
    h: &HeaderMap,
    u: &User,
    pass: String,
    code: Option<String>,
) -> Result<(), ApiError> {
    let user = app
        .store
        .user_by_id(u.id)
        .await?
        .ok_or(codes::UNAUTHORIZED)?;
    let device = app.auth.known_device(h, &u.name);
    let attempt = app
        .auth
        .throttle
        .begin(u.ip, &u.name, device)
        .map_err(ApiError::throttled)?;
    if !password::verify(pass, Some(user.password_hash)).await {
        app.audit(u, "reauth_failed", "password").await;
        return Err(codes::WRONG_PASSWORD.into());
    }
    if !user.totp_enabled {
        app.auth.throttle.success(attempt);
        return Ok(());
    }
    app.auth.throttle.cancel(attempt);
    let Some(code) = code.filter(|c| !c.trim().is_empty()) else {
        return Err(codes::CODE_REQUIRED.into());
    };
    let attempt = session::begin_code(app, h, u.ip, &u.name)?;
    let digits = code.chars().filter(|c| !c.is_whitespace()).count() == 6;
    let good = if digits {
        session::spend_totp(app, u.id, &code).await?
    } else {
        session::spend_recovery(app, u.id, &code).await?
    };
    if !good {
        app.audit(u, "reauth_failed", "totp").await;
        return Err(codes::WRONG_CODE.into());
    }
    app.auth.throttle.success(attempt);
    Ok(())
}

async fn keys_of(app: &App, user_id: i64) -> Result<Vec<Passkey>, ApiError> {
    let rows = app.store.passkeys(user_id).await?;
    rows.iter()
        .map(|r| serde_json::from_str(&r.credential).map_err(ApiError::internal))
        .collect()
}

pub async fn reauth_options(State(app): State<App>, u: User) -> ApiResult<Json<Value>> {
    let (id, options) = app
        .auth
        .passkeys
        .start_reauth(u.id, &keys_of(&app, u.id).await?)?;
    Ok(Json(json!({"challenge_id": id, "options": options})))
}

pub async fn totp_begin(State(app): State<App>, Recent(u): Recent) -> ApiResult<Json<Value>> {
    if app
        .store
        .user_by_id(u.id)
        .await?
        .is_some_and(|x| x.totp_enabled)
    {
        return Err(cctv_store::Error::Conflict("totp_already_enabled").into());
    }
    let secret = util::random::<20>().to_vec();
    let text = data_encoding::BASE32_NOPAD.encode(&secret);
    let mut open = app.auth.enrolling.lock().unwrap_or_else(|e| e.into_inner());
    open.insert(u.id, (secret, Utc::now() + Duration::minutes(10)));
    Ok(Json(
        json!({"otpauth_uri": totp::uri(&text, "CCTV", &u.name), "secret": text}),
    ))
}

/// Codes to show once, and their hashes to keep. 80 random bits each.
fn new_recovery_codes() -> (Vec<String>, Vec<[u8; 32]>) {
    (0..RECOVERY_CODES)
        .map(|_| {
            let c = data_encoding::BASE32_NOPAD.encode(&util::random::<10>());
            let c = [&c[..4], &c[4..8], &c[8..12], &c[12..]].join("-");
            let h = session::recovery_hash(&c);
            (c, h)
        })
        .unzip()
}

pub async fn totp_confirm(
    State(app): State<App>,
    h: HeaderMap,
    Recent(u): Recent,
    Body(b): Body<Code>,
) -> ApiResult<Json<Value>> {
    let secret = {
        let open = app.auth.enrolling.lock().unwrap_or_else(|e| e.into_inner());
        open.get(&u.id)
            .filter(|e| e.1 > Utc::now())
            .map(|e| e.0.clone())
    };
    let secret = secret.ok_or_else(|| ApiError::from(codes::TOTP_NOT_BEGUN))?;
    let attempt = session::begin_code(&app, &h, u.ip, &u.name)?;
    let step = totp::verify(&secret, &b.code, Utc::now().timestamp());
    let step = step.ok_or_else(|| ApiError::from(codes::WRONG_CODE))?;
    app.auth.throttle.success(attempt);
    let (codes, hashes) = new_recovery_codes();
    let ended = app
        .store
        .enable_totp(u.id, &secret, step, &hashes, u.session)
        .await?;
    app.auth
        .enrolling
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&u.id);
    app.auth.close_sockets(&ended);
    app.audit(
        &u,
        "totp_enable",
        format!("other sessions ended: {}", ended.len()),
    )
    .await;
    Ok(Json(json!({"recovery_codes": codes})))
}

pub async fn totp_off(State(app): State<App>, Recent(u): Recent) -> ApiResult<StatusCode> {
    let ended = app.store.disable_totp(u.id, u.session).await?;
    app.auth.close_sockets(&ended);
    app.audit(
        &u,
        "totp_disable",
        format!("other sessions ended: {}", ended.len()),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn recovery_codes(State(app): State<App>, Recent(u): Recent) -> ApiResult<Json<Value>> {
    let (codes, hashes) = new_recovery_codes();
    let ended = app
        .store
        .set_recovery_codes(u.id, &hashes, u.session)
        .await?;
    app.auth.close_sockets(&ended);
    app.audit(
        &u,
        "recovery_codes_new",
        format!("other sessions ended: {}", ended.len()),
    )
    .await;
    Ok(Json(json!({"recovery_codes": codes})))
}

pub async fn passkey_options(State(app): State<App>, Recent(u): Recent) -> ApiResult<Json<Value>> {
    let user = app
        .store
        .user_by_id(u.id)
        .await?
        .ok_or(codes::UNAUTHORIZED)?;
    let keys = keys_of(&app, u.id).await?;
    let (id, options) = app
        .auth
        .passkeys
        .start_register(u.id, user.handle, &u.name, &keys)?;
    Ok(Json(json!({"challenge_id": id, "options": options})))
}

#[derive(Deserialize)]
pub struct NewPasskey {
    challenge_id: String,
    name: String,
    credential: RegisterPublicKeyCredential,
}

pub async fn passkey_add(
    State(app): State<App>,
    Recent(u): Recent,
    Body(b): Body<NewPasskey>,
) -> ApiResult<Json<Value>> {
    let name = util::name(&b.name, "name", 60)?;
    let key = app
        .auth
        .passkeys
        .finish_register(u.id, &b.challenge_id, &b.credential)?;
    let text = serde_json::to_string(&key).map_err(ApiError::internal)?;
    let (row, ended) = app
        .store
        .add_passkey(u.id, &name, key.cred_id().as_ref(), &text, u.session)
        .await?;
    app.auth.close_sockets(&ended);
    app.audit(&u, "passkey_add", format!("{name} (#{})", row.id))
        .await;
    Ok(Json(view::passkey(&row)))
}

#[derive(Deserialize)]
pub struct Rename {
    name: String,
}

pub async fn passkey_rename(
    State(app): State<App>,
    Recent(u): Recent,
    Path(id): Path<i64>,
    Body(b): Body<Rename>,
) -> ApiResult<Json<Value>> {
    let name = util::name(&b.name, "name", 60)?;
    let row = app.store.rename_passkey(u.id, id, &name).await?;
    app.audit(&u, "passkey_rename", format!("{name} (#{id})"))
        .await;
    Ok(Json(view::passkey(&row)))
}

pub async fn passkey_delete(
    State(app): State<App>,
    Recent(u): Recent,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    let ended = app.store.delete_passkey(u.id, id, u.session).await?;
    app.auth.close_sockets(&ended);
    app.audit(&u, "passkey_delete", format!("#{id}")).await;
    Ok(StatusCode::NO_CONTENT)
}

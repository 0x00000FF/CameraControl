//! Who is calling, and whether they may.
pub mod passkey;
pub mod password;
pub mod throttle;
pub mod totp;

use crate::{
    App,
    error::{ApiError, codes},
    util,
};
use axum::{
    extract::{ConnectInfo, FromRequestParts, Request, State},
    http::{HeaderMap, HeaderValue, Method, header, request::Parts},
    middleware::Next,
    response::Response,
};
use cctv_core::config::BootConfig;
use cctv_store::{NewAudit, Store};
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Mutex, OnceLock},
};
use tokio_util::sync::CancellationToken;
use url::Url;

pub type Hash = [u8; 32];

pub const SESSION: &str = "cctv_session";
/// Password accepted, second factor outstanding.
pub const PENDING: &str = "cctv_pending";
/// Remembers that this browser has signed in to an account; see throttle.rs.
/// Opens nothing.
pub const DEVICE: &str = "cctv_device";
pub const PENDING_SECONDS: i64 = 300;
/// How long a sign-in or re-authentication counts as recent.
const RECENT: Duration = Duration::minutes(10);
/// Wrong codes before the password has to be entered again.
const PENDING_TRIES: u32 = 5;

struct Pending {
    user_id: i64,
    expires: DateTime<Utc>,
    tries: u32,
}

/// Second-factor secret waiting for its first code, and until when.
pub type Enrolling = (Vec<u8>, DateTime<Utc>);

pub struct Auth {
    pub throttle: throttle::Throttle,
    pub passkeys: passkey::Passkeys,
    origins: Vec<String>,
    secure: bool,
    pub session_hours: u32,
    pending: Mutex<HashMap<Hash, Pending>>,
    /// TOTP secrets shown but not confirmed yet, by user.
    pub enrolling: Mutex<HashMap<i64, Enrolling>>,
    /// WebSockets by session, to be closed with it.
    sockets: Mutex<HashMap<Hash, CancellationToken>>,
    setup_token: Mutex<Option<Hash>>,
    device_key: OnceLock<[u8; 32]>,
}

fn origin(url: &str) -> Option<String> {
    let o = Url::parse(url).ok()?.origin();
    o.is_tuple().then(|| o.ascii_serialization())
}

impl Auth {
    pub fn new(boot: &BootConfig) -> Self {
        let s = &boot.server;
        let mut origins: Vec<String> = vec![];
        for u in s.public_url.iter().chain(&s.allowed_origins) {
            match origin(u) {
                Some(o) => origins.push(o),
                None => tracing::error!(
                    "server.public_url or allowed_origins: {u:?} is not a web address"
                ),
            }
        }
        if origins.is_empty() {
            let port = s.listen.port();
            origins = vec![
                format!("http://localhost:{port}"),
                format!("http://127.0.0.1:{port}"),
            ];
            tracing::warn!(
                "server.public_url is not set; only {} may make changes",
                origins.join(" and ")
            );
        }
        Self {
            throttle: Default::default(),
            passkeys: passkey::Passkeys::new(s.public_url.as_deref()),
            origins,
            secure: s.secure_cookie,
            session_hours: s.session_hours.max(1),
            pending: Default::default(),
            enrolling: Default::default(),
            sockets: Default::default(),
            setup_token: Default::default(),
            device_key: OnceLock::new(),
        }
    }

    pub async fn load_device_key(&self, store: &Store) -> cctv_store::Result<()> {
        let k = store.secret("device_cookie").await?;
        let _ = self.device_key.set(k);
        Ok(())
    }

    /// Makes the token for first-run setup.
    pub fn new_setup_token(&self) -> String {
        let t = util::token();
        *self.setup_token.lock().unwrap_or_else(|e| e.into_inner()) = Some(util::sha256(&t));
        t
    }
    pub fn check_setup_token(&self, given: &str) -> bool {
        let t = self.setup_token.lock().unwrap_or_else(|e| e.into_inner());
        t.is_some_and(|t| util::same(&t, &util::sha256(given.trim())))
    }
    #[doc(hidden)]
    pub fn has_setup_token(&self) -> bool {
        self.setup_token
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }
    pub fn end_setup(&self) {
        *self.setup_token.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn cookie(&self, name: &str, value: &str, path: &str, seconds: i64) -> HeaderValue {
        let secure = if self.secure { "; Secure" } else { "" };
        let c = format!(
            "{name}={value}; Path={path}; Max-Age={seconds}; HttpOnly; SameSite=Strict{secure}"
        );
        // Names and values are made here, from base64url and digits.
        HeaderValue::from_str(&c).unwrap_or_else(|_| HeaderValue::from_static(""))
    }

    fn device_tag(&self, nonce: &str, account: &str) -> Option<String> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.device_key.get()?).ok()?;
        mac.update(format!("{nonce}|{}", account.to_lowercase()).as_bytes());
        Some(data_encoding::BASE64URL_NOPAD.encode(&mac.finalize().into_bytes()))
    }
    pub fn device_cookie(&self, account: &str) -> Option<HeaderValue> {
        let nonce = util::token();
        let tag = self.device_tag(&nonce, account)?;
        Some(self.cookie(DEVICE, &format!("{nonce}.{tag}"), "/api", 365 * 86_400))
    }
    /// The browser's id if it has signed in to this account before.
    pub fn known_device(&self, h: &HeaderMap, account: &str) -> Option<String> {
        let c = cookie(h, DEVICE)?;
        let (nonce, tag) = c.split_once('.')?;
        let good = self.device_tag(nonce, account)?;
        util::same(good.as_bytes(), tag.as_bytes()).then(|| nonce.to_owned())
    }

    pub fn new_pending(&self, user_id: i64) -> HeaderValue {
        let t = util::token();
        let now = Utc::now();
        let mut p = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        p.retain(|_, p| p.expires > now);
        p.insert(
            util::sha256(&t),
            Pending {
                user_id,
                expires: now + Duration::seconds(PENDING_SECONDS),
                tries: 0,
            },
        );
        self.cookie(PENDING, &t, "/api/session", PENDING_SECONDS)
    }
    /// The user whose second factor is outstanding. Each call counts as a try.
    pub fn try_pending(&self, h: &HeaderMap) -> Option<(Hash, i64)> {
        let key = util::sha256(cookie(h, PENDING)?);
        let mut map = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let p = map.get_mut(&key)?;
        p.tries += 1;
        if p.expires <= Utc::now() || p.tries > PENDING_TRIES {
            map.remove(&key);
            return None;
        }
        Some((key, p.user_id))
    }
    /// False if another request was faster.
    pub fn end_pending(&self, key: &Hash) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key)
            .is_some()
    }

    /// Cancelled when the session ends. Register before checking the session,
    /// or its end could go unnoticed in between.
    pub fn socket(&self, session: Hash) -> CancellationToken {
        let mut map = self.sockets.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(session).or_default().clone()
    }
    pub fn close_sockets(&self, sessions: &[Hash]) {
        let mut map = self.sockets.lock().unwrap_or_else(|e| e.into_inner());
        for s in sessions {
            if let Some(t) = map.remove(s) {
                t.cancel();
            }
        }
    }
}

pub fn cookie(h: &HeaderMap, name: &str) -> Option<String> {
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| {
            c.trim()
                .strip_prefix(name)?
                .strip_prefix('=')
                .map(str::to_owned)
        })
}

/// Address of the browser. Only proxies on this host are believed, and only
/// for the hop nearest to them that is not itself on this host: everything
/// further left was sent by the client and may be made up.
pub fn client_ip(peer: IpAddr, h: &HeaderMap) -> IpAddr {
    let peer = peer.to_canonical();
    if !peer.is_loopback() {
        return peer;
    }
    let hops: Vec<&str> = h
        .get_all("x-forwarded-for")
        .iter()
        .map(|v| v.to_str().unwrap_or("?"))
        .flat_map(|v| v.split(','))
        .collect();
    for hop in hops.iter().rev() {
        let hop = hop.trim();
        let ip = hop
            .parse::<IpAddr>()
            .or_else(|_| hop.parse::<SocketAddr>().map(|a| a.ip()));
        match ip.map(|i| i.to_canonical()) {
            Ok(ip) if ip.is_loopback() => continue,
            Ok(ip) => return ip,
            Err(_) => return peer,
        }
    }
    peer
}

pub struct ClientIp(pub IpAddr);
impl<S: Send + Sync> FromRequestParts<S> for ClientIp {
    type Rejection = ApiError;
    async fn from_request_parts(p: &mut Parts, _: &S) -> Result<Self, ApiError> {
        let peer = p
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip());
        let peer = peer.ok_or_else(|| ApiError::internal("no peer address"))?;
        Ok(Self(client_ip(peer, &p.headers)))
    }
}

/// A signed-in user.
#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub session: Hash,
    pub auth_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub ip: IpAddr,
}
impl User {
    pub fn is_recent(&self) -> bool {
        Utc::now() - self.auth_at < RECENT
    }
    pub fn require_recent(&self) -> Result<(), ApiError> {
        if self.is_recent() {
            return Ok(());
        }
        Err(codes::REAUTH_REQUIRED.into())
    }
}
impl FromRequestParts<App> for User {
    type Rejection = ApiError;
    async fn from_request_parts(p: &mut Parts, app: &App) -> Result<Self, ApiError> {
        let ClientIp(ip) = ClientIp::from_request_parts(p, app).await?;
        let token = cookie(&p.headers, SESSION).ok_or(codes::UNAUTHORIZED)?;
        let session = util::sha256(token);
        let s = app
            .store
            .session(session)
            .await?
            .ok_or(codes::UNAUTHORIZED)?;
        Ok(Self {
            id: s.user_id,
            name: s.username,
            session,
            auth_at: s.auth_at,
            expires_at: s.expires_at,
            ip,
        })
    }
}

/// A user who proved who they are within the last ten minutes.
pub struct Recent(pub User);
impl FromRequestParts<App> for Recent {
    type Rejection = ApiError;
    async fn from_request_parts(p: &mut Parts, app: &App) -> Result<Self, ApiError> {
        let u = User::from_request_parts(p, app).await?;
        u.require_recent()?;
        Ok(Self(u))
    }
}

impl App {
    /// Losing an entry must not undo or hide what was done, so failures are
    /// only logged.
    pub async fn audit(&self, u: &User, action: &'static str, detail: impl Into<String>) {
        self.audit_as(Some(u.name.clone()), u.ip, action, detail)
            .await;
    }
    pub async fn audit_as(
        &self,
        username: Option<String>,
        ip: IpAddr,
        action: &'static str,
        detail: impl Into<String>,
    ) {
        let entry = NewAudit {
            username,
            action,
            detail: detail.into(),
            ip: Some(ip.to_string()),
        };
        if let Err(e) = self.store.audit(entry.clone()).await {
            tracing::error!("audit entry not stored: {entry:?}: {e}");
        }
    }
}

/// Browsers send `Origin` with every change and every WebSocket, so one that
/// is missing or foreign is not our page.
pub async fn check_origin(
    State(app): State<App>,
    req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let reads = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    if !reads || req.headers().contains_key(header::UPGRADE) {
        let given = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok());
        if !given.is_some_and(|g| app.auth.origins.iter().any(|o| o == g)) {
            return Err(codes::BAD_ORIGIN.into());
        }
    }
    Ok(next.run(req).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_for() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let h = |v: &[&str]| {
            let mut h = HeaderMap::new();
            for v in v {
                h.append("x-forwarded-for", v.parse().unwrap());
            }
            h
        };
        let local = ip("127.0.0.1");
        assert_eq!(client_ip(ip("10.0.0.9"), &h(&["1.2.3.4"])), ip("10.0.0.9"));
        assert_eq!(client_ip(local, &h(&[])), local);
        assert_eq!(client_ip(local, &h(&["6.6.6.6, 1.2.3.4"])), ip("1.2.3.4"));
        assert_eq!(
            client_ip(local, &h(&["6.6.6.6, 1.2.3.4", "127.0.0.1, ::1"])),
            ip("1.2.3.4")
        );
        assert_eq!(client_ip(local, &h(&["6.6.6.6, junk"])), local);
        assert_eq!(
            client_ip(ip("::ffff:127.0.0.1"), &h(&["fd7a::1"])),
            ip("fd7a::1")
        );
    }

    #[test]
    fn cookies() {
        let mut h = HeaderMap::new();
        h.append(
            header::COOKIE,
            "a=1; cctv_session_x=no; cctv_session=yes".parse().unwrap(),
        );
        assert_eq!(cookie(&h, SESSION).as_deref(), Some("yes"));
        assert_eq!(cookie(&h, "b"), None);
    }
}

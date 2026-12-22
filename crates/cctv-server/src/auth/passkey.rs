//! WebAuthn ceremonies. Challenges live here only, for two minutes, and are
//! taken out when used, whatever the outcome.
use crate::{
    error::{ApiError, Code, codes},
    util,
};
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use url::Url;
use webauthn_rs::prelude::*;

const LIFE: Duration = Duration::from_secs(120);
const MAX_OPEN: usize = 1000;

enum State {
    Register(i64, PasskeyRegistration),
    Reauth(i64, PasskeyAuthentication),
    SignIn(DiscoverableAuthentication),
}

pub struct Passkeys {
    webauthn: Result<Webauthn, Code>,
    open: Mutex<HashMap<String, (Instant, State)>>,
}

fn failed(e: WebauthnError) -> ApiError {
    tracing::info!("passkey refused: {e}");
    ApiError::from(codes::PASSKEY_FAILED)
}

fn expired() -> ApiError {
    ApiError::from(codes::CHALLENGE_EXPIRED)
}

fn build(public_url: Option<&str>) -> Result<Webauthn, Code> {
    let url = public_url.ok_or(codes::PASSKEYS_NO_URL)?;
    let url = Url::parse(url).map_err(|_| codes::PASSKEYS_BAD_URL)?;
    let Some(url::Host::Domain(host)) = url.host() else {
        return Err(codes::PASSKEYS_IP_ADDRESS);
    };
    if url.scheme() != "https" && host != "localhost" {
        return Err(codes::PASSKEYS_NO_HTTPS);
    }
    WebauthnBuilder::new(host, &url)
        .and_then(|b| b.rp_name("CCTV").timeout(LIFE).build())
        .map_err(|_| codes::PASSKEYS_BAD_URL)
}

impl Passkeys {
    pub fn new(public_url: Option<&str>) -> Self {
        Self {
            webauthn: build(public_url),
            open: Default::default(),
        }
    }

    pub fn unavailable_reason(&self) -> Option<Code> {
        self.webauthn.as_ref().err().copied()
    }

    fn webauthn(&self) -> Result<&Webauthn, ApiError> {
        self.webauthn.as_ref().map_err(|c| (*c).into())
    }

    fn keep(&self, s: State) -> String {
        let id = util::token();
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        open.retain(|_, c| c.0.elapsed() < LIFE);
        if open.len() >= MAX_OPEN
            && let Some(oldest) = open
                .iter()
                .max_by_key(|c| c.1.0.elapsed())
                .map(|c| c.0.clone())
        {
            open.remove(&oldest);
        }
        open.insert(id.clone(), (Instant::now(), s));
        id
    }

    fn take(&self, id: &str) -> Result<State, ApiError> {
        let c = self
            .open
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        c.filter(|c| c.0.elapsed() < LIFE)
            .map(|c| c.1)
            .ok_or_else(expired)
    }

    pub fn start_register(
        &self,
        user_id: i64,
        handle: [u8; 16],
        name: &str,
        existing: &[Passkey],
    ) -> Result<(String, Value), ApiError> {
        let exclude = existing.iter().map(|p| p.cred_id().clone()).collect();
        let (options, state) = self
            .webauthn()?
            .start_passkey_registration(Uuid::from_bytes(handle), name, name, Some(exclude))
            .map_err(failed)?;
        let mut options = public_key(options)?;
        // Signing in names no user, so the key must be stored discoverable.
        options["authenticatorSelection"]["residentKey"] = "required".into();
        options["authenticatorSelection"]["requireResidentKey"] = true.into();
        Ok((self.keep(State::Register(user_id, state)), options))
    }

    pub fn finish_register(
        &self,
        user_id: i64,
        id: &str,
        c: &RegisterPublicKeyCredential,
    ) -> Result<Passkey, ApiError> {
        match self.take(id)? {
            State::Register(u, state) if u == user_id => self
                .webauthn()?
                .finish_passkey_registration(c, &state)
                .map_err(failed),
            _ => Err(expired()),
        }
    }

    pub fn start_reauth(
        &self,
        user_id: i64,
        keys: &[Passkey],
    ) -> Result<(String, Value), ApiError> {
        if keys.is_empty() {
            return Err(codes::NO_PASSKEYS.into());
        }
        let (options, state) = self
            .webauthn()?
            .start_passkey_authentication(keys)
            .map_err(failed)?;
        Ok((
            self.keep(State::Reauth(user_id, state)),
            public_key(options)?,
        ))
    }

    pub fn finish_reauth(
        &self,
        user_id: i64,
        id: &str,
        c: &PublicKeyCredential,
    ) -> Result<AuthenticationResult, ApiError> {
        match self.take(id)? {
            State::Reauth(u, state) if u == user_id => self
                .webauthn()?
                .finish_passkey_authentication(c, &state)
                .map_err(failed),
            _ => Err(expired()),
        }
    }

    pub fn start_sign_in(&self) -> Result<(String, Value), ApiError> {
        let (options, state) = self
            .webauthn()?
            .start_discoverable_authentication()
            .map_err(failed)?;
        Ok((self.keep(State::SignIn(state)), public_key(options)?))
    }

    /// The user handle and credential id a response claims.
    pub fn identify(&self, c: &PublicKeyCredential) -> Result<([u8; 16], Vec<u8>), ApiError> {
        let (user, cred) = self
            .webauthn()?
            .identify_discoverable_authentication(c)
            .map_err(failed)?;
        Ok((user.into_bytes(), cred.to_vec()))
    }

    /// Takes the challenge before anything else is looked up.
    pub fn take_sign_in(&self, id: &str) -> Result<DiscoverableAuthentication, ApiError> {
        match self.take(id)? {
            State::SignIn(s) => Ok(s),
            _ => Err(expired()),
        }
    }

    pub fn finish_sign_in(
        &self,
        state: DiscoverableAuthentication,
        c: &PublicKeyCredential,
        key: &Passkey,
    ) -> Result<AuthenticationResult, ApiError> {
        self.webauthn()?
            .finish_discoverable_authentication_v2(c, state, key)
            .map_err(failed)
    }
}

/// `parseCreationOptionsFromJSON` and its sibling take the inner object.
fn public_key(options: impl serde::Serialize) -> Result<Value, ApiError> {
    let mut v = serde_json::to_value(options).map_err(ApiError::internal)?;
    Ok(v["publicKey"].take())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn availability() {
        let ok = |u: Option<&str>| build(u).is_ok();
        assert!(ok(Some("https://cctv.tailnet.ts.net")));
        assert!(ok(Some("http://localhost:8000")));
        assert!(!ok(None));
        assert!(!ok(Some("https://192.168.0.10")));
        assert!(!ok(Some("https://[::1]")));
        assert!(!ok(Some("http://cctv.local")));
        assert!(!ok(Some("nonsense")));
    }
}

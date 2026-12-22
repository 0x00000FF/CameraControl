mod common;

use cctv_server::auth::totp::code_at;
use chrono::Utc;
use common::*;
use futures_util::StreamExt;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use reqwest::Method;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

fn b64(b: impl AsRef<[u8]>) -> String {
    data_encoding::BASE64URL_NOPAD.encode(b.as_ref())
}

#[tokio::test]
async fn first_run_and_nothing_without_a_session() {
    let r = bare().await;
    let c = r.client();
    let (_, s) = c.get("/api/session").await;
    assert_eq!(
        (s["authenticated"].clone(), s["setup_required"].clone()),
        (json!(false), json!(true))
    );
    // The start makes one too, which would replace this.
    r.until("the start is over", async || r.app.auth.has_setup_token())
        .await;
    let token = r.app.auth.new_setup_token();
    let setup = |t: &str, p: &str| json!({"setup_token": t, "username": "admin", "password": p});
    assert_eq!(
        code(&c.post("/api/setup", setup("wrong", PASSWORD)).await.1),
        "invalid_setup_token"
    );
    let weak = c.post("/api/setup", setup(&token, "short")).await.1;
    assert_eq!(
        (code(&weak), &weak["error"]["params"]),
        ("weak_password", &json!({"min": 10}))
    );
    assert_eq!(c.post("/api/setup", setup(&token, PASSWORD)).await.0, 204);
    assert_eq!(c.get("/api/session").await.1["username"], "admin");
    assert_eq!(
        code(
            &r.client()
                .post("/api/setup", setup(&token, PASSWORD))
                .await
                .1
        ),
        "already_set_up"
    );
    // Everything else is closed to strangers.
    let stranger = r.client();
    for p in [
        "status",
        "settings",
        "passages",
        "passages.csv",
        "people",
        "labels",
        "timeline",
        "recordings",
        "tracks",
        "audit",
        "security",
        "live/snapshot.jpg",
        "recordings/1.mp4",
        "faces/1.jpg",
        "settings/cameras",
        "settings/storage/volumes",
    ] {
        let (status, v) = stranger.get(&format!("/api/{p}")).await;
        assert_eq!((status, code(&v)), (401, "unauthorized"), "{p}");
    }
    assert_eq!(stranger.get("/api/nothing").await.0, 404);
    assert_eq!(stranger.post("/api/status", json!({})).await.0, 405);
    let a = c.fetch("/api/status").await;
    assert_eq!(a.status, 200);
    assert_eq!(
        (
            a.header("cache-control"),
            a.header("x-content-type-options")
        ),
        ("no-store", "nosniff")
    );
    // Signed out means out.
    let old = c.cookies();
    assert_eq!(c.delete("/api/session").await.0, 204);
    let again = c
        .send(c.request(Method::GET, "/api/status").header("cookie", old))
        .await;
    assert_eq!(again.status, 401);
}

#[tokio::test]
async fn foreign_pages_can_change_nothing() {
    let (r, c) = rig().await;
    let http = reqwest::Client::new();
    let url = format!("{}/api/labels", c.base);
    for origin in [
        None,
        Some("https://evil.example"),
        Some("null"),
        Some("http://cctv.example"),
        Some("https://cctv.example.evil"),
    ] {
        let mut q = http
            .post(&url)
            .header("cookie", c.cookies())
            .json(&json!({"name": "x", "color": "red"}));
        if let Some(o) = origin {
            q = q.header("origin", o);
        }
        let a = q.send().await.unwrap();
        assert_eq!(a.status(), 403, "{origin:?}");
        assert_eq!(code(&a.json().await.unwrap()), "bad_origin");
    }
    assert_eq!(
        c.socket("/api/events", "https://evil.example").await.err(),
        Some(403)
    );
    assert!(c.socket("/api/events", ORIGIN).await.is_ok());
    assert_eq!(
        r.client().socket("/api/events", ORIGIN).await.err(),
        Some(401)
    );
}

#[tokio::test]
async fn guessing_is_slowed_but_the_owner_gets_in() {
    let (r, _owner) = rig().await;
    let mut attacker = r.client();
    attacker.from = Some("6.6.6.6, 203.0.113.9".into());
    let login = |p: &str| json!({"username": "admin", "password": p});
    let (known, unknown) = (
        attacker.post("/api/session", login("wrong wrong")).await,
        attacker
            .post(
                "/api/session",
                json!({"username": "nobody", "password": "wrong wrong"}),
            )
            .await,
    );
    assert_eq!(known, unknown);
    assert_eq!((known.0, code(&known.1)), (401, "invalid_credentials"));
    let mut last = 0;
    for _ in 0..6 {
        last = attacker.post("/api/session", login("wrong wrong")).await.0;
    }
    assert_eq!(last, 429);
    // Making up hops further left does not help.
    attacker.from = Some("7.7.7.7, 203.0.113.9".into());
    let a = attacker
        .send(
            attacker
                .request(Method::POST, "/api/session")
                .json(&login(PASSWORD)),
        )
        .await;
    assert_eq!(a.status, 429);
    assert!(a.header("retry-after").parse::<u64>().unwrap() > 0);
    let mut elsewhere = r.client();
    elsewhere.from = Some("198.51.100.4".into());
    assert_eq!(elsewhere.post("/api/session", login(PASSWORD)).await.0, 200);
}

/// The secret and the recovery codes.
async fn enable_totp(c: &Client) -> (Vec<u8>, Vec<String>) {
    let (s, v) = c.post("/api/security/totp/begin", json!({})).await;
    assert_eq!(s, 200, "{v}");
    assert!(
        v["otpauth_uri"]
            .as_str()
            .unwrap()
            .contains(v["secret"].as_str().unwrap())
    );
    let secret = data_encoding::BASE32_NOPAD
        .decode(v["secret"].as_str().unwrap().as_bytes())
        .unwrap();
    assert_eq!(
        code(
            &c.post("/api/security/totp/confirm", json!({"code": "000000"}))
                .await
                .1
        ),
        "wrong_code"
    );
    // One step back, so that the current code is still good afterwards.
    let (s, v) = c
        .post(
            "/api/security/totp/confirm",
            json!({"code": code_at(&secret, Utc::now().timestamp() - 30)}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    (
        secret,
        serde_json::from_value(v["recovery_codes"].clone()).unwrap(),
    )
}

#[tokio::test]
async fn second_factor() {
    let (r, c) = rig().await;
    let other = r.sign_in().await;
    let (secret, recovery) = enable_totp(&c).await;
    assert_eq!(recovery.len(), 10);
    assert_eq!(other.get("/api/status").await.0, 401, "other sessions end");
    assert_eq!(c.get("/api/security").await.1["recovery_codes_left"], 10);

    let n = r.client();
    let first = json!({"username": "admin", "password": PASSWORD});
    let (_, v) = n.post("/api/session", first.clone()).await;
    assert_eq!(
        v,
        json!({"status": "second_factor", "methods": ["totp", "recovery"]})
    );
    // The password alone opens nothing.
    let pending = n.jar.lock().unwrap()["cctv_pending"].clone();
    assert_eq!(n.get("/api/status").await.0, 401);
    assert_eq!(n.get("/api/session").await.1["authenticated"], false);
    n.jar.lock().unwrap().insert("cctv_session".into(), pending);
    assert_eq!(n.get("/api/status").await.0, 401);
    n.jar.lock().unwrap().remove("cctv_session");
    assert_eq!(
        code(&n.post("/api/session/totp", json!({"code": "123"})).await.1),
        "invalid_code"
    );
    let now = code_at(&secret, Utc::now().timestamp());
    assert_eq!(
        n.post("/api/session/totp", json!({"code": now})).await.1,
        json!({"status": "ok"})
    );
    assert_eq!(n.get("/api/status").await.0, 200);

    // Neither the code nor the finished sign-in can be used again.
    assert_eq!(
        code(&n.post("/api/session/totp", json!({"code": now})).await.1),
        "pending_expired"
    );
    let m = r.client();
    m.post("/api/session", first.clone()).await;
    assert_eq!(
        code(&m.post("/api/session/totp", json!({"code": now})).await.1),
        "invalid_code"
    );
    let spelled = recovery[0].to_lowercase().replace('-', " ");
    assert_eq!(
        m.post("/api/session/recovery", json!({"code": spelled}))
            .await
            .0,
        200
    );
    let m = r.client();
    m.post("/api/session", first.clone()).await;
    assert_eq!(
        code(
            &m.post("/api/session/recovery", json!({"code": recovery[0]}))
                .await
                .1
        ),
        "invalid_code"
    );
    // After five tries the password is needed again.
    for _ in 0..4 {
        m.post("/api/session/totp", json!({"code": "1"})).await;
    }
    assert_eq!(
        code(
            &m.post("/api/session/recovery", json!({"code": recovery[1]}))
                .await
                .1
        ),
        "pending_expired"
    );
}

#[tokio::test]
async fn sensitive_changes_need_recent_proof() {
    let (r, c) = rig().await;
    let hash = cctv_server::util::sha256(c.jar.lock().unwrap()["cctv_session"].clone());
    let mut db = <sqlx::PgConnection as sqlx::Connection>::connect(&r.boot.database.url)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE sessions SET auth_at = now() - interval '11 minutes' WHERE token_hash = $1",
    )
    .bind(&hash[..])
    .execute(&mut db)
    .await
    .unwrap();
    let (_, v) = c.get("/api/settings").await;
    let put = json!({"version": v["version"], "settings": v["settings"]});
    for (m, p, b) in [
        (Method::PUT, "/api/settings", put),
        (Method::POST, "/api/security/totp/begin", json!({})),
        (Method::DELETE, "/api/security/totp", json!({})),
        (Method::POST, "/api/security/recovery-codes", json!({})),
        (Method::POST, "/api/security/passkeys/options", json!({})),
        (Method::DELETE, "/api/security/passkeys/1", json!({})),
        (Method::PUT, "/api/settings/camera/controls", json!({})),
        (
            Method::POST,
            "/api/settings/storage/directories",
            json!({"path": "/x"}),
        ),
    ] {
        let (s, v) = c.call(m, p, b).await;
        assert_eq!((s, code(&v)), (403, "reauth_required"), "{p}");
    }
    assert_eq!(
        code(
            &c.post("/api/security/reauth", json!({"password": "wrong wrong"}))
                .await
                .1
        ),
        "wrong_password"
    );
    assert_eq!(
        c.post("/api/security/reauth", json!({"password": PASSWORD}))
            .await
            .0,
        204
    );
    let (secret, _) = enable_totp(&c).await;
    assert_eq!(
        code(
            &c.post("/api/security/reauth", json!({"password": PASSWORD}))
                .await
                .1
        ),
        "code_required"
    );
    let now = code_at(&secret, Utc::now().timestamp());
    assert_eq!(
        c.post(
            "/api/security/reauth",
            json!({"password": PASSWORD, "code": now})
        )
        .await
        .0,
        204
    );
}

#[tokio::test]
async fn changing_the_password_ends_other_sessions_and_sockets() {
    let (r, c) = rig().await;
    let other = r.sign_in().await;
    let mut ws = other.socket("/api/events", ORIGIN).await.unwrap();
    assert!(ws.next().await.unwrap().unwrap().is_text());
    let change = |a: &str, b: &str| json!({"current_password": a, "new_password": b});
    assert_eq!(
        code(
            &c.put("/api/password", change("wrong wrong", "another password"))
                .await
                .1
        ),
        "wrong_password"
    );
    assert_eq!(
        c.put("/api/password", change(PASSWORD, "another password"))
            .await
            .0,
        204
    );
    assert_eq!(c.get("/api/status").await.0, 200);
    assert_eq!(other.get("/api/status").await.0, 401);
    let closed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match ws.next().await {
                Some(Ok(tokio_tungstenite::tungstenite::Message::Close(f))) => {
                    return u16::from(f.unwrap().code);
                }
                Some(Ok(_)) => {}
                e => panic!("{e:?}"),
            }
        }
    });
    assert_eq!(closed.await.unwrap(), 1008);
}

/// An authenticator in software.
struct Authenticator {
    key: SigningKey,
    id: Vec<u8>,
    user: Vec<u8>,
    counter: u32,
}

const UP_UV: u8 = 0b101;

impl Authenticator {
    fn new() -> Self {
        let key = SigningKey::from_slice(&cctv_server::util::random::<32>()).unwrap();
        Self {
            key,
            id: cctv_server::util::random::<16>().to_vec(),
            user: vec![],
            counter: 1,
        }
    }
    fn data(&self, flags: u8) -> Vec<u8> {
        let rp: [u8; 32] = Sha256::digest("cctv.example").into();
        [&rp[..], &[flags], &self.counter.to_be_bytes()].concat()
    }
    fn client(kind: &str, options: &Value, origin: &str) -> Vec<u8> {
        json!({"type": kind, "challenge": options["challenge"], "origin": origin, "crossOrigin": false}).to_string().into()
    }
    fn create(&mut self, options: &Value) -> Value {
        use ciborium::Value as C;
        assert_eq!(options["authenticatorSelection"]["residentKey"], "required");
        assert_eq!(
            options["authenticatorSelection"]["userVerification"],
            "required"
        );
        self.user = data_encoding::BASE64URL_NOPAD
            .decode(options["user"]["id"].as_str().unwrap().as_bytes())
            .unwrap();
        let point = self.key.verifying_key().to_sec1_point(false);
        let int = |n: i64| C::Integer(n.into());
        let cose = C::Map(vec![
            (int(1), int(2)),
            (int(3), int(-7)),
            (int(-1), int(1)),
            (int(-2), C::Bytes(point.x().unwrap().to_vec())),
            (int(-3), C::Bytes(point.y().unwrap().to_vec())),
        ]);
        let mut data = self.data(UP_UV | 0x40);
        data.extend([0; 16]);
        data.extend((self.id.len() as u16).to_be_bytes());
        data.extend(&self.id);
        ciborium::into_writer(&cose, &mut data).unwrap();
        let object = C::Map(vec![
            (C::Text("fmt".into()), C::Text("none".into())),
            (C::Text("attStmt".into()), C::Map(vec![])),
            (C::Text("authData".into()), C::Bytes(data)),
        ]);
        let mut att = vec![];
        ciborium::into_writer(&object, &mut att).unwrap();
        json!({
            "id": b64(&self.id), "rawId": b64(&self.id), "type": "public-key", "clientExtensionResults": {},
            "response": {"attestationObject": b64(att), "clientDataJSON": b64(Self::client("webauthn.create", options, ORIGIN))},
        })
    }
    fn get(&mut self, options: &Value, flags: u8, origin: &str) -> Value {
        self.counter += 1;
        let client = Self::client("webauthn.get", options, origin);
        let data = self.data(flags);
        let sig: Signature = self
            .key
            .sign(&[&data[..], &Sha256::digest(&client)].concat());
        json!({
            "id": b64(&self.id), "rawId": b64(&self.id), "type": "public-key", "clientExtensionResults": {},
            "response": {
                "authenticatorData": b64(data), "clientDataJSON": b64(client),
                "signature": b64(sig.to_der().as_bytes()), "userHandle": b64(&self.user),
            },
        })
    }
}

#[tokio::test]
async fn passkeys() {
    let (r, c) = rig().await;
    let mut key = Authenticator::new();
    assert_eq!(c.get("/api/security").await.1["passkeys_available"], true);
    let (_, o) = c.post("/api/security/passkeys/options", json!({})).await;
    let new = json!({"challenge_id": o["challenge_id"], "name": "Laptop", "credential": key.create(&o["options"])});
    let (s, v) = c.post("/api/security/passkeys", new.clone()).await;
    assert_eq!((s, &v["name"]), (200, &json!("Laptop")), "{v}");
    let id = v["id"].as_i64().unwrap();
    assert_eq!(
        code(&c.post("/api/security/passkeys", new).await.1),
        "challenge_expired"
    );

    // Signs in alone, even with a second factor on.
    enable_totp(&c).await;
    let options = async |c: &Client| c.post("/api/session/passkey/options", json!({})).await.1;
    let n = r.client();
    let o = options(&n).await;
    let good = json!({"challenge_id": o["challenge_id"], "credential": key.get(&o["options"], UP_UV, ORIGIN)});
    let (s, v) = n.post("/api/session/passkey", good.clone()).await;
    assert_eq!((s, v), (200, json!({"status": "ok"})));
    assert_eq!(n.get("/api/status").await.0, 200);
    assert_eq!(
        code(&n.post("/api/session/passkey", good).await.1),
        "challenge_expired",
        "no replay"
    );

    // Without user verification, from a phishing page, or with a copied key.
    let elsewhere = || {
        let mut c = r.client();
        c.from = Some(format!("10.1.0.{}", next_run() % 250));
        c
    };
    let mut bad = async |flags: u8, origin: &str, back: u32| {
        let n = elsewhere();
        let o = options(&n).await;
        key.counter -= back;
        let b = json!({"challenge_id": o["challenge_id"], "credential": key.get(&o["options"], flags, origin)});
        key.counter += back;
        let (s, v) = n.post("/api/session/passkey", b).await;
        (s, code(&v).to_owned(), n.get("/api/status").await.0)
    };
    let refused = (403, "passkey_failed".to_owned(), 401);
    assert_eq!(bad(1, ORIGIN, 0).await, refused);
    assert_eq!(bad(UP_UV, "https://cctv.example.evil", 0).await, refused);
    assert_eq!(
        bad(UP_UV, ORIGIN, 3).await,
        refused,
        "the counter went back"
    );
    let mut stranger = Authenticator::new();
    stranger.user = key.user.clone();
    let o = options(&n).await;
    let b = json!({"challenge_id": o["challenge_id"], "credential": stranger.get(&o["options"], UP_UV, ORIGIN)});
    assert_eq!(
        code(&elsewhere().post("/api/session/passkey", b).await.1),
        "unknown_passkey"
    );

    let (_, o) = c.post("/api/security/reauth/options", json!({})).await;
    let b = json!({"challenge_id": o["challenge_id"], "credential": key.get(&o["options"], UP_UV, ORIGIN)});
    assert_eq!(c.post("/api/security/reauth", b).await.0, 204);
    assert_eq!(
        c.patch(
            &format!("/api/security/passkeys/{id}"),
            json!({"name": "Phone"})
        )
        .await
        .1["name"],
        "Phone"
    );
    assert_eq!(
        c.delete(&format!("/api/security/passkeys/{id}")).await.0,
        204
    );
    let o = options(&n).await;
    let b = json!({"challenge_id": o["challenge_id"], "credential": key.get(&o["options"], UP_UV, ORIGIN)});
    assert_eq!(
        code(&elsewhere().post("/api/session/passkey", b).await.1),
        "unknown_passkey"
    );
}

#[tokio::test]
async fn unknown_users_take_as_long() {
    let (r, _c) = rig().await;
    let time = async |name: &str| {
        let mut c = r.client();
        c.from = Some(format!("10.0.0.{}", next_run() % 250));
        let t = Instant::now();
        c.post(
            "/api/session",
            json!({"username": name, "password": "wrong wrong"}),
        )
        .await;
        t.elapsed().as_secs_f64()
    };
    // In turns, as other tests hash at the same time.
    let (mut a, mut b) = (vec![], vec![]);
    for _ in 0..15 {
        a.push(time("admin").await);
        b.push(time("nobody").await);
    }
    a.sort_by(f64::total_cmp);
    b.sort_by(f64::total_cmp);
    assert!((a[7] / b[7]).max(b[7] / a[7]) < 1.5, "{a:?} {b:?}");
}

#![allow(dead_code)]
#[path = "../../../cctv-store/tests/common/mod.rs"]
pub mod db;

use cctv_core::{
    Direction, EMBEDDING_DIM, Embedding, FaceSample, Passage,
    config::{BootConfig, Settings},
};
use cctv_server::{
    App, build,
    run::fake::{CAMERA, Fake},
};
use cctv_store::PassageRow;
use chrono::{DateTime, Utc};
use reqwest::{Method, RequestBuilder};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_util::sync::CancellationToken;

pub const PASSWORD: &str = "correct horse battery";
pub const ORIGIN: &str = "https://cctv.example";

/// A running server with its own database and directory.
pub struct Rig {
    pub tmp: Arc<TempDir>,
    pub boot: BootConfig,
    pub app: App,
    pub addr: SocketAddr,
    /// The timestamp services.
    pub attest: Arc<cctv_server::run::evidence::FakeAttest>,
    task: JoinHandle<anyhow::Result<()>>,
}

pub async fn boot() -> (Arc<TempDir>, BootConfig) {
    let tmp = Arc::new(tempfile::tempdir().unwrap());
    let mut boot = db::config(tmp.path(), &db::database().await);
    boot.server.public_url = Some(ORIGIN.into());
    boot.server.secure_cookie = false;
    (tmp, boot)
}

/// Nothing set up.
pub async fn bare() -> Rig {
    let (tmp, boot) = boot().await;
    Rig::start(tmp, boot).await
}

/// With an administrator, a storage directory but no camera, so that nothing
/// happens but what the test does. Signed in.
pub async fn rig() -> (Rig, Client) {
    let r = bare().await;
    r.set_up().await;
    let c = r.sign_in().await;
    (r, c)
}

impl Rig {
    pub async fn start(tmp: Arc<TempDir>, boot: BootConfig) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // No outages but for tests that make them.
        let fake = Fake::new(20, 0);
        let attest = fake.attest.clone();
        let server = build(boot.clone(), Arc::new(fake), CancellationToken::new()).unwrap();
        let app = server.app.clone();
        let task = tokio::spawn(server.run(listener));
        let r = Self {
            tmp,
            boot,
            app,
            addr,
            attest,
            task,
        };
        r.until("the store is ready", async || r.app.store.is_ready())
            .await;
        r
    }

    pub async fn stop(self) -> (Arc<TempDir>, BootConfig) {
        self.app.stop.cancel();
        self.task.await.unwrap().unwrap();
        (self.tmp, self.boot)
    }

    pub async fn restart(self) -> Self {
        let (tmp, boot) = self.stop().await;
        Self::start(tmp, boot).await
    }

    pub fn dir(&self, name: &str) -> PathBuf {
        self.tmp
            .path()
            .canonicalize()
            .unwrap()
            .join("disks")
            .join(name)
    }

    pub async fn set_up(&self) {
        std::fs::create_dir_all(self.dir("a")).unwrap();
        let hash = cctv_server::auth::password::hash(PASSWORD.into()).await;
        self.app
            .store
            .create_first_user("admin", &hash)
            .await
            .unwrap();
        self.settings(|s| {
            s.storage.data_dir = Some(self.dir("a"));
            s.storage.min_free_gb = 1;
        })
        .await;
    }

    /// Behind the API's back, as `provision` does it.
    pub async fn settings(&self, f: impl FnOnce(&mut Settings)) {
        let (mut s, v) = self.app.store.settings().await.unwrap();
        f(&mut s);
        let audit = cctv_store::NewAudit {
            username: None,
            action: "test",
            detail: String::new(),
            ip: None,
        };
        self.app.store.save_settings(v, &s, audit).await.unwrap();
        let ready = async || {
            let now = self.app.settings.load().1 == v + 1;
            now && matches!(
                self.app.store.storage_state().await,
                Ok(cctv_store::StorageState::Ready)
            )
        };
        self.until("settings are taken over", ready).await;
    }

    pub async fn film(&self) {
        self.settings(|s| {
            s.camera.device = Some(CAMERA.into());
            (s.camera.width, s.camera.height, s.camera.fps) = (640, 360, 15);
        })
        .await;
        self.until("the camera is online", async || {
            self.app.hub.stats.borrow().online
        })
        .await;
    }

    pub fn client(&self) -> Client {
        Client {
            base: format!("http://{}", self.addr),
            http: reqwest::Client::new(),
            jar: Default::default(),
            from: None,
        }
    }

    pub async fn sign_in(&self) -> Client {
        let c = self.client();
        let (status, body) = c
            .post(
                "/api/session",
                json!({"username": "admin", "password": PASSWORD}),
            )
            .await;
        assert_eq!((status, &body), (200, &json!({"status": "ok"})));
        c
    }

    pub async fn until(&self, what: &str, f: impl AsyncFn() -> bool) {
        for _ in 0..400 {
            if f().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("waited in vain until {what}");
    }

    pub async fn pass(&self, at: DateTime<Utc>, face: Option<Embedding>) -> PassageRow {
        self.pass_track(at, face, next_run(), 1).await
    }
    pub async fn pass_track(
        &self,
        at: DateTime<Utc>,
        face: Option<Embedding>,
        run: i64,
        track_id: u64,
    ) -> PassageRow {
        let p = passage(at, face, track_id);
        self.app
            .store
            .insert_passage(run, Arc::new(p))
            .await
            .unwrap()
    }
}

pub fn next_run() -> i64 {
    static N: AtomicI64 = AtomicI64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

pub fn passage(at: DateTime<Utc>, face: Option<Embedding>, track_id: u64) -> Passage {
    Passage {
        track_id,
        joined_track_ids: vec![],
        started_at: at,
        ended_at: at + chrono::Duration::seconds(2),
        direction: Direction::In,
        person_id: None,
        similarity: None,
        face: face.map(|embedding| FaceSample {
            embedding,
            quality: 0.8,
            crop_jpeg: picture(100, 100, [90, 90, 90]),
        }),
        snapshot_jpeg: picture(64, 36, [10, 200, 10]),
    }
}

/// As the fake recogniser sees its six people, or somebody else.
pub fn embedding(who: usize) -> Embedding {
    let mut e = [0.0; EMBEDDING_DIM];
    (e[who * 3], e[who * 3 + 1]) = (0.8, 0.6);
    e
}

pub const RED: [u8; 3] = [220, 60, 60];

pub fn picture(w: u32, h: u32, c: [u8; 3]) -> Vec<u8> {
    cctv_server::run::picture::encode(&image::RgbImage::from_pixel(w, h, image::Rgb(c)), 90)
        .unwrap()
}

pub struct Client {
    pub base: String,
    http: reqwest::Client,
    pub jar: Mutex<BTreeMap<String, String>>,
    /// X-Forwarded-For.
    pub from: Option<String>,
}

pub struct Answer {
    pub status: u16,
    pub headers: reqwest::header::HeaderMap,
    pub body: Vec<u8>,
}
impl Answer {
    pub fn json(&self) -> Value {
        if self.body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&self.body).expect("JSON")
        }
    }
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", |v| v.to_str().unwrap())
    }
}

impl Client {
    pub fn cookies(&self) -> String {
        self.jar
            .lock()
            .unwrap()
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }
    pub fn request(&self, m: Method, path: &str) -> RequestBuilder {
        let mut r = self
            .http
            .request(m, format!("{}{path}", self.base))
            .header("origin", ORIGIN);
        if let Some(ip) = &self.from {
            r = r.header("x-forwarded-for", ip);
        }
        r.header("cookie", self.cookies())
    }
    pub async fn send(&self, r: RequestBuilder) -> Answer {
        let r = r.send().await.unwrap();
        self.keep_cookies(r.headers());
        Answer {
            status: r.status().as_u16(),
            headers: r.headers().clone(),
            body: r.bytes().await.unwrap().to_vec(),
        }
    }
    fn keep_cookies(&self, h: &reqwest::header::HeaderMap) {
        let mut jar = self.jar.lock().unwrap();
        for c in h.get_all("set-cookie") {
            let c = c.to_str().unwrap();
            assert!(c.contains("; HttpOnly; SameSite=Strict"), "{c}");
            let (name, value) = c.split(';').next().unwrap().split_once('=').unwrap();
            if c.contains("Max-Age=0") {
                jar.remove(name);
            } else {
                jar.insert(name.into(), value.into());
            }
        }
    }
    pub async fn fetch(&self, path: &str) -> Answer {
        self.send(self.request(Method::GET, path)).await
    }
    pub async fn get(&self, path: &str) -> (u16, Value) {
        let a = self.fetch(path).await;
        (a.status, a.json())
    }
    pub async fn call(&self, m: Method, path: &str, body: Value) -> (u16, Value) {
        let a = self.send(self.request(m, path).json(&body)).await;
        (a.status, a.json())
    }
    pub async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.call(Method::POST, path, body).await
    }
    pub async fn put(&self, path: &str, body: Value) -> (u16, Value) {
        self.call(Method::PUT, path, body).await
    }
    pub async fn patch(&self, path: &str, body: Value) -> (u16, Value) {
        self.call(Method::PATCH, path, body).await
    }
    pub async fn delete(&self, path: &str) -> (u16, Value) {
        let a = self.send(self.request(Method::DELETE, path)).await;
        (a.status, a.json())
    }
    pub async fn upload(&self, path: &str, image: Vec<u8>) -> (u16, Value) {
        let part = reqwest::multipart::Part::bytes(image).file_name("x.jpg");
        let form = reqwest::multipart::Form::new().part("image", part);
        let a = self
            .send(self.request(Method::POST, path).multipart(form))
            .await;
        (a.status, a.json())
    }

    /// Takes the settings, changes them and puts them.
    pub async fn configure(&self, query: &str, f: impl FnOnce(&mut Value)) -> (u16, Value) {
        let (_, mut v) = self.get("/api/settings").await;
        f(&mut v["settings"]);
        self.put(
            &format!("/api/settings{query}"),
            json!({"version": v["version"], "settings": v["settings"]}),
        )
        .await
    }

    pub async fn socket(&self, path: &str, origin: &str) -> Result<Socket, u16> {
        use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};
        let mut r = format!("{}{path}", self.base.replace("http", "ws"))
            .into_client_request()
            .unwrap();
        r.headers_mut().insert("origin", origin.parse().unwrap());
        r.headers_mut()
            .insert("cookie", self.cookies().parse().unwrap());
        match tokio_tungstenite::connect_async(r).await {
            Ok((ws, _)) => Ok(ws),
            Err(tungstenite::Error::Http(r)) => Err(r.status().as_u16()),
            Err(e) => panic!("{e}"),
        }
    }
}

pub type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("")
}

pub fn time(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// A recording's file, not yet indexed.
pub fn footage(r: &Rig, at: DateTime<Utc>, seconds: i64) -> cctv_core::SegmentClosed {
    let dir = r.dir("a").join("recordings/2026/12/22");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{}.mp4", at.format("%Y-%m-%dT%H-%M-%S%.3f%z")));
    std::fs::write(&path, (0..100_000).map(|i| i as u8).collect::<Vec<_>>()).unwrap();
    cctv_core::SegmentClosed {
        path,
        started_at: at,
        ended_at: at + chrono::Duration::seconds(seconds),
        bytes: 100_000,
        had_motion: true,
    }
}

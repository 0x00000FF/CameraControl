//! A throwaway PostgreSQL for tests, one database per test.
//!
//! Uses `CCTV_TEST_DATABASE_URL` (a server where databases may be created) or
//! else starts a `postgres:18` container on a random loopback port. A helper
//! process removes it when the test process ends, however that happens.
#![allow(dead_code)]
use cctv_core::config::BootConfig;
use sqlx::{Connection, PgConnection};
use std::{
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Command, Stdio},
    sync::OnceLock,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const HELPER: &str = r#"
trap '' INT TERM HUP
docker run -d --rm --name "$1" -e POSTGRES_PASSWORD=test -p 127.0.0.1::5432 --tmpfs /var/lib/postgresql \
  postgres:18 -c fsync=off -c max_connections=400 >/dev/null || exit 1
docker port "$1" 5432/tcp
cat >/dev/null
docker rm -f "$1" >/dev/null 2>&1
"#;

struct Server {
    url: String,
    // Its stdin closes with this process, which ends the container.
    _helper: Option<Child>,
}

fn server() -> &'static Server {
    static SERVER: OnceLock<Server> = OnceLock::new();
    SERVER.get_or_init(|| match std::env::var("CCTV_TEST_DATABASE_URL") {
        Ok(url) => Server {
            url: url.trim_end_matches('/').to_owned(),
            _helper: None,
        },
        Err(_) => start_container(),
    })
}

fn start_container() -> Server {
    let name = format!("cctv-test-{}", unique());
    let mut child = Command::new("sh")
        .args(["-c", HELPER, "sh", &name])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("sh");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let addr = line.trim();
    assert!(!addr.is_empty(), "could not start a postgres:18 container");
    Server {
        url: format!("postgres://postgres:test@{addr}"),
        _helper: Some(child),
    }
}

pub fn unique() -> String {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(
        "{t:x}_{}",
        N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

/// A way to the test database that can be cut and restored.
pub struct Proxy {
    addr: std::net::SocketAddr,
    target: String,
    task: Option<tokio::task::JoinHandle<()>>,
}
impl Proxy {
    /// Returns the proxy and `url` changed to go through it.
    pub async fn start(url: &str) -> (Self, String) {
        let target = url
            .split('@')
            .nth(1)
            .unwrap()
            .split('/')
            .next()
            .unwrap()
            .to_owned();
        let addr = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        let through = url.replace(&target, &addr.to_string());
        let mut p = Self {
            addr,
            target,
            task: None,
        };
        p.up().await;
        (p, through)
    }
    pub async fn up(&mut self) {
        let (l, target) = (
            tokio::net::TcpListener::bind(self.addr).await.unwrap(),
            self.target.clone(),
        );
        self.task = Some(tokio::spawn(async move {
            // Dropping the set ends every connection.
            let mut open = tokio::task::JoinSet::new();
            while let Ok((mut a, _)) = l.accept().await {
                let target = target.clone();
                open.spawn(async move {
                    let mut b = tokio::net::TcpStream::connect(target).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
                });
            }
        }));
    }
    pub async fn down(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
            let _ = t.await;
        }
    }
}

async fn create_database(server: &str) -> String {
    let admin = format!("{server}/postgres");
    let mut c = None;
    for _ in 0..120 {
        match PgConnection::connect(&admin).await {
            Ok(x) => {
                c = Some(x);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
    let mut c = c.expect("the test database did not come up");
    let name = format!("t_{}", unique());
    // `name` is made of hex digits and underscores.
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&mut c)
        .await
        .unwrap();
    c.close().await.unwrap();
    format!("{server}/{name}")
}

pub async fn database() -> String {
    let s = tokio::task::spawn_blocking(server).await.unwrap();
    create_database(&s.url).await
}

/// pg_dump, pg_restore and psql of the server's version, without having them
/// installed.
pub fn programs() -> &'static Path {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    let d = DIR.get_or_init(|| {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        for name in ["pg_dump", "pg_restore", "psql"] {
            let pass: String = ["PGHOST", "PGPORT", "PGUSER", "PGPASSWORD", "PGDATABASE", "PGOPTIONS", "PGCONNECT_TIMEOUT", "LC_ALL"]
                .map(|v| format!(" -e {v}"))
                .concat();
            let p = d.path().join(name);
            let script = format!("#!/bin/sh\nexec docker run --rm -i --network host{pass} postgres:18 {name} \"$@\"\n");
            std::fs::write(&p, script).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        d
    });
    d.path()
}

/// A configuration below `dir`: `face.key` is the key, `disks` the storage root.
pub fn config(dir: &Path, database: &str) -> BootConfig {
    let root = dir.join("disks");
    std::fs::create_dir_all(&root).unwrap();
    let text = format!(
        "key_file = {:?}\nstorage_roots = [{root:?}]\n[database]\nurl = {database:?}\n[models]\ndir = {dir:?}\n",
        dir.join("face.key")
    );
    toml::from_str(&text).unwrap()
}

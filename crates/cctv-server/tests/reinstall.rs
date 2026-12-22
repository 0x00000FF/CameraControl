//! The program as the installer runs it, from provisioning to a move to
//! another machine; then backups and the pause of deletion over HTTP.
mod common;

use chrono::{Duration, Utc};
use common::*;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::Arc,
};

/// Runs the program. Answer, whether it succeeded, and its log.
fn cli(args: &[&str], input: &Value) -> (Value, bool, String) {
    let path = format!(
        "{}:{}",
        db::programs().display(),
        std::env::var("PATH").unwrap()
    );
    let mut c = Command::new(env!("CARGO_BIN_EXE_cctv-server"))
        .args(args)
        .env("PATH", path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let out = c.wait_with_output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "one line, one object: {text}");
    (
        serde_json::from_str(&text).unwrap(),
        out.status.success(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

async fn run(args: &[&str], input: Value) -> (Value, bool, String) {
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    tokio::task::spawn_blocking(move || {
        cli(&args.iter().map(String::as_str).collect::<Vec<_>>(), &input)
    })
    .await
    .unwrap()
}

fn config_file(boot: &cctv_core::config::BootConfig, tmp: &Path) -> String {
    let text = format!(
        "key_file = {:?}\nstorage_roots = {:?}\n[server]\npublic_url = {ORIGIN:?}\nsecure_cookie = false\n[database]\nurl = {:?}\n[models]\ndir = {tmp:?}\n",
        boot.key_file, boot.storage_roots, boot.database.url,
    );
    let p = tmp.join("config.toml");
    std::fs::write(&p, text).unwrap();
    p.to_str().unwrap().to_owned()
}

fn copy(from: &Path, to: &Path) {
    assert!(
        Command::new("cp")
            .arg("-r")
            .args([from, to])
            .status()
            .unwrap()
            .success()
    );
}

/// All files and their sizes.
fn listing(dir: &Path) -> String {
    String::from_utf8(
        Command::new("find")
            .arg(dir)
            .args(["-printf", "%P %s %T@\n"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
}

async fn ready(r: &Rig) {
    r.until("the disk is in use", async || {
        matches!(
            r.app.store.storage_state().await,
            Ok(cctv_store::StorageState::Ready)
        )
    })
    .await;
}

#[tokio::test]
async fn from_one_machine_to_the_next() {
    cctv_store::use_client_programs(db::programs().to_owned());
    // The first one.
    let (tmp, boot) = boot().await;
    let config = config_file(&boot, tmp.path());
    let data = boot.storage_roots[0].join("a");
    std::fs::create_dir(&data).unwrap();
    let input = json!({"username": "admin", "password": PASSWORD, "data_dir": data});
    let (v, ok, log) = run(&["--config", &config, "provision"], input.clone()).await;
    assert!(ok, "{v}");
    let key = v["recovery_key"].as_str().unwrap().to_owned();
    assert_eq!(key.len(), 69);
    assert!(!log.contains(&key) && !log.contains(PASSWORD));
    let (v, ok, _) = run(&["--config", &config, "provision"], input).await;
    assert_eq!((ok, code(&v)), (false, "already_set_up"));

    let r = Rig::start(tmp, boot).await;
    ready(&r).await;
    let c = r.sign_in().await;
    let old = Utc::now() - Duration::days(900);
    for days in [900, 1] {
        r.app
            .store
            .index_segment(&footage(&r, Utc::now() - Duration::days(days), 60))
            .await
            .unwrap();
    }
    r.app.hash.notify_one();
    r.until("both are hashed", async || {
        let c = r.app.store.integrity_check().await.unwrap();
        (c.total, c.unchecked) == (2, 0)
    })
    .await;
    r.pass(old, Some(embedding(1))).await;
    let (s, v) = c.post("/api/backups", json!({})).await;
    assert_eq!(
        (s, v["items"][0]["ok"].as_bool(), &v["last_error"]),
        (200, Some(true), &Value::Null),
        "{v}"
    );
    let name = v["items"][0]["name"].as_str().unwrap().to_owned();
    assert_eq!(
        c.post("/api/security/recovery-key", json!({})).await.1["recovery_key"],
        json!(key)
    );
    // Settings and people as the API shows them, to compare.
    let shown = async |c: &Client| {
        let mut out = vec![];
        for p in [
            "/api/people?registered=false",
            "/api/passages",
            "/api/labels",
        ] {
            out.push(c.get(p).await.1);
        }
        out
    };
    let before = shown(&c).await;
    let (tmp, _) = r.stop().await;

    // The second machine has the disk at another place.
    let (tmp2, boot2) = common::boot().await;
    let config = config_file(&boot2, tmp2.path());
    let data2 = boot2.storage_roots[0].join("b");
    copy(&data, &data2);
    let dir = data2.to_str().unwrap();
    let file = data2
        .join("backup")
        .join(&name)
        .to_str()
        .unwrap()
        .to_owned();
    let files = listing(&data2);
    let (v, ok, log) = run(
        &["inspect", "--data-dir", dir, "--backup", &file],
        json!({"recovery_key": key}),
    )
    .await;
    assert!(ok, "{v}");
    assert_eq!(
        (
            &v["recordings"]["count"],
            &v["backups"][0]["ok"],
            v["marker"].is_string()
        ),
        (&json!(2), &json!(true), true)
    );
    let d = &v["database"];
    assert_eq!(
        (&d["encrypted"], &d["recovery_key_ok"], &d["newer"]),
        (&json!(true), &json!(true), &json!(false))
    );
    assert_eq!(
        (&d["administrators"], &d["passages"]),
        (&json!(["admin"]), &json!(1))
    );
    assert!(!log.contains(&key));
    let (v, _, _) = run(&["inspect", "--data-dir", dir], json!({})).await;
    assert!(v["database"].is_null());
    let (v, ok, _) = run(
        &["inspect", "--data-dir", dir],
        json!({"recovery_key": "ABCD"}),
    )
    .await;
    assert_eq!((ok, code(&v)), (false, "recovery_key_invalid"));
    let (v, ok, _) = run(&["inspect", "--database", &boot2.database.url], json!({})).await;
    assert!(ok && v["database"].is_null(), "{v}");
    assert_eq!(listing(&data2), files, "looking changes nothing");
    let bad = tmp2.path().join("bad.dump");
    std::fs::write(&bad, "x").unwrap();
    let (v, ok, _) = run(&["inspect", "--backup", bad.to_str().unwrap()], json!({})).await;
    assert_eq!(
        (ok, &v["backup"]["ok"], &v["database"]),
        (true, &json!(false), &Value::Null)
    );

    for _ in 0..2 {
        let (v, ok, _) = run(
            &["--config", &config, "restore", "--backup", &file],
            json!({}),
        )
        .await;
        assert_eq!((ok, &v["status"]), (true, &json!("ok")), "{v}");
    }
    let adopt = async |more: Value, password: &str, reset: bool| {
        let mut i = json!({"data_dir": dir, "administrator": {"username": "admin", "password": password, "reset": reset}});
        i.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        run(&["--config", &config, "adopt"], i).await
    };
    let (v, ok, _) = adopt(json!({"recovery_key": key}), "wrong password", false).await;
    assert_eq!((ok, code(&v)), (false, "invalid_credentials"));
    let (v, ok, _) = adopt(json!({}), PASSWORD, false).await;
    assert_eq!((ok, code(&v)), (false, "recovery_key_required"));
    for _ in 0..2 {
        let (v, ok, log) = adopt(json!({"recovery_key": key}), PASSWORD, false).await;
        assert!(ok, "{v}");
        assert_eq!(
            (
                &v["encrypted"],
                &v["recovery_key"],
                &v["would_delete"]["recordings"]
            ),
            (&json!("kept"), &Value::Null, &json!(1))
        );
        assert!(!log.contains(&key) && !log.contains(PASSWORD));
    }

    // It runs, and keeps what the old one would have deleted.
    let r = Rig::start(tmp2, boot2).await;
    ready(&r).await;
    let c = r.sign_in().await;
    r.app.hash.notify_one();
    r.until("all footage is compared", async || {
        c.get("/api/integrity").await.1["running"] == false
    })
    .await;
    let (_, v) = c.get("/api/integrity").await;
    assert_eq!(
        (&v["total"], &v["mismatched"], &v["missing"]),
        (&json!(2), &json!(0), &json!(0))
    );
    r.app.store.maintain(Utc::now()).await.unwrap();
    // Only the unregistered visitor's face has expired; the passage and its
    // picture stay.
    let mut left = before;
    left[0] = json!([]);
    left[1]["items"][0]["face_url"] = Value::Null;
    assert_eq!(shown(&c).await, left);
    assert_eq!(c.fetch("/api/passages/1/snapshot.jpg").await.status, 200);
    assert_eq!(c.fetch("/api/passages/1/face.jpg").await.status, 404);
    let (_, v) = c.get("/api/retention").await;
    assert_eq!(
        (&v["paused"], &v["reason"], &v["would_delete"]["recordings"]),
        (&json!(true), &json!("reinstalled"), &json!(1))
    );
    let (s, v) = c.post("/api/retention/resume", json!({})).await;
    assert_eq!((s, &v["paused"]), (200, &json!(false)));
    r.app.store.maintain(Utc::now()).await.unwrap();
    assert!(
        r.app
            .store
            .recording_stats()
            .await
            .unwrap()
            .oldest_at
            .unwrap()
            > old + Duration::days(800)
    );
    let (_, v) = c.post("/api/retention/pause", json!({})).await;
    assert_eq!(v["reason"], "manual");

    // A new password, for a host whose administrator forgot it.
    let (tmp2, boot2) = r.stop().await;
    let i = json!({"data_dir": data2, "administrator": {"username": "ADMIN", "password": "another password", "reset": true}});
    let (v, ok, _) = run(&["--config", &config, "adopt"], i).await;
    assert!(ok, "{v}");
    let r = Rig::start(tmp2, boot2).await;
    let login = async |p: &str| {
        r.client()
            .post("/api/session", json!({"username": "admin", "password": p}))
            .await
            .0
    };
    assert_eq!(
        (login(PASSWORD).await, login("another password").await),
        (401, 200)
    );
    drop(tmp);
}

#[tokio::test]
async fn provisioning_on_old_footage_pauses_deletion() {
    let (r, _) = rig().await;
    let r = Arc::new(r);
    r.app
        .store
        .index_segment(&footage(&r, Utc::now() - Duration::days(900), 60))
        .await
        .unwrap();
    let (tmp2, boot2) = common::boot().await;
    let config = config_file(&boot2, tmp2.path());
    let data = boot2.storage_roots[0].join("b");
    copy(&r.dir("a"), &data);
    let (v, ok, _) = run(
        &["--config", &config, "provision"],
        json!({"username": "admin", "password": PASSWORD, "data_dir": data}),
    )
    .await;
    assert!(ok, "{v}");
    let n = Rig::start(tmp2, boot2).await;
    let c = n.sign_in().await;
    n.app.store.maintain(Utc::now()).await.unwrap();
    let (_, v) = c.get("/api/retention").await;
    assert_eq!(
        (&v["reason"], &v["would_delete"]["recordings"]),
        (&json!("reinstalled"), &json!(1))
    );
}

#[tokio::test]
async fn a_failed_backup_shows() {
    let (r, c) = rig().await;
    // Nothing answers to pg_dump in this directory.
    let _ = std::fs::write(r.dir("a").join("backup"), "in the way");
    let (s, v) = c.post("/api/backups", json!({})).await;
    assert_eq!((s, code(&v)), (500, "backup_failed"), "{v}");
    assert_eq!(
        c.get("/api/status").await.1["backup"]["error"]["code"],
        "backup_failed"
    );
}

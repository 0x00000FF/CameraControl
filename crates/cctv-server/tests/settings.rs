mod common;

use cctv_server::{
    provision,
    run::fake::{CAMERA, DEAD_CAMERA, Fake},
};
use common::*;
use serde_json::{Value, json};
use std::fs;

#[tokio::test]
async fn works_before_anything_is_chosen() {
    let r = bare().await;
    let hash = cctv_server::auth::password::hash(PASSWORD.into()).await;
    r.app.store.create_first_user("admin", &hash).await.unwrap();
    let c = r.sign_in().await;
    let (_, v) = c.get("/api/status").await;
    assert_eq!(
        (&v["missing"], &v["capture"]["online"]),
        (&json!(["camera.device", "storage.data_dir"]), &json!(false))
    );
    let (_, v) = c.get("/api/settings").await;
    assert_eq!(
        (&v["version"], &v["settings"]["camera"]["timezone"]),
        (&json!(0), &Value::Null)
    );
    let zone = v["system_timezone"].clone();
    assert!(zone.is_string());
    assert_eq!(c.get("/api/session").await.1["timezone"], zone);
    assert_eq!(c.get("/api/live/snapshot.jpg").await.0, 503);
    assert_eq!(c.get("/api/settings/cameras").await.1[0]["device"], CAMERA);
    assert_eq!(
        c.get("/api/settings/encoders").await.1[0]["reason"]["code"],
        "encoder_unavailable"
    );
    assert_eq!(c.get("/api/settings/camera/controls").await.0, 409);
    let (_, v) = c
        .get(&format!("/api/settings/camera/controls?device={CAMERA}"))
        .await;
    assert_eq!(v[0]["name"], "brightness");

    // The guided setup: a new directory, then everything at once.
    let root = c.get("/api/settings/storage/volumes").await.1[0]["path"]
        .as_str()
        .unwrap()
        .to_owned();
    let (_, d) = c
        .post(
            "/api/settings/storage/directories",
            json!({"path": format!("{root}/cctv")}),
        )
        .await;
    assert_eq!(d["writable"], true);
    let (s, v) = c
        .configure("", |s| {
            s["storage"]["data_dir"] = d["path"].clone();
            s["storage"]["min_free_gb"] = 1.into();
            s["camera"]["device"] = CAMERA.into();
            s["camera"]["timezone"] = "America/New_York".into();
        })
        .await;
    assert_eq!(
        (s, &v["version"], &v["restarted"]),
        (200, &json!(1), &json!(["capture"])),
        "{v}"
    );
    assert_eq!(c.get("/api/status").await.1["capture"]["online"], true);
    assert_eq!(
        c.get("/api/session").await.1["timezone"],
        "America/New_York"
    );
    let (_, log) = c.get("/api/audit").await;
    assert!(
        log.to_string()
            .contains(r#"\"camera.timezone\":[null,\"America/New_York\"]"#),
        "{log}"
    );
}

#[tokio::test]
async fn directories_stay_below_the_roots() {
    let (r, c) = rig().await;
    let root = r.dir("");
    let outside = r.tmp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
    let shown = |p: &str| format!("{}/{p}", root.display()).replace("//", "/");
    let list = async |p: &str| {
        let (_, v) = c
            .get(&format!("/api/settings/storage/directories?path={p}"))
            .await;
        code(&v).to_owned()
    };
    assert_eq!(list(&shown("")).await, "");
    for p in [
        "/",
        "/etc",
        &shown(".."),
        &shown("a/../.."),
        &shown("link"),
        outside.to_str().unwrap(),
    ] {
        assert_eq!(list(p).await, "outside_roots", "{p}");
    }
    let create = async |p: String| {
        code(
            &c.post("/api/settings/storage/directories", json!({"path": p}))
                .await
                .1,
        )
        .to_owned()
    };
    assert_eq!(create(shown("link/x")).await, "outside_roots");
    assert_eq!(create(shown("../x")).await, "outside_roots");
    assert_eq!(create(shown("a")).await, "directory_exists");
    let (s, v) = c
        .configure("", |s| s["storage"]["data_dir"] = shown("link").into())
        .await;
    assert_eq!(
        (s, &v["error"]["fields"]["storage.data_dir"]["code"]),
        (422, &json!("outside_roots"))
    );
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[tokio::test]
async fn bad_values_are_named() {
    let (r, c) = rig().await;
    let (s, v) = c
        .configure("", |s| {
            s["camera"]["device"] = "-i /etc/passwd".into();
            s["camera"]["name"] = "".into();
            s["storage"]["retention_days"] = 0.into();
            s["video"]["vaapi_device"] = "-y".into();
            s["vision"]["match_threshold"] = 2.0.into();
            s["timestamping"]["services"] = json!([{"id": "a", "name": "a", "kind": "rfc3161", "url": "file:///x", "enabled": true}]);
        })
        .await;
    let f = &v["error"]["fields"];
    assert_eq!((s, code(&v)), (422, "invalid_settings"));
    let is = |k: &str| f[k]["code"].as_str().unwrap_or("").to_owned();
    assert_eq!(is("camera.device"), "unknown_camera");
    assert_eq!(is("camera.name"), "invalid_text");
    assert_eq!(is("storage.retention_days"), "out_of_range");
    assert_eq!(
        f["storage.retention_days"]["params"],
        json!({"min": 1, "max": 3650})
    );
    assert_eq!(is("video.vaapi_device"), "unknown_device");
    assert_eq!(is("vision.match_threshold"), "out_of_range");
    assert_eq!(is("timestamping.services.0.url"), "invalid_url");
    let (_, v) = c
        .configure("", |s| s["camera"]["fps"] = "many".into())
        .await;
    assert_eq!(v["error"]["fields"]["camera.fps"]["code"], "invalid_value");
    let (_, v) = c
        .configure("", |s| s["video"]["ffmpeg"] = "/bin/sh".into())
        .await;
    assert_eq!(code(&v), "invalid_settings");
    r.film().await;
    let (_, v) = c.configure("", |s| s["camera"]["fps"] = 29.into()).await;
    assert_eq!(
        v["error"]["fields"]["camera.fps"]["code"],
        "unsupported_fps"
    );
    let (_, v) = c.configure("", |s| s["camera"]["width"] = 641.into()).await;
    assert_eq!(
        v["error"]["fields"]["camera.width"]["code"],
        "unsupported_size"
    );
    let (_, v) = c
        .configure("", |s| {
            s["camera"]["controls"] = json!({"brightness": 999, "nope": 1})
        })
        .await;
    assert_eq!(
        v["error"]["fields"]["camera.controls.brightness"]["code"],
        "out_of_range"
    );
    assert_eq!(
        v["error"]["fields"]["camera.controls.nope"]["code"],
        "unknown_control"
    );
}

#[tokio::test]
async fn two_editors_and_a_camera_that_fails() {
    let (r, c) = rig().await;
    r.film().await;
    let (_, v) = c.get("/api/settings").await;
    let put = |name: &str| {
        let mut s = v["settings"].clone();
        s["camera"]["name"] = name.into();
        json!({"version": v["version"], "settings": s})
    };
    let (a, b) = tokio::join!(
        c.put("/api/settings", put("x")),
        c.put("/api/settings", put("y"))
    );
    let mut got = [a.0, b.0];
    got.sort();
    assert_eq!(got, [200, 409]);
    let winner = c.get("/api/settings").await.1;

    let (s, e) = c
        .configure("", |s| s["camera"]["device"] = DEAD_CAMERA.into())
        .await;
    assert_eq!((s, code(&e)), (422, "camera_failed"));
    assert_eq!(
        c.get("/api/settings").await.1,
        winner,
        "the old settings are back"
    );
    r.until("the old camera is back", async || {
        r.app.hub.stats.borrow().online
    })
    .await;
    let (s, e) = c
        .configure("?force=true", |s| {
            s["camera"]["device"] = DEAD_CAMERA.into()
        })
        .await;
    assert_eq!(s, 200, "{e}");
    assert_eq!(c.get("/api/status").await.1["capture"]["online"], false);
}

#[tokio::test]
async fn moving_storage_and_losing_it() {
    let (r, c) = rig().await;
    r.film().await;
    c.configure("", |s| s["recording"]["mode"] = "continuous".into())
        .await;
    let list = async || {
        let now = chrono::Utc::now();
        let (a, b) = (
            time(now - chrono::Duration::minutes(5)),
            time(now + chrono::Duration::minutes(5)),
        );
        c.get(&format!("/api/recordings?from={a}&to={b}"))
            .await
            .1
            .as_array()
            .unwrap()
            .clone()
    };
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    fs::create_dir(r.dir("b")).unwrap();
    let (s, v) = c
        .configure("", |s| s["storage"]["data_dir"] = json!(r.dir("b")))
        .await;
    assert_eq!((s, &v["restarted"]), (200, &json!(["capture"])), "{v}");
    r.until("the old footage is indexed", async || {
        !list().await.is_empty()
    })
    .await;
    let id = list().await[0]["id"].clone();
    assert_eq!(
        c.fetch(&format!("/api/recordings/{id}.mp4")).await.status,
        200,
        "old footage still plays"
    );

    // The disk goes away: its marker is gone.
    r.until("filming again", async || r.app.hub.stats.borrow().recording)
        .await;
    fs::rename(r.dir("b"), r.dir("gone")).unwrap();
    fs::create_dir(r.dir("b")).unwrap();
    r.until("it is noticed", async || {
        !c.get("/api/status").await.1["storage"]["error"].is_null()
    })
    .await;
    let (_, v) = c.get("/api/status").await;
    assert_eq!(
        (&v["storage"]["error"]["code"], &v["capture"]["online"]),
        (&json!("storage_missing"), &json!(false))
    );
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    assert_eq!(
        fs::read_dir(r.dir("b")).unwrap().count(),
        0,
        "nothing is written beside the mount"
    );
    fs::remove_dir(r.dir("b")).unwrap();
    fs::rename(r.dir("gone"), r.dir("b")).unwrap();
    r.until("it goes on by itself", async || {
        r.app.hub.stats.borrow().recording
    })
    .await;
    assert_eq!(
        c.get("/api/status").await.1["storage"]["error"],
        Value::Null
    );
}

#[tokio::test]
async fn provisioning_beside_a_running_server() {
    let r = bare().await;
    let input = |dir: &str| {
        json!({"username": "admin", "password": PASSWORD, "data_dir": r.dir(dir)}).to_string()
    };
    let run = async |i: String| provision::run(&r.boot, &Fake::default(), &i).await;
    let (e, status) = run(input("missing")).await.unwrap_err();
    assert_eq!((code(&e), status), ("invalid_settings", 1));
    fs::create_dir(r.dir("a")).unwrap();
    let (e, _) = run(input("a").replace(PASSWORD, "short"))
        .await
        .unwrap_err();
    assert_eq!(code(&e), "weak_password");
    let (e, _) = run(format!("{}x", input("a"))).await.unwrap_err();
    assert!(!e.to_string().contains(PASSWORD));
    let v = run(input("a")).await.unwrap();
    assert_eq!(v["status"], "ok");
    r.until("the server notices", async || {
        r.app.settings.load().0.storage.data_dir == Some(r.dir("a"))
    })
    .await;
    let c = r.sign_in().await;
    r.until("storage is ready", async || {
        c.get("/api/status").await.1["storage"]["total_bytes"].as_u64() > Some(0)
    })
    .await;
    let (e, status) = run(input("a")).await.unwrap_err();
    assert_eq!((code(&e), status), ("already_set_up", 3));
    let t = r.app.auth.new_setup_token();
    let b = json!({"setup_token": t, "username": "eve", "password": PASSWORD});
    assert_eq!(
        code(&r.client().post("/api/setup", b).await.1),
        "already_set_up"
    );
}

#[tokio::test]
async fn a_full_disk_stops_recording_until_there_is_room() {
    let (r, c) = rig().await;
    let storage = async || c.get("/api/status").await.1["storage"].clone();
    let now = chrono::Utc::now();
    let old = footage(&r, now - chrono::Duration::hours(10), 60);
    r.app.store.index_segment(&old).await.unwrap();
    let level = async |bytes: u64| {
        r.app.store.pretend_free(Some(bytes));
        // The supervisor looks every two seconds, the status keeps for 1.5.
        tokio::time::sleep(std::time::Duration::from_millis(4500)).await;
    };
    level(900_000_000).await;
    let s = storage().await;
    let (cleanup, stop) = (
        s["cleanup_below_bytes"].as_u64().unwrap(),
        s["stop_below_bytes"].as_u64().unwrap(),
    );
    assert_eq!(
        (cleanup, stop, &s["free_bytes"]),
        (1_000_000_000, 250_000_000, &json!(900_000_000))
    );
    assert_eq!(
        (
            &s["retention_paused"],
            &s["recording_stops_at"],
            &s["error"]
        ),
        (&json!(false), &Value::Null, &Value::Null)
    );

    r.settings(|s| s.recording.mode = cctv_core::config::RecordingMode::Continuous)
        .await;
    r.film().await;
    let (st, _) = c.post("/api/retention/pause", json!({})).await;
    assert_eq!(st, 200);
    level(400_000_000).await;
    let s = storage().await;
    assert_eq!(
        (&s["retention_paused"], &s["error"]),
        (&json!(true), &Value::Null)
    );
    let at: chrono::DateTime<chrono::Utc> =
        s["recording_stops_at"].as_str().unwrap().parse().unwrap();
    assert!(at > now, "{at}");
    r.until("something is being recorded", async || {
        r.app.hub.stats.borrow().recording
    })
    .await;

    level(stop - 1).await;
    let (_, v) = c.get("/api/status").await;
    assert_eq!(
        (&v["capture"]["online"], &v["capture"]["recording"]),
        (&json!(false), &json!(false))
    );
    let e = &v["storage"]["error"];
    assert_eq!(
        (&e["code"], &e["params"]["free_bytes"]),
        (&json!("storage_full"), &json!(stop - 1)),
        "{v}"
    );
    assert_eq!(v["storage"]["recording_stops_at"], Value::Null);
    // The open file was finished and is indexed.
    let since = now - chrono::Duration::minutes(5);
    let done = async || {
        r.app
            .store
            .recordings(since, chrono::Utc::now())
            .await
            .unwrap()
            .len()
    };
    r.until("the last file is indexed", async || done().await > 0)
        .await;
    let files = done().await;

    // A little room is not enough.
    level(stop + 1).await;
    let (_, v) = c.get("/api/status").await;
    assert_eq!(
        (&v["capture"]["online"], &v["storage"]["error"]["code"]),
        (&json!(false), &json!("storage_full"))
    );
    assert_eq!(done().await, files);

    level(stop * 2).await;
    r.until("recording goes on by itself", async || {
        r.app.hub.stats.borrow().recording
    })
    .await;
    assert_eq!(storage().await["error"], Value::Null);
}

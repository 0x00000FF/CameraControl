mod common;

use cctv_core::{MotionState, NormRect, Passage, TrackBox, TrackUpdate};
use cctv_store::{MotionReason, MotionSpan, OutageKind, Span};
use chrono::{DateTime, Duration, Utc};
use common::*;
use futures_util::StreamExt;
use reqwest::Method;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

fn ids(v: &Value) -> Vec<i64> {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_i64().unwrap())
        .collect()
}

fn ago(minutes: i64) -> DateTime<Utc> {
    chrono::SubsecRound::trunc_subsecs(Utc::now(), 3) - Duration::minutes(minutes)
}

#[tokio::test]
async fn passages_people_and_labels() {
    let (r, c) = rig().await;
    let a = r.pass(ago(50), Some(embedding(0))).await;
    let b = r.pass(ago(40), Some(embedding(1))).await;
    let n = r.pass(ago(30), None).await;
    let a2 = r.pass(ago(20), Some(embedding(0))).await;
    let (_, all) = c.get("/api/passages").await;
    assert_eq!(ids(&all), [a2.id, n.id, b.id, a.id]);
    let p = &all["items"][0];
    assert_eq!(
        (&p["person"]["name"], &p["person"]["temp_no"]),
        (&Value::Null, &json!(1))
    );
    assert_eq!(
        p["person"]["id"], all["items"][3]["person"]["id"],
        "the same stranger again"
    );
    assert_eq!(
        (&all["items"][1]["person"], &all["items"][1]["face_url"]),
        (&Value::Null, &Value::Null)
    );
    let stranger = p["person"]["id"].as_i64().unwrap();
    let second = b.person.unwrap().id;

    // Pages.
    let (_, one) = c.get("/api/passages?limit=3").await;
    let (_, two) = c
        .get(&format!(
            "/api/passages?limit=3&cursor={}",
            one["next_cursor"].as_str().unwrap()
        ))
        .await;
    assert_eq!((ids(&two), &two["next_cursor"]), (vec![a.id], &Value::Null));

    // Registration needs consent.
    let path = format!("/api/people/{stranger}/register");
    assert_eq!(
        code(&c.post(&path, json!({"name": "김철수", "note": ""})).await.1),
        "consent_required"
    );
    let (s, p) = c
        .post(
            &path,
            json!({"name": "김철수", "note": "", "consent": true}),
        )
        .await;
    assert_eq!(
        (s, &p["registered"], &p["temp_no"], &p["expires_at"]),
        (200, &json!(true), &Value::Null, &Value::Null)
    );

    let (_, l) = c
        .post("/api/labels", json!({"name": "직원", "color": "teal"}))
        .await;
    let label = l["id"].as_i64().unwrap();
    assert_eq!(
        code(
            &c.post("/api/labels", json!({"name": "직원", "color": "teal"}))
                .await
                .1
        ),
        "label_exists"
    );
    assert_eq!(
        code(
            &c.post("/api/labels", json!({"name": "x", "color": "beige"}))
                .await
                .1
        ),
        "invalid_color"
    );
    c.put(
        &format!("/api/people/{stranger}/labels"),
        json!({"label_ids": [label]}),
    )
    .await;
    assert_eq!(c.get("/api/labels").await.1[0]["people_count"], 1);

    let find = async |q: &str| ids(&c.get(&format!("/api/passages?{q}")).await.1);
    assert_eq!(find("kind=registered").await, [a2.id, a.id]);
    assert_eq!(find("kind=unregistered").await, [b.id]);
    assert_eq!(find("kind=noface").await, [n.id]);
    assert_eq!(find(&format!("label_id={label}")).await, [a2.id, a.id]);
    assert_eq!(
        find(&format!("person_id={stranger}&person_id={second}")).await,
        [a2.id, b.id, a.id]
    );
    assert_eq!(
        find(&format!("person_id={second}&label_id={label}")).await,
        Vec::<i64>::new()
    );
    assert_eq!(find("q=%EC%A7%81%EC%9B%90").await, [a2.id, a.id]);
    assert_eq!(find("q=%232").await, [b.id], "by number");
    assert_eq!(
        find(&format!("from={}&to={}", time(ago(45)), time(ago(25)))).await,
        [n.id, b.id]
    );
    assert_eq!(find("direction=out").await, Vec::<i64>::new());
    for bad in ["kind=x", "person_id=x", "from=yesterday", "cursor=x"] {
        assert_eq!(
            code(&c.get(&format!("/api/passages?{bad}")).await.1),
            "invalid_request",
            "{bad}"
        );
    }

    // Correction.
    let path = format!("/api/passages/{}", n.id);
    let (_, v) = c
        .patch(
            &path,
            json!({"person_id": stranger, "direction": "out", "note": "=1+1"}),
        )
        .await;
    assert_eq!(
        (&v["person"]["name"], &v["direction"]),
        (&json!("김철수"), &json!("out"))
    );
    assert_eq!(
        code(&c.patch(&path, json!({"learn": true})).await.1),
        "no_face"
    );
    assert_eq!(
        c.patch(&path, json!({"person_id": null})).await.1["person"],
        Value::Null
    );
    assert_eq!(
        code(&c.patch(&path, json!({"person_id": 999})).await.1),
        "unknown_person"
    );

    // Export.
    let csv = c.fetch("/api/passages.csv?lang=en").await;
    assert_eq!(csv.header("content-type"), "text/csv; charset=utf-8");
    let text = String::from_utf8(csv.body).unwrap();
    assert!(text.starts_with("\u{feff}\"No.\",\"Start ("), "{text}");
    assert_eq!(text.lines().count(), 5);
    assert!(
        text.contains("\"'=1+1\"")
            && text.contains("Unregistered #2")
            && text.contains("\"김철수\""),
        "{text}"
    );
    let ja = String::from_utf8(c.fetch("/api/passages.csv?lang=ja").await.body).unwrap();
    assert!(ja.contains("未登録 #2"));

    // Deletion leaves the passages and nothing of the person.
    let image = c.fetch(&format!("/api/passages/{}/face.jpg", a.id)).await;
    assert_eq!(
        (image.status, image.header("content-type")),
        (200, "image/jpeg")
    );
    assert_eq!(c.delete(&format!("/api/people/{stranger}")).await.0, 204);
    let (_, v) = c.get(&format!("/api/passages/{}", a.id)).await;
    assert_eq!((&v["person"], &v["face_url"]), (&Value::Null, &Value::Null));
    assert_eq!(
        c.get(&format!("/api/passages/{}/face.jpg", a.id)).await.0,
        404
    );
    let faces = std::fs::read_dir(r.dir("a").join("snapshots/faces"))
        .unwrap()
        .count();
    assert_eq!(faces, 1, "only the other visitor's sample");
    let (_, log) = c.get("/api/audit").await;
    let log = log.to_string();
    assert!(
        log.contains("person_register")
            && log.contains("passage_export")
            && !log.contains("김철수")
    );
    let names = log.matches("\"username\":\"admin\"").count();
    assert!(names > 5);

    // The other expires after a day.
    r.app
        .store
        .maintain(Utc::now() + Duration::hours(25))
        .await
        .unwrap();
    // So has the session.
    let c = r.sign_in().await;
    assert_eq!(c.get("/api/people").await.1, json!([]));
    assert_eq!(
        c.get(&format!("/api/passages/{}", b.id)).await.1["face_url"],
        Value::Null
    );
}

#[tokio::test]
async fn enrolment_and_search() {
    let (r, c) = rig().await;
    assert_eq!(
        code(
            &c.upload("/api/faces/search", picture(200, 200, RED))
                .await
                .1
        ),
        "vision_unavailable"
    );
    r.film().await;
    r.until("the models are loaded", async || {
        r.app.supervisor.engine().is_some()
    })
    .await;
    let (_, p) = c
        .post(
            "/api/people",
            json!({"name": "A", "note": "", "consent": true}),
        )
        .await;
    let id = p["id"].as_i64().unwrap();
    let path = format!("/api/people/{id}/faces");
    let e = |v: (u16, Value)| code(&v.1).to_owned();
    assert_eq!(e(c.upload(&path, picture(40, 40, RED)).await), "no_face");
    assert_eq!(
        e(c.upload(&path, picture(400, 100, RED)).await),
        "multiple_faces"
    );
    assert_eq!(
        e(c.upload(&path, picture(200, 200, [5, 5, 5])).await),
        "low_quality"
    );
    assert_eq!(
        e(c.upload(&path, b"not a picture".to_vec()).await),
        "invalid_image"
    );
    let (s, v) = c.upload(&path, vec![0; 21 << 20]).await;
    assert_eq!((s, code(&v)), (413, "too_large"));
    let (s, f) = c.upload(&path, picture(200, 200, RED)).await;
    assert_eq!(s, 200, "{f}");
    let image = c.fetch(f["url"].as_str().unwrap()).await;
    assert_eq!(image.status, 200);
    let (_, found) = c.upload("/api/faces/search", picture(200, 200, RED)).await;
    assert_eq!(
        (&found[0]["person"]["id"], &found[0]["similarity"]),
        (&json!(id), &json!(1.0))
    );
    assert_eq!(
        c.upload("/api/faces/search", picture(200, 200, [60, 90, 220]))
            .await
            .1,
        json!([])
    );
    assert_eq!(c.delete(&format!("{path}/{}", f["id"])).await.0, 204);
    assert_eq!(c.fetch(f["url"].as_str().unwrap()).await.status, 404);
}

#[tokio::test]
async fn recordings() {
    let (r, c) = rig().await;
    let t = ago(60);
    r.app
        .store
        .index_segment(&footage(&r, t, 60))
        .await
        .unwrap();
    let range = format!("from={}&to={}", time(ago(90)), time(ago(0)));
    let (_, v) = c.get(&format!("/api/recordings?{range}")).await;
    let id = v[0]["id"].as_i64().unwrap();
    let url = format!("/api/recordings/{id}.mp4");
    let get = async |range: &str| {
        c.send(c.request(Method::GET, &url).header("range", range))
            .await
    };
    let a = get("bytes=10-19").await;
    assert_eq!((a.status, a.body), (206, (10..20).collect::<Vec<u8>>()));
    let a = get("bytes=-5").await;
    assert_eq!(
        (a.status, a.header("content-range")),
        (206, "bytes 99995-99999/100000")
    );
    assert_eq!(get("bytes=100000-").await.status, 416);
    let a = c.fetch(&format!("{url}?download=1")).await;
    assert_eq!(
        (a.status, a.body.len(), a.header("content-type")),
        (200, 100_000, "video/mp4")
    );
    assert!(
        a.header("content-disposition")
            .starts_with("attachment; filename=\"cctv-")
    );
    let (_, v) = c
        .get(&format!(
            "/api/recordings/at?t={}",
            time(t + Duration::milliseconds(12_500))
        ))
        .await;
    assert_eq!(v, json!({"id": id, "offset_s": 12.5}));
    assert_eq!(
        c.get(&format!("/api/recordings/at?t={}", time(ago(5))))
            .await
            .0,
        404
    );
    for p in [
        "..%2f..%2fface.key",
        "%2e%2e%2fface.key.mp4",
        "1%00.mp4",
        "0.mp4",
        "-1.mp4",
        "x.mp4",
    ] {
        assert_eq!(
            c.fetch(&format!("/api/recordings/{p}")).await.status,
            404,
            "{p}"
        );
    }
    let long = format!("from={}&to={}", time(ago(60 * 48)), time(ago(0)));
    assert_eq!(
        code(&c.get(&format!("/api/recordings?{long}")).await.1),
        "invalid_range"
    );
    let (_, log) = c.get("/api/audit").await;
    assert!(log.to_string().contains("recording_export"));
}

#[tokio::test]
async fn digests_and_timestamps() {
    use std::sync::atomic::Ordering::Relaxed;
    let (r, c) = rig().await;
    let service = |id: &str, kind: &str| json!({"id": id, "name": id, "kind": kind, "url": "https://tsa.example/", "enabled": true});
    let (_, v) = c
        .post("/api/settings/timestamp-test", service("a", "rfc3161"))
        .await;
    assert_eq!(
        (&v["ok"], v["time"].is_string(), &v["error"]),
        (&json!(true), true, &Value::Null)
    );
    let (_, v) = c
        .post(
            "/api/settings/timestamp-test",
            json!({"id": "a", "name": "a", "kind": "rfc3161", "url": "x", "enabled": true}),
        )
        .await;
    assert_eq!(
        (&v["ok"], &v["error"]["code"]),
        (&json!(false), &json!("invalid_url"))
    );
    assert!(
        !c.get("/api/settings/timestamp-presets")
            .await
            .1
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Before it is on, recordings are hashed only.
    let index = async |at: DateTime<Utc>| {
        let s = footage(&r, at, 60);
        r.app.store.index_segment(&s).await.unwrap();
        r.app.hash.notify_one();
        let (id, _) = r
            .app
            .store
            .recording_at(at + Duration::seconds(30))
            .await
            .unwrap();
        (id, s.path)
    };
    let get = async |c: &Client, id: i64| c.get(&format!("/api/recordings/{id}")).await.1;
    let (old, _) = index(ago(60)).await;
    r.until("it is hashed", async || {
        get(&c, old).await["sha256"].is_string()
    })
    .await;
    assert_eq!(get(&c, old).await["timestamps"], json!([]));
    assert_eq!(
        code(
            &c.post(&format!("/api/recordings/{old}/timestamp"), json!({}))
                .await
                .1
        ),
        "timestamping_off"
    );
    let (s, v) = c
        .configure("", |s| {
            s["timestamping"] = json!({"enabled": true, "services": [service("tsa", "rfc3161"), service("ots", "opentimestamps")]});
        })
        .await;
    assert_eq!((s, &v["restarted"]), (200, &json!([])), "{v}");

    // The services are away, and the server restarts meanwhile.
    r.attest.down.store(true, Relaxed);
    let (id, path) = index(Utc::now()).await;
    r.until("both were asked", async || {
        let t = get(&c, id).await["timestamps"].clone();
        t.as_array().is_some_and(|t| {
            t.len() == 2 && t.iter().all(|s| s["error"]["code"] == "stamp_dns_failed")
        })
    })
    .await;
    assert_eq!(get(&c, id).await["timestamps"][0]["status"], "queued");
    let r = r.restart().await;
    let c = r.sign_in().await;
    // Rather than wait for the next try.
    let mut db = <sqlx::PgConnection as sqlx::Connection>::connect(&r.boot.database.url)
        .await
        .unwrap();
    let hurry = "UPDATE stamps SET next_at = now() WHERE next_at IS NOT NULL";
    sqlx::query(hurry).execute(&mut db).await.unwrap();
    r.app.stamp.notify_one();
    let status = async |id: i64, k: &str| {
        let v = get(&c, id).await;
        v["timestamps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["service_id"] == k)
            .map(|s| s["status"].clone())
            .unwrap_or_default()
    };
    r.until("both have answered", async || {
        status(id, "tsa").await == "confirmed" && status(id, "ots").await == "pending"
    })
    .await;
    let (_, v) = c
        .post(&format!("/api/recordings/{id}/verify"), json!({}))
        .await;
    assert_eq!(v["sha256_ok"], true);
    let of = |k: &str| {
        v["timestamps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["service_id"] == k)
            .unwrap()
            .clone()
    };
    assert_eq!(
        (&of("tsa")["valid"], &of("ots")["reason"]["code"]),
        (&json!(true), &json!("stamp_pending_attestation"))
    );
    sqlx::query(hurry).execute(&mut db).await.unwrap();
    r.app.stamp.notify_one();
    r.until("the block is there", async || {
        status(id, "ots").await == "confirmed"
    })
    .await;
    // The older one only when asked for.
    assert_eq!(
        c.post(&format!("/api/recordings/{old}/timestamp"), json!({}))
            .await
            .0,
        200
    );
    r.until("the old one is stamped", async || {
        status(old, "tsa").await == "confirmed"
    })
    .await;
    let zip = c.fetch(&format!("/api/recordings/{id}/proof.zip")).await;
    assert_eq!(
        (zip.status, &zip.body[..2], zip.header("content-type")),
        (200, &b"PK"[..], "application/zip")
    );

    // Somebody changes the file.
    let sha = get(&c, id).await["sha256"].as_str().unwrap().to_owned();
    std::fs::write(&path, b"other footage").unwrap();
    assert_eq!(c.post("/api/integrity", json!({})).await.1["total"], 2);
    r.until("all are read again", async || {
        c.get("/api/integrity").await.1["running"] == false
    })
    .await;
    assert_eq!(c.get("/api/integrity").await.1["mismatched"], 1);
    let v = get(&c, id).await;
    assert_eq!(
        (&v["sha256_ok"], &v["sha256"]),
        (&json!(false), &json!(sha))
    );
    assert_eq!(
        c.post(&format!("/api/recordings/{id}/verify"), json!({}))
            .await
            .1["sha256_ok"],
        false
    );
    assert!(
        c.get("/api/audit")
            .await
            .1
            .to_string()
            .contains("integrity_failure")
    );

    // After retention the digest still tells whose the exported copy is.
    r.app
        .store
        .maintain(Utc::now() + Duration::days(31))
        .await
        .unwrap();
    let c = r.sign_in().await;
    assert_eq!(c.get(&format!("/api/recordings/{id}")).await.0, 404);
    let (s, v) = c
        .get(&format!("/api/verify?sha256={}", sha.to_uppercase()))
        .await;
    assert_eq!(
        (s, &v["id"], v["timestamps"].as_array().unwrap().len()),
        (200, &Value::Null, 2)
    );
    assert_eq!(
        c.get(&format!("/api/verify?sha256={}", "0".repeat(64)))
            .await
            .0,
        404
    );
    assert_eq!(c.get("/api/verify?sha256=xyz").await.0, 400);
}

#[tokio::test]
async fn timeline() {
    let (r, c) = rig().await;
    let s = &r.app.store;
    let t = ago(600);
    let at = |m: i64| t + Duration::minutes(m);
    for m in [0, 1, 5] {
        s.index_segment(&footage(&r, at(m), 60)).await.unwrap();
    }
    s.put_motion(&MotionSpan {
        started_at: at(1),
        ended_at: at(2),
        peak: 0.25,
        reason: MotionReason::Motion,
    })
    .await
    .unwrap();
    s.put_outage(
        OutageKind::Camera,
        &Span {
            started_at: at(3),
            ended_at: at(4),
        },
    )
    .await
    .unwrap();
    s.put_preview(at(1), b"jpeg".to_vec()).await.unwrap();
    let p = r.pass(at(1), Some(embedding(0))).await;
    r.pass(at(1), Some(embedding(1))).await;
    let range = format!("from={}&to={}", time(t), time(at(10)));
    let (_, v) = c
        .get(&format!(
            "/api/timeline?{range}&person_id={}",
            p.person.unwrap().id
        ))
        .await;
    assert_eq!(v["mode"], "motion");
    assert_eq!(v["recordings"].as_array().unwrap().len(), 3);
    assert_eq!(
        v["offline"],
        json!([{"started_at": time(at(3)), "ended_at": time(at(4))}])
    );
    assert_eq!(v["motion"][0]["peak"], 0.25);
    assert_eq!(v["motion"][0]["reason"], "motion");
    assert_eq!(v["passages"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&v["passages"][0]["name"], &v["passages"][0]["temp_no"]),
        (&Value::Null, &json!(1))
    );
    let thumb = async |m: i64| {
        c.fetch(&format!("/api/timeline/thumb.jpg?t={}", time(at(m))))
            .await
            .status
    };
    assert_eq!((thumb(1).await, thumb(4).await), (200, 404));
    let zipped = c
        .send(
            c.request(Method::GET, &format!("/api/timeline?{range}"))
                .header("accept-encoding", "gzip"),
        )
        .await;
    assert_eq!(zipped.header("content-encoding"), "gzip");
    let long = format!("from={}&to={}", time(ago(60 * 24 * 40)), time(ago(0)));
    assert_eq!(c.get(&format!("/api/timeline?{long}")).await.0, 400);
}

fn boxes(run_at: DateTime<Utc>, track_id: u64, person_id: Option<i64>) -> TrackUpdate {
    let body = Some(NormRect {
        x: 0.1,
        y: 0.2,
        w: 0.3,
        h: 0.4,
    });
    TrackUpdate {
        seq: 1,
        captured_at: run_at,
        tracks: vec![TrackBox {
            track_id,
            body,
            face: None,
            person_id,
            similarity: Some(0.5),
        }],
    }
}

#[tokio::test]
async fn boxes_for_playback_show_who_it_is_now() {
    let (r, c) = rig().await;
    let t = ago(5);
    let get = async || {
        let (_, v) = c
            .get(&format!(
                "/api/tracks?from={}&to={}",
                time(t),
                time(t + Duration::minutes(1))
            ))
            .await;
        v["tracks"].clone()
    };
    let run = next_run();
    let known = r.pass(ago(50), Some(embedding(0))).await.person.unwrap().id;
    // Still in the picture, half of it stored, half not.
    r.app.tracks.add(run, &boxes(t, 1, None));
    r.app.tracks.flush(&r.app.store).await;
    r.app
        .tracks
        .add(run, &boxes(t + Duration::seconds(1), 1, Some(known)));
    let v = get().await;
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(
        v[0]["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["t"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        [0, 1000]
    );
    assert_eq!(
        v[0]["points"][0]["body"],
        json!({"x": 0.1, "y": 0.2, "w": 0.3, "h": 0.4})
    );
    assert_eq!(
        (&v[0]["passage_id"], &v[0]["person"]["temp_no"]),
        (&Value::Null, &json!(1))
    );
    // The passage knows better than the guess: it was somebody else.
    let p = r.pass_track(t, Some(embedding(1)), run, 1).await;
    r.app
        .tracks
        .passage_stored(run, &passage(t, Some(embedding(1)), 1));
    let v = get().await;
    assert_eq!(
        (&v[0]["passage_id"], &v[0]["person"]["temp_no"]),
        (&json!(p.id), &json!(2))
    );
    r.app.tracks.flush(&r.app.store).await;
    assert_eq!(get().await[0]["points"].as_array().unwrap().len(), 2);
    // Corrected, registered, merged, deleted.
    c.patch(
        &format!("/api/passages/{}", p.id),
        json!({"person_id": known}),
    )
    .await;
    assert_eq!(get().await[0]["person"]["id"], known);
    c.post(
        &format!("/api/people/{known}/register"),
        json!({"name": "이영희", "note": "", "consent": true}),
    )
    .await;
    assert_eq!(get().await[0]["person"]["name"], "이영희");
    let (_, other) = c
        .post(
            "/api/people",
            json!({"name": "박민수", "note": "", "consent": true}),
        )
        .await;
    assert_eq!(
        c.post(
            &format!("/api/people/{known}/merge"),
            json!({"into_id": other["id"]})
        )
        .await
        .0,
        200
    );
    assert_eq!(get().await[0]["person"]["name"], "박민수");
    assert_eq!(
        c.delete(&format!("/api/people/{}", other["id"])).await.0,
        204
    );
    let v = get().await;
    assert_eq!(
        (&v[0]["person"], v[0]["points"].as_array().unwrap().len()),
        (&Value::Null, 2)
    );
    assert_eq!(
        c.get(&format!(
            "/api/tracks?from={}&to={}",
            time(ago(30)),
            time(ago(0))
        ))
        .await
        .0,
        400
    );
}

/// Vision takes a name back when later faces disagree.
#[tokio::test]
async fn a_withdrawn_name_is_gone_from_playback() {
    let (r, c) = rig().await;
    let (t, run) = (ago(5), next_run());
    let known = r.pass(ago(50), Some(embedding(0))).await.person.unwrap().id;
    let person = async || {
        let range = format!("from={}&to={}", time(t), time(t + Duration::minutes(1)));
        let (_, v) = c.get(&format!("/api/tracks?{range}")).await;
        v["tracks"][0]["person"].clone()
    };
    r.app.tracks.add(run, &boxes(t, 1, Some(known)));
    assert_eq!(person().await["id"], known);
    let later = t + Duration::seconds(1);
    r.app.tracks.add(run, &boxes(later, 1, None));
    assert_eq!(person().await, Value::Null);
    r.app.tracks.flush(&r.app.store).await;
    assert_eq!(person().await, Value::Null, "nor once the boxes are stored");
}

/// Somebody lost for a moment has two tracks but one passage.
#[tokio::test]
async fn boxes_of_joined_tracks_carry_the_passage_s_name() {
    let (r, c) = rig().await;
    let t = ago(5);
    let run = next_run();
    let known = r.pass(ago(50), Some(embedding(0))).await.person.unwrap().id;
    let get = async || {
        let range = format!("from={}&to={}", time(t), time(t + Duration::minutes(1)));
        let (_, v) = c.get(&format!("/api/tracks?{range}")).await;
        let v = v["tracks"].as_array().unwrap().clone();
        assert_eq!(v.len(), 2);
        v
    };
    // Vision had a wrong guess about the first of them.
    r.app.tracks.add(run, &boxes(t, 1, Some(known)));
    r.app
        .tracks
        .add(run, &boxes(t + Duration::seconds(1), 2, None));
    r.app.tracks.flush(&r.app.store).await;
    let whole = std::sync::Arc::new(Passage {
        joined_track_ids: vec![1],
        ..passage(t, Some(embedding(1)), 2)
    });
    let p = (r.app.store.insert_passage(run, whole.clone()).await).unwrap();
    r.app.tracks.passage_stored(run, &whole);
    let who = p.person.unwrap().id;
    assert_ne!(who, known);
    for x in get().await {
        assert_eq!(
            (&x["passage_id"], &x["person"]["id"]),
            (&json!(p.id), &json!(who))
        );
    }
    // Boxes of it that are not stored yet, too.
    r.app
        .tracks
        .add(run, &boxes(t + Duration::seconds(2), 1, None));
    assert!(get().await.iter().all(|x| x["person"]["id"] == who));

    let (status, _) = c
        .post(
            &format!("/api/people/{known}/register"),
            json!({"name": "이영희", "note": "", "consent": true}),
        )
        .await;
    assert_eq!(status, 200);
    c.patch(
        &format!("/api/passages/{}", p.id),
        json!({"person_id": known}),
    )
    .await;
    assert!(get().await.iter().all(|x| x["person"]["name"] == "이영희"));
}

/// Motion ends, but somebody is still there.
#[tokio::test]
async fn the_timeline_tells_a_person_from_motion() {
    let (r, c) = rig().await;
    let from = ago(1);
    let show = async |active: bool, person: bool| {
        r.app.hub.motion.send_replace(MotionState {
            active,
            person,
            score: if active { 0.2 } else { 0.0 },
            regions: vec![],
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    };
    show(true, true).await;
    show(false, true).await;
    show(true, false).await;
    show(false, false).await;
    let range = format!("from={}&to={}", time(from), time(ago(-1)));
    let spans = async || {
        let (_, v) = c.get(&format!("/api/timeline?{range}")).await;
        v["motion"].as_array().unwrap().clone()
    };
    r.until("three spans are saved", async || spans().await.len() == 3)
        .await;
    let v = spans().await;
    let reasons: Vec<_> = v.iter().map(|m| m["reason"].as_str().unwrap()).collect();
    assert_eq!(reasons, ["motion", "person", "motion"]);
    assert_eq!(v[0]["ended_at"], v[1]["started_at"], "no gap between them");
}

/// Everything at work on the fake camera.
#[tokio::test]
async fn live_and_recorded() {
    let (r, c) = rig().await;
    let mut events = c.socket("/api/events", ORIGIN).await.unwrap();
    r.film().await;
    let filming = Utc::now();
    let mut ws = c.socket("/api/live", ORIGIN).await.unwrap();
    let hello: Value =
        serde_json::from_str(ws.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert!(
        hello["codec"].as_str().unwrap().starts_with("avc1."),
        "{hello}"
    );
    let init = ws.next().await.unwrap().unwrap().into_data();
    assert_eq!(&init[4..8], b"ftyp");
    for _ in 0..20 {
        let m = ws.next().await.unwrap().unwrap();
        if m.is_binary() {
            assert_eq!(&m.into_data()[4..8], b"moof");
        }
    }
    let viewer = tokio::spawn(async move {
        loop {
            match ws.next().await {
                Some(Ok(Message::Close(f))) => return u16::from(f.unwrap().code),
                Some(Ok(_)) => {}
                e => panic!("{e:?}"),
            }
        }
    });
    let a = c.fetch("/api/live/snapshot.jpg").await;
    assert_eq!((a.status, a.header("content-type")), (200, "image/jpeg"));

    // Somebody walks by within twenty seconds.
    let passage = tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let mut kinds = std::collections::HashSet::new();
        // Vision told capture through the hub that somebody is there.
        let mut held = false;
        loop {
            let Some(Ok(m)) = events.next().await else {
                panic!("events ended")
            };
            let Ok(v) = serde_json::from_str::<Value>(m.to_text().unwrap_or("")) else {
                continue;
            };
            kinds.insert(v["type"].as_str().unwrap().to_owned());
            held |= v["type"] == "motion" && v["person"] == true;
            if v["type"] == "tracks" && !v["tracks"][0].is_null() {
                assert!(
                    v["tracks"][0]["body"]["x"].is_number()
                        && v["tracks"][0].get("name").is_some()
                        && v["tracks"][0]["registered"].is_boolean()
                );
            }
            // One that began long enough after the camera did.
            let began = v["passage"]["started_at"]
                .as_str()
                .and_then(|t| t.parse::<DateTime<Utc>>().ok());
            if began.is_some_and(|t| t > filming + Duration::seconds(7)) {
                assert_eq!(kinds.len(), 4, "{kinds:?}");
                assert!(held);
                return v["passage"].clone();
            }
        }
    });
    let passage = passage.await.unwrap();
    let started: DateTime<Utc> = passage["started_at"].as_str().unwrap().parse().unwrap();
    // Changing the video restarts it and tells viewers so.
    let (s, v) = c
        .configure("", |s| s["video"]["bitrate_kbps"] = 2000.into())
        .await;
    assert_eq!((s, &v["restarted"]), (200, &json!(["capture"])), "{v}");
    let closed = viewer.await.unwrap();
    assert_eq!(closed, 1012);
    // That finished the recording, which begins before the motion did.
    let at = format!("/api/recordings/at?t={}", time(started));
    r.until("the recording is indexed", async || {
        c.get(&at).await.0 == 200
    })
    .await;
    let before = format!(
        "/api/recordings/at?t={}",
        time(started - Duration::seconds(3))
    );
    assert_eq!(c.get(&before).await.0, 200, "no pre-roll");
    let preview = format!("/api/timeline/thumb.jpg?t={}", time(started));
    assert_eq!(c.fetch(&preview).await.status, 200);
    let (_, v) = c
        .get(&format!(
            "/api/tracks?from={}&to={}",
            time(started),
            time(started + Duration::seconds(8))
        ))
        .await;
    assert_eq!(v["tracks"][0]["passage_id"], passage["id"]);
    let (_, v) = c.get("/api/status").await;
    assert_eq!(
        (
            &v["missing"],
            &v["vision"]["ok"],
            &v["today"]["unregistered"].is_number()
        ),
        (&json!([]), &json!(true), &true)
    );

    let began = std::time::Instant::now();
    let r = r.restart().await;
    assert!(began.elapsed().as_secs() < 10);
    let leftovers = walk(&r.dir("a"))
        .into_iter()
        .filter(|p| p.to_string_lossy().ends_with(".part"))
        .count();
    assert_eq!(leftovers, 0);
}

fn walk(d: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(d).unwrap().flatten() {
        if e.path().is_dir() {
            out.extend(walk(&e.path()))
        } else {
            out.push(e.path())
        }
    }
    out
}

#[tokio::test]
async fn a_database_outage_stops_the_api_but_not_the_recording() {
    let (tmp, mut boot) = boot().await;
    let (mut proxy, through) = db::Proxy::start(&boot.database.url).await;
    boot.database.url = through;
    let r = Rig::start(tmp, boot).await;
    r.set_up().await;
    let c = r.sign_in().await;
    r.film().await;
    proxy.down().await;
    let (s, v) = c.get("/api/passages").await;
    assert_eq!((s, code(&v)), (503, "database_unavailable"));
    let began = Utc::now();
    r.app
        .passages
        .send((
            next_run(),
            std::sync::Arc::new(passage(began, Some(embedding(9)), 1)),
        ))
        .unwrap();
    let recorded = async || {
        walk(&r.dir("a").join("recordings")).iter().any(|p| {
            p.to_string_lossy().ends_with(".mp4")
                && p.metadata().unwrap().modified().unwrap() > began.into()
        })
    };
    r.until("a recording is finished meanwhile", recorded).await;
    assert!(r.app.hub.stats.borrow().online);
    proxy.up().await;
    let q = format!("/api/passages?from={}", time(began - Duration::seconds(1)));
    r.until("the passage is logged after all", async || {
        let (s, v) = c.get(&q).await;
        s == 200
            && v["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["started_at"] == json!(time(began)))
    })
    .await;
    let q = format!(
        "/api/recordings?from={}&to={}",
        time(began - Duration::minutes(5)),
        time(Utc::now() + Duration::minutes(1))
    );
    r.until("the recording is indexed after all", async || {
        c.get(&q).await.1.as_array().is_some_and(|a| !a.is_empty())
    })
    .await;
}

#[tokio::test]
async fn logins_of_timestamp_services() {
    let (r, c) = rig().await;
    let put = async |s: &Value| {
        let version = c.get("/api/settings").await.1["version"].clone();
        c.put("/api/settings", json!({"version": version, "settings": s}))
            .await
    };
    let mut s = c.get("/api/settings").await.1["settings"].clone();
    s["timestamping"] = json!({"enabled": true, "services": [{
        "id": "kr", "name": "kr", "kind": "rfc3161", "url": "https://tsa.example/", "enabled": true,
        "auth": {"type": "basic", "username": "u", "password": "sesame"},
    }]});
    let (status, v) = put(&s).await;
    assert_eq!(status, 200, "{v}");
    let shown = &v["settings"]["timestamping"]["services"][0]["auth"];
    assert_eq!(
        shown,
        &json!({"type": "basic", "username": "u", "password": null, "has_password": true})
    );
    let stored = async || {
        let s = r.app.store.settings().await.unwrap().0;
        format!("{}", json!(s.timestamping.services[0].auth))
    };
    assert!(stored().await.contains("sesame"));

    // What was read can be sent back, also for a test.
    let mut s = c.get("/api/settings").await.1["settings"].clone();
    assert!(!s.to_string().contains("sesame"));
    assert_eq!(put(&s).await.0, 200);
    assert!(stored().await.contains("sesame"));
    let service = |s: &Value| s["timestamping"]["services"][0].clone();
    let (_, v) = c.post("/api/settings/timestamp-test", service(&s)).await;
    assert_eq!(v["ok"], true, "{v}");

    // But not sent to another server.
    s["timestamping"]["services"][0]["url"] = "https://other.example/".into();
    let (_, v) = c.post("/api/settings/timestamp-test", service(&s)).await;
    assert_eq!(
        (&v["ok"], &v["error"]["code"]),
        (&json!(false), &json!("required"))
    );
    let (status, v) = put(&s).await;
    assert_eq!(status, 422);
    assert_eq!(
        v["error"]["fields"]["timestamping.services.0.auth.password"]["code"],
        "required"
    );
    s["timestamping"]["services"][0]["auth"] = Value::Null;
    assert_eq!(put(&s).await.0, 200);
    assert_eq!(stored().await, "null");
    let (_, log) = c.get("/api/audit").await;
    assert!(log.to_string().contains("tsa.example"));
    assert!(!log.to_string().contains("sesame"));
}

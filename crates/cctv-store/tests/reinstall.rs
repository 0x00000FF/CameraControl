//! Backups, the pause of deletion, and taking over an old installation.
mod common;

use cctv_core::{
    Direction, EMBEDDING_DIM, Embedding, FaceSample, Passage, SegmentClosed,
    config::{BootConfig, Settings},
};
use cctv_store::*;
use chrono::{DateTime, Duration, SubsecRound, Utc};
use sqlx::{AssertSqlSafe, Connection, PgConnection};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};
use tempfile::TempDir;

struct Rig {
    tmp: TempDir,
    cfg: BootConfig,
    store: Store,
}

/// Another machine: own key, own database, disks below its own path.
async fn machine() -> Rig {
    use_client_programs(common::programs().to_owned());
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::config(tmp.path(), &common::database().await);
    let store = Store::open(&cfg).unwrap();
    Rig { tmp, cfg, store }
}

fn audit() -> NewAudit {
    NewAudit {
        username: None,
        action: "t",
        detail: String::new(),
        ip: None,
    }
}

impl Rig {
    fn dir(&self, name: &str) -> PathBuf {
        self.tmp
            .path()
            .canonicalize()
            .unwrap()
            .join("disks")
            .join(name)
    }
    async fn sql<T>(&self, q: &str) -> Vec<T>
    where
        T: Send + Unpin + for<'r> sqlx::Decode<'r, sqlx::Postgres> + sqlx::Type<sqlx::Postgres>,
    {
        let mut c = PgConnection::connect(&self.cfg.database.url).await.unwrap();
        sqlx::query_scalar(AssertSqlSafe(q.to_owned()))
            .fetch_all(&mut c)
            .await
            .unwrap()
    }
    async fn exec(&self, q: &str) {
        let mut c = PgConnection::connect(&self.cfg.database.url).await.unwrap();
        sqlx::raw_sql(AssertSqlSafe(q.to_owned()))
            .execute(&mut c)
            .await
            .unwrap();
    }
    /// Every row of the tables whose content must survive.
    async fn content(&self) -> BTreeMap<&'static str, Vec<String>> {
        let mut out = BTreeMap::new();
        for t in [
            "people",
            "labels",
            "person_labels",
            "person_alias",
            "passages",
            "passage_tracks",
            "faces",
            "recordings",
            "track_chunks",
            "motion",
            "outages",
            "users",
            "totp",
            "recovery_codes",
            "passkeys",
            "stamps",
        ] {
            out.insert(
                t,
                self.sql(&format!(
                    "SELECT row_to_json(x)::text FROM {t} x ORDER BY 1"
                ))
                .await,
            );
        }
        out.insert(
            "evidence",
            self.sql("SELECT encode(sha256, 'hex') || path FROM evidence ORDER BY 1")
                .await,
        );
        out
    }
    fn files(&self, dir: &str) -> usize {
        fn count(d: &Path) -> usize {
            let Ok(all) = fs::read_dir(d) else { return 0 };
            all.flatten()
                .map(|e| {
                    if e.path().is_dir() {
                        count(&e.path())
                    } else {
                        1
                    }
                })
                .sum()
        }
        count(&self.dir(dir))
    }
    async fn film(&self, dir: &str, at: DateTime<Utc>) -> PathBuf {
        let day = self
            .dir(dir)
            .join(at.format("recordings/%Y/%m/%d").to_string());
        fs::create_dir_all(&day).unwrap();
        let path = day.join(at.format("%Y-%m-%dT%H-%M-%S%.3f+0000.mp4").to_string());
        fs::write(&path, format!("footage {at}")).unwrap();
        let bytes = fs::metadata(&path).unwrap().len();
        let s = SegmentClosed {
            path: path.clone(),
            started_at: at,
            ended_at: at + Duration::seconds(60),
            bytes,
            had_motion: false,
        };
        self.store.index_segment(&s).await.unwrap();
        path
    }
    fn adoption<'a>(
        &self,
        dir: &'a Path,
        s: &'a Settings,
        v: i64,
        key: Option<&'a RecoveryKey>,
    ) -> Adoption<'a> {
        Adoption {
            data_dir: dir,
            settings: s,
            version: v,
            key,
            drop_encrypted: false,
        }
    }
}

fn face(who: usize) -> Embedding {
    let mut e = [0.0; EMBEDDING_DIM];
    e[who] = 1.0;
    e
}

fn passage(at: DateTime<Utc>, who: usize) -> Arc<Passage> {
    Arc::new(Passage {
        track_id: who as u64,
        joined_track_ids: vec![who as u64 + 100],
        started_at: at,
        ended_at: at + Duration::seconds(3),
        direction: Direction::In,
        person_id: None,
        similarity: None,
        face: Some(FaceSample {
            embedding: face(who),
            quality: 0.9,
            crop_jpeg: b"face".to_vec(),
        }),
        snapshot_jpeg: b"snapshot".to_vec(),
    })
}

/// A year or three of life: footage, people, accounts, a backup.
async fn lived_in() -> Rig {
    let r = machine().await;
    r.store.init().await.unwrap();
    fs::create_dir(r.dir("old")).unwrap();
    r.store.use_directory(&r.dir("old")).await.unwrap();
    let mut s = Settings::default();
    s.storage.data_dir = Some(r.dir("old"));
    s.storage.min_free_gb = 0;
    r.store.save_settings(0, &s, audit()).await.unwrap();
    r.store.configure(&s);

    let now = Utc::now().trunc_subsecs(3);
    for days in [1100, 800, 400, 2] {
        r.film("old", now - Duration::days(days)).await;
    }
    for t in r.store.to_hash(&[], 10).await.unwrap() {
        let sha: Sha256 = std::array::from_fn(|i| t.recording_id as u8 + i as u8);
        r.store.put_digest(t.recording_id, &sha).await.unwrap();
    }
    let p = r
        .store
        .insert_passage(1, passage(now - Duration::days(1100), 1))
        .await
        .unwrap();
    r.store
        .register_person(p.person.unwrap().id, "김하나", "")
        .await
        .unwrap();
    r.store
        .insert_passage(2, passage(now - Duration::days(400), 2))
        .await
        .unwrap();
    r.store
        .put_preview(now - Duration::days(400), b"preview".to_vec())
        .await
        .unwrap();
    r.store
        .put_motion(&MotionSpan {
            started_at: now - Duration::days(400),
            ended_at: now,
            peak: 0.5,
            reason: MotionReason::Person,
        })
        .await
        .unwrap();
    let user = r.store.create_first_user("Admin", "hash").await.unwrap();
    r.store
        .enable_totp(user, b"secret", 1, &[[7; 32]], [0; 32])
        .await
        .unwrap();
    r.store
        .add_passkey(user, "phone", b"id", "{}", [0; 32])
        .await
        .unwrap();
    r.store
        .create_session([9; 32], user, now + Duration::hours(1))
        .await
        .unwrap();
    r.store.heartbeat(now - Duration::days(3)).await.unwrap();
    // Listed for deletion, but still there when the backup is made.
    for f in ["snapshots/faces/old.jpg", "snapshots/passages/old.jpg"] {
        fs::write(r.dir("old").join(f), "old").unwrap();
        r.exec(&format!("INSERT INTO trash(location_id, path, not_before) SELECT id, '{f}', now() FROM locations")).await;
    }
    r
}

fn copy(from: &Path, to: &Path) {
    assert!(
        Command::new("cp")
            .args(["-r"])
            .arg(from)
            .arg(to)
            .status()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn moving_house_keeps_everything() {
    let old = lived_in().await;
    let b = old.store.backup().await.unwrap();
    let m = b.manifest.clone().unwrap();
    assert!(b.ok && b.path.starts_with(old.dir("old/backup")));
    assert_eq!(
        (
            m.summary.recordings,
            m.summary.passages,
            m.summary.registered,
            m.summary.unregistered
        ),
        (4, 2, 1, 1)
    );
    assert_eq!(
        (m.summary.administrators.as_slice(), m.summary.encrypted),
        (&["Admin".to_owned()][..], 5)
    );
    for f in [
        b.path.clone(),
        PathBuf::from(format!("{}.json", b.path.display())),
    ] {
        assert_eq!(
            fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!String::from_utf8_lossy(&fs::read(&f).unwrap()).contains("postgres:test"));
    }
    assert!(
        !fs::read_to_string(format!("{}.json", b.path.display()))
            .unwrap()
            .contains("김하나")
    );
    let key = old.store.recovery_key().await.unwrap();
    assert!(m.summary.fits(&key));
    let before = old.content().await;

    let new = machine().await;
    copy(&old.dir("old"), &new.dir("elsewhere"));
    // Something of the old machine's own that must not come back to life.
    let dir = new.dir("elsewhere");
    let (marker, footage) = inspect_directory(&dir).unwrap();
    assert!(marker.is_some_and(|x| m.summary.markers == [x]));
    assert_eq!(footage.count, 4);
    let copied = list_backups(&dir).unwrap().remove(0);
    assert!(copied.ok);

    // A damaged one is refused and leaves nothing.
    let bad = new.dir("bad.dump");
    let mut bytes = fs::read(&copied.path).unwrap();
    let n = bytes.len();
    bytes[n / 2] ^= 1;
    fs::write(&bad, bytes).unwrap();
    fs::copy(
        format!("{}.json", copied.path.display()),
        new.dir("bad.dump.json"),
    )
    .unwrap();
    assert!(matches!(
        new.store.restore(&bad).await,
        Err(Error::Conflict("backup_damaged"))
    ));
    assert!(new.store.look().await.unwrap().empty);
    // Nor does one that breaks off half way, described as if it were whole.
    fs::write(&bad, &fs::read(&copied.path).unwrap()[..n * 2 / 3]).unwrap();
    let mut said: serde_json::Value =
        serde_json::from_slice(&fs::read(new.dir("bad.dump.json")).unwrap()).unwrap();
    said["bytes"] = (n * 2 / 3).into();
    let sum = Command::new("sha256sum").arg(&bad).output().unwrap().stdout;
    said["sha256"] = String::from_utf8(sum)
        .unwrap()
        .split(' ')
        .next()
        .unwrap()
        .into();
    fs::write(new.dir("bad.dump.json"), said.to_string()).unwrap();
    assert!(new.store.restore(&bad).await.is_err());
    assert!(new.store.look().await.unwrap().empty);

    assert!(new.store.restore(&copied.path).await.unwrap());
    assert!(
        !new.store.restore(&copied.path).await.unwrap(),
        "repeating is harmless"
    );
    // The pause came with the data: a server started now deletes nothing.
    let early = Store::open(&new.cfg);
    drop(early);
    let held: Vec<String> = new
        .sql("SELECT convert_from(value, 'UTF8') FROM meta WHERE key = 'retention_hold'")
        .await;
    assert!(held[0].contains("reinstalled"));

    let found = new.store.look().await.unwrap();
    let mut s = found.settings.clone();
    s.storage.data_dir = Some(dir.clone());
    let none = new
        .store
        .adopt(new.adoption(&dir, &s, found.version, None))
        .await;
    assert!(matches!(
        none,
        Err(Error::Conflict("recovery_key_required"))
    ));
    let stranger = machine().await;
    stranger.store.init().await.unwrap();
    let wrong = stranger.store.recovery_key().await.unwrap();
    let r = new
        .store
        .adopt(new.adoption(&dir, &s, found.version, Some(&wrong)))
        .await;
    assert!(matches!(r, Err(Error::Conflict("recovery_key_wrong"))));
    let r = new
        .store
        .adopt(new.adoption(&new.tmp.path().join("disks"), &s, found.version, Some(&key)))
        .await;
    assert!(matches!(r, Err(Error::Conflict("storage_mismatch"))));
    assert!(!new.cfg.key_file.exists(), "nothing has changed yet");

    let a = new
        .store
        .adopt(new.adoption(&dir, &s, found.version, Some(&key)))
        .await
        .unwrap();
    assert_eq!((a.encrypted, a.damaged), (Encrypted::Kept, 0));
    assert_eq!(new.content().await, before);
    assert_eq!(new.store.gallery().load().len(), 2);
    let files = new.files("elsewhere");
    for days in [0, 1, 5000] {
        new.store.reconcile_recordings().await.unwrap();
        new.store
            .maintain_with_free(Utc::now() + Duration::days(days), Some(0))
            .await
            .unwrap();
    }
    // Only the face of the visitor nobody registered is gone: the sample, its
    // picture and that of the passage, and one the old system was erasing.
    let (mut now, mut then) = (new.content().await, before.clone());
    for t in ["people", "passages", "faces"] {
        let (now, then) = (now.remove(t).unwrap(), then.remove(t).unwrap());
        let changed: Vec<_> = then.iter().filter(|r| !now.contains(r)).collect();
        assert_eq!(changed.len(), 1, "{t}");
        assert_eq!(now.len(), then.len() - usize::from(t == "faces"));
    }
    assert_eq!(now, then);
    assert_eq!(
        new.sql::<i64>(
            "SELECT count(*) FROM people WHERE erased_at IS NOT NULL AND NOT registered"
        )
        .await,
        [1]
    );
    assert_eq!(
        new.sql::<i64>("SELECT count(*) FROM passages WHERE snapshot_path IS NOT NULL")
            .await,
        [2]
    );
    assert_eq!(
        new.sql::<i64>("SELECT count(*) FROM passages WHERE face_path IS NOT NULL")
            .await,
        [1]
    );
    assert_eq!(new.files("elsewhere"), files - 3);
    assert!(!new.dir("elsewhere/snapshots/faces/old.jpg").exists());
    assert!(new.dir("elsewhere/snapshots/passages/old.jpg").exists());
    assert_eq!(new.store.gallery().load().len(), 1);
    assert!(new.store.session([9; 32]).await.unwrap().is_none());
    assert_eq!(
        new.store
            .face_jpeg(new.sql::<i64>("SELECT min(id) FROM faces").await[0])
            .await
            .unwrap(),
        b"face"
    );
    // All to be compared with their digests again.
    assert_eq!(new.store.integrity_check().await.unwrap().unchecked, 4);
    let beat: Vec<bool> = new
        .sql("SELECT at > now() - interval '2 days 1 minute' FROM heartbeat")
        .await;
    assert!(
        beat[0],
        "the gap begins with the last footage, not with the backup"
    );

    let w = new.store.would_delete(Utc::now()).await.unwrap();
    assert_eq!((w.recordings, w.passages), (3, 2));
    assert_eq!(
        w.oldest_at,
        new.sql::<Option<DateTime<Utc>>>("SELECT min(started_at) FROM recordings")
            .await[0]
    );

    // Once more, as an interrupted wizard would.
    let found = new.store.look().await.unwrap();
    new.store
        .adopt(new.adoption(&dir, &s, found.version, Some(&key)))
        .await
        .unwrap();
    assert_eq!(
        new.store.hold().await.unwrap().unwrap().reason,
        HoldReason::Reinstalled
    );
    new.store.pause_retention().await.unwrap();
    assert_eq!(
        new.store.hold().await.unwrap().unwrap().reason,
        HoldReason::Reinstalled
    );

    new.store.resume_retention().await.unwrap();
    new.store.maintain(Utc::now()).await.unwrap();
    assert_eq!(
        new.sql::<i64>("SELECT count(*) FROM recordings").await[0],
        1
    );
    let w = new.store.would_delete(Utc::now()).await.unwrap();
    assert_eq!((w.recordings, w.passages), (0, 0));
    // The old system never noticed.
    assert_eq!(old.content().await, before);
}

#[tokio::test]
async fn without_the_key_only_what_it_protects_is_lost() {
    let old = lived_in().await;
    let b = old.store.backup().await.unwrap();
    let new = machine().await;
    copy(&old.dir("old"), &new.dir("a"));
    new.store.restore(&b.path).await.unwrap();
    let mut before = new.content().await;
    let found = new.store.look().await.unwrap();
    let dir = new.dir("a");
    let mut s = found.settings.clone();
    s.storage.data_dir = Some(dir.clone());
    let mut a = new.adoption(&dir, &s, found.version, None);
    a.drop_encrypted = true;
    let a = new.store.adopt(a).await.unwrap();
    assert_eq!((a.encrypted, a.new_key), (Encrypted::Erased, true));
    let mut after = new.content().await;
    for t in ["faces", "totp"] {
        assert!(after.remove(t).unwrap().is_empty());
        assert!(!before.remove(t).unwrap().is_empty());
    }
    let strip = |v: Vec<String>| -> Vec<String> {
        v.iter()
            .map(|r| {
                let mut r: serde_json::Value = serde_json::from_str(r).unwrap();
                for k in ["face_nonce", "face_embedding", "face_model"] {
                    r[k] = serde_json::Value::Null;
                }
                r.to_string()
            })
            .collect()
    };
    let (x, y) = (
        strip(before.remove("passages").unwrap()),
        after.remove("passages").unwrap(),
    );
    assert_eq!(x, strip(y.clone()));
    assert!(y.iter().all(|r| r.contains("\"face_embedding\":null")));
    assert_eq!(before, after);
    // Of the pictures, only the unregistered visitor's goes before the pause ends.
    let files = new.files("a");
    new.store
        .maintain(Utc::now() - Duration::days(5000))
        .await
        .unwrap();
    assert_eq!(new.files("a"), files - 2);
    // Enrolling works with the new key.
    new.store
        .insert_passage(9, passage(Utc::now(), 5))
        .await
        .unwrap();
    assert_eq!(new.store.gallery().load().len(), 1);
    // Repeated, it erases nothing more: the key at hand fits.
    let found = new.store.look().await.unwrap();
    let mut a = new.adoption(&dir, &s, found.version, None);
    a.drop_encrypted = true;
    assert_eq!(new.store.adopt(a).await.unwrap().encrypted, Encrypted::Kept);
    assert_eq!(new.store.gallery().load().len(), 1);
}

#[tokio::test]
async fn footage_alone_is_indexed_and_spared() {
    let old = lived_in().await;
    let new = machine().await;
    copy(&old.dir("old"), &new.dir("a"));
    // A name that lies; this file has no header to tell better.
    new.store.init().await.unwrap();
    new.store.use_directory(&new.dir("a")).await.unwrap();
    assert_eq!(
        new.store.hold().await.unwrap().unwrap().reason,
        HoldReason::Reinstalled
    );
    let files = new.files("a");
    new.store.maintain(Utc::now()).await.unwrap();
    new.store.reconcile_recordings().await.unwrap();
    new.store.maintain(Utc::now()).await.unwrap();
    assert_eq!(new.files("a"), files);
    let starts = "SELECT started_at FROM recordings ORDER BY 1";
    assert_eq!(
        new.sql::<DateTime<Utc>>(starts).await,
        old.sql::<DateTime<Utc>>(starts).await
    );
    // An empty directory needs no pause.
    let fresh = machine().await;
    fresh.store.init().await.unwrap();
    fs::create_dir(fresh.dir("b")).unwrap();
    fresh.store.use_directory(&fresh.dir("b")).await.unwrap();
    assert!(fresh.store.hold().await.unwrap().is_none());
}

#[tokio::test]
async fn an_older_database_is_backed_up_first_and_a_newer_one_refused() {
    let r = machine().await;
    let first = include_str!("../migrations/0001_init.sql");
    let dir = r.tmp.path().join("migrations");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("0001_init.sql"), first).unwrap();
    let mut c = PgConnection::connect(&r.cfg.database.url).await.unwrap();
    sqlx::migrate::Migrator::new(dir)
        .await
        .unwrap()
        .run(&mut c)
        .await
        .unwrap();
    let data = r.dir("a");
    fs::create_dir(&data).unwrap();
    fs::write(data.join(".cctv-store"), "marker").unwrap();
    let mut s = Settings::default();
    s.storage.data_dir = Some(data.clone());
    let value = serde_json::to_string(&s).unwrap();
    r.exec(&format!(
        "INSERT INTO locations(path, marker, created_at) VALUES ('{}', 'marker', now());
         INSERT INTO settings(version, value) VALUES (1, '{value}');
         INSERT INTO people(name, registered, consent_at, created_at) VALUES ('a', true, now(), now());",
        data.display()
    ))
    .await;
    r.store.init().await.unwrap();
    let b = list_backups(&data).unwrap();
    assert_eq!(
        (
            b.len(),
            b[0].ok,
            b[0].manifest.as_ref().unwrap().summary.schema
        ),
        (1, true, 1)
    );
    assert_eq!(
        r.sql::<i64>("SELECT max(version) FROM _sqlx_migrations")
            .await[0],
        supported_schema()
    );

    r.exec("INSERT INTO _sqlx_migrations(version, description, success, checksum, execution_time) VALUES (9999, 'x', true, '', 0)").await;
    let again = Store::open(&r.cfg).unwrap();
    assert!(matches!(
        again.init().await,
        Err(Error::Conflict("database_newer"))
    ));
    assert!(matches!(
        again.look().await,
        Err(Error::Conflict("database_newer"))
    ));
    assert!(
        inspect_database(&r.cfg.database.url)
            .await
            .unwrap()
            .unwrap()
            .is_newer()
    );
    let other = machine().await;
    other.exec("CREATE TABLE x (y int)").await;
    assert!(matches!(
        other.store.init().await,
        Err(Error::Conflict("database_foreign"))
    ));
}

#[tokio::test]
async fn seven_backups_are_kept() {
    let r = lived_in().await;
    let first = r.store.backup().await.unwrap();
    // Older ones, as time would have made them.
    for d in 1..10 {
        let at = first.at - Duration::days(d);
        let mut m = first.manifest.clone().unwrap();
        m.at = at;
        let p = r
            .dir("old/backup")
            .join(at.format("cctv-%Y%m%dT%H%M%S%3fZ.dump").to_string());
        fs::copy(&first.path, &p).unwrap();
        fs::write(
            format!("{}.json", p.display()),
            serde_json::to_vec(&m).unwrap(),
        )
        .unwrap();
    }
    r.store.pause_retention().await.unwrap();
    r.store.backup().await.unwrap();
    assert_eq!(
        r.store.backups().await.unwrap().len(),
        11,
        "those from before a pause stay"
    );
    r.store.resume_retention().await.unwrap();
    let newest = r.store.backup().await.unwrap();
    let left = r.store.backups().await.unwrap();
    assert_eq!(
        (left.len(), &left[0].name, left.iter().all(|b| b.ok)),
        (7, &newest.name, true)
    );
    assert_eq!(r.files("old/backup"), 14);
}

#[tokio::test]
async fn embeddings_of_another_model_are_never_compared() {
    let r = lived_in().await;
    assert_eq!(r.store.gallery().load().len(), 2);
    let next = Store::open_with_model(&r.cfg, "next").unwrap();
    next.init().await.unwrap();
    next.use_directory(&r.dir("old")).await.unwrap();
    assert!(next.gallery().load().is_empty());
    let p = next
        .insert_passage(5, passage(Utc::now(), 1))
        .await
        .unwrap()
        .person
        .unwrap();
    assert!(!p.registered, "looks the same only in numbers");
    assert_eq!(next.gallery().load().len(), 1);
    let first = r
        .sql::<i64>("SELECT id FROM passages ORDER BY id LIMIT 1")
        .await[0];
    let patch = PassagePatch {
        learn: true,
        ..Default::default()
    };
    assert!(matches!(
        next.update_passage(first, patch).await,
        Err(Error::Conflict("old_face_model"))
    ));
}

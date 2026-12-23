mod common;

use cctv_core::{
    Direction, EMBEDDING_DIM, Embedding, FaceSample, Passage, SegmentClosed,
    config::{BootConfig, Settings},
};
use cctv_store::*;
use chrono::{DateTime, Duration, Utc};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use tempfile::TempDir;

struct Rig {
    tmp: TempDir,
    cfg: BootConfig,
    store: Store,
}

async fn rig() -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::config(tmp.path(), &common::database().await);
    let store = Store::open(&cfg).unwrap();
    store.init().await.unwrap();
    let r = Rig { tmp, cfg, store };
    fs::create_dir(r.data()).unwrap();
    r.store.use_directory(&r.data()).await.unwrap();
    r
}

fn settings(f: impl FnOnce(&mut Settings)) -> Settings {
    let mut s = Settings::default();
    s.storage.min_free_gb = 0;
    f(&mut s);
    s
}

impl Rig {
    fn data(&self) -> PathBuf {
        self.tmp.path().canonicalize().unwrap().join("disks/a")
    }
    fn images(&self) -> Vec<PathBuf> {
        files(&self.data().join("snapshots"))
    }
    async fn pass(
        &self,
        at: DateTime<Utc>,
        person: Option<(i64, f32)>,
        face: Option<Embedding>,
    ) -> PassageRow {
        self.store
            .insert_passage(key(), Arc::new(passage(at, person, face)))
            .await
            .unwrap()
    }
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in fs::read_dir(dir).unwrap().flatten() {
        if e.file_type().unwrap().is_dir() {
            out.extend(files(&e.path()))
        } else {
            out.push(e.path())
        }
    }
    out
}

/// A new run for each passage, since all have track id 1.
fn key() -> i64 {
    static N: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Unit vector mostly along axis `who`, turned towards axis 100+`view`.
fn face(who: usize, view: usize, turn: f32) -> Embedding {
    let mut e = [0.0; EMBEDDING_DIM];
    e[who] = (1.0 - turn * turn).sqrt();
    e[100 + view] = turn;
    e
}

fn sample(e: Embedding, quality: f32) -> FaceSample {
    FaceSample {
        embedding: e,
        quality,
        crop_jpeg: b"face".to_vec(),
    }
}

fn passage(at: DateTime<Utc>, person: Option<(i64, f32)>, face: Option<Embedding>) -> Passage {
    Passage {
        track_id: 1,
        joined_track_ids: vec![],
        started_at: at,
        ended_at: at + Duration::seconds(3),
        direction: Direction::In,
        person_id: person.map(|p| p.0),
        similarity: person.map(|p| p.1),
        face: face.map(|e| sample(e, 0.9)),
        snapshot_jpeg: b"snapshot".to_vec(),
    }
}

#[tokio::test]
async fn a_returning_stranger_is_the_same_person() {
    let r = rig().await;
    let now = Utc::now();
    let a = r
        .pass(now, None, Some(face(1, 0, 0.0)))
        .await
        .person
        .unwrap();
    assert!(a.name.is_none() && a.temp_no == Some(1) && !a.registered);
    assert_eq!(
        r.store.gallery().load().len(),
        1,
        "strangers enter the gallery"
    );
    for q in ["1", "#1", "미등록 #1", "Unregistered #1"] {
        let f = PeopleFilter {
            q: Some(q.into()),
            ..Default::default()
        };
        assert_eq!(r.store.people(f).await.unwrap().len(), 1);
        let f = PassageFilter {
            q: Some(q.into()),
            ..Default::default()
        };
        assert_eq!(r.store.passages(&f, 9).await.unwrap().len(), 1);
    }
    assert!(matches!(
        r.store.update_person(a.id, Some("x"), None).await,
        Err(Error::Conflict("not_registered"))
    ));
    let b = r.pass(now, None, Some(face(1, 1, 0.5))).await;
    assert_eq!(b.person.as_ref().unwrap().id, a.id);
    assert!((b.similarity.unwrap() - 0.866).abs() < 0.01);
    let c = r
        .pass(now, None, Some(face(2, 0, 0.0)))
        .await
        .person
        .unwrap();
    assert_ne!(c.id, a.id);
    let n = r.pass(now, None, None).await;
    assert!(n.person.is_none() && !n.has_face);
    assert_eq!(r.store.person(a.id).await.unwrap().passage_count, 2);
}

#[tokio::test]
async fn a_poor_face_joins_a_visitor_but_makes_none() {
    let r = rig().await;
    let get = async |e, quality| {
        let mut p = passage(Utc::now(), None, None);
        p.face = Some(sample(e, quality));
        (r.store.insert_passage(key(), Arc::new(p)).await).unwrap()
    };
    let first = get(face(1, 0, 0.0), 0.75).await;
    assert!(first.person.is_none() && first.has_face, "kept, but nobody");
    let visitor = get(face(1, 0, 0.0), 0.85).await.person.unwrap();
    let again = get(face(1, 1, 0.3), 0.75).await.person.unwrap();
    assert_eq!(again.id, visitor.id);
}

#[tokio::test]
async fn retrying_a_passage_logs_it_once() {
    let r = rig().await;
    let (k, p) = (
        key(),
        Arc::new(passage(Utc::now(), None, Some(face(1, 0, 0.0)))),
    );
    let a = r.store.insert_passage(k, p.clone()).await.unwrap();
    let b = r.store.insert_passage(k, p).await.unwrap();
    assert_eq!(a.id, b.id);
    assert_eq!(
        r.images().len(),
        3,
        "snapshot, face and sample; none left over from the retry"
    );
}

#[tokio::test]
async fn expiry_erases_the_face_and_keeps_the_passage() {
    let r = rig().await;
    let now = Utc::now();
    let p = r.pass(now, None, Some(face(1, 0, 0.0))).await;
    let id = p.person.unwrap().id;
    r.store.maintain(now + Duration::hours(23)).await.unwrap();
    assert_eq!(r.store.gallery().load().len(), 1);
    r.store.maintain(now + Duration::hours(25)).await.unwrap();
    assert!(r.store.gallery().load().is_empty());
    let p = r.store.passage(p.id).await.unwrap();
    assert!(!p.has_face);
    assert_eq!(p.person.unwrap().id, id);
    assert_eq!(r.images().len(), 1, "only the snapshot stays");
    assert!(matches!(
        r.store.register_person(id, "a", "").await,
        Err(Error::Conflict("expired"))
    ));
    assert!(
        r.store
            .people(PeopleFilter::default())
            .await
            .unwrap()
            .is_empty()
    );
    let again = r
        .pass(now, None, Some(face(1, 0, 0.0)))
        .await
        .person
        .unwrap();
    assert_ne!(again.id, id);
}

#[tokio::test]
async fn registered_people_do_not_expire_and_deletion_erases_them() {
    let r = rig().await;
    let now = Utc::now();
    let p = r.pass(now, None, Some(face(1, 0, 0.0))).await;
    let id = p.person.unwrap().id;
    let (reg, _) = r.store.register_person(id, "김철수", "메모").await.unwrap();
    assert!(reg.registered && reg.consent_at.is_some() && reg.expires_at.is_none());
    r.store.maintain(now + Duration::hours(100)).await.unwrap();
    assert_eq!(r.store.gallery().load().len(), 1);
    r.store.delete_person(id).await.unwrap();
    assert!(r.store.gallery().load().is_empty());
    let p = r.store.passage(p.id).await.unwrap();
    assert!(
        p.person.is_none() && p.similarity.is_none() && p.face_quality.is_none() && !p.has_face
    );
    assert_eq!(
        r.images().len(),
        1,
        "face crops are gone, also the passage's"
    );
    // Vision may still report the deleted id.
    let next = r
        .pass(now, Some((id, 0.9)), Some(face(1, 0, 0.0)))
        .await
        .person
        .unwrap();
    assert!(next.id != id && !next.registered);
}

#[tokio::test]
async fn registered_people_learn_only_from_clear_matches() {
    let r = rig().await;
    let now = Utc::now();
    let a = r.store.create_person("a", "").await.unwrap();
    r.store
        .add_face(a.id, sample(face(1, 0, 0.0), 0.9))
        .await
        .unwrap();
    // 0.44 to the enrolled face: matched, but not learned.
    r.pass(now, Some((a.id, 0.44)), Some(face(1, 1, 0.9))).await;
    assert_eq!(r.store.faces(a.id).await.unwrap().len(), 1);
    r.pass(now, Some((a.id, 0.8)), Some(face(1, 2, 0.6))).await;
    assert_eq!(r.store.faces(a.id).await.unwrap().len(), 2);
    // Close to the learned face, but not to a confirmed one: no drift.
    let mut e = face(1, 2, 0.6);
    e[1] = 0.4;
    e[102] = 0.6;
    e[120] = (1.0f32 - 0.16 - 0.36).sqrt();
    r.pass(now, Some((a.id, 0.7)), Some(e)).await;
    assert_eq!(r.store.faces(a.id).await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_visitor_who_is_a_registered_person_joins_them() {
    let r = rig().await;
    let now = Utc::now();
    // Two groups of one person, seen from sides too different to match.
    let a = r
        .pass(now, None, Some(face(1, 0, 0.78)))
        .await
        .person
        .unwrap();
    let b = r
        .pass(now, None, Some(face(1, 1, 0.78)))
        .await
        .person
        .unwrap();
    let other = r
        .pass(now, None, Some(face(2, 0, 0.0)))
        .await
        .person
        .unwrap();
    assert_ne!(a.id, b.id);
    let p = r.store.create_person("김철수", "").await.unwrap();
    let (_, absorbed) = r
        .store
        .add_face(p.id, sample(face(1, 2, 0.0), 0.9))
        .await
        .unwrap();
    assert_eq!(absorbed, [a.id, b.id]);
    let p = r.store.person(p.id).await.unwrap();
    assert_eq!((p.passage_count, p.face_count), (2, 3));
    assert!(r.store.person(other.id).await.is_ok());
    // The other way round: registering one group finds the second.
    let x = r
        .pass(now, None, Some(face(5, 10, 0.78)))
        .await
        .person
        .unwrap();
    let y = r
        .pass(now, None, Some(face(5, 11, 0.78)))
        .await
        .person
        .unwrap();
    assert_ne!(x.id, y.id);
    let link = r.pass(now, Some((x.id, 0.6)), Some(face(5, 0, 0.0))).await;
    assert_eq!(link.person.unwrap().id, x.id);
    let (_, absorbed) = r.store.register_person(x.id, "이영희", "").await.unwrap();
    assert_eq!(absorbed, [y.id]);
}

#[tokio::test]
async fn no_visitor_is_made_beside_a_registered_person() {
    let r = rig().await;
    let now = Utc::now();
    let a = r.store.create_person("a", "").await.unwrap();
    let b = r.store.create_person("b", "").await.unwrap();
    let between = |x: f32, y: f32| {
        let mut e = [0.0; EMBEDDING_DIM];
        (e[1], e[2], e[3]) = (x, y, (1.0 - x * x - y * y).sqrt());
        e
    };
    r.store
        .add_face(a.id, sample(face(1, 0, 0.0), 0.9))
        .await
        .unwrap();
    r.store
        .add_face(b.id, sample(face(2, 0, 0.0), 0.9))
        .await
        .unwrap();
    // Vision named nobody: even when one registered person clearly leads on
    // this face, the passage stays open rather than getting a name vision
    // did not vouch for, and no visitor is made beside that person.
    let lead = r.pass(now, None, Some(between(0.6, 0.45))).await;
    assert!(lead.person.is_none() && lead.similarity.is_none() && lead.has_face);
    // Two alike: left open, with the face to decide by, for a day.
    let p = r.pass(now, None, Some(between(0.60, 0.58))).await;
    assert!(p.person.is_none() && p.has_face);
    assert!(
        r.store
            .people(PeopleFilter {
                registered: Some(false),
                ..Default::default()
            })
            .await
            .unwrap()
            .is_empty()
    );
    let f = PassageFilter {
        kind: Some(PassageKind::NoFace),
        ..Default::default()
    };
    // Both open passages are listed as unidentified, faces or not.
    let mut open: Vec<i64> = r
        .store
        .passages(&f, 10)
        .await
        .unwrap()
        .iter()
        .map(|x| x.id)
        .collect();
    open.sort();
    assert_eq!(open, [lead.id, p.id]);
    let q = r.pass(now, None, Some(between(0.58, 0.60))).await;
    let fix = PassagePatch {
        person_id: Some(Some(b.id)),
        learn: true,
        ..Default::default()
    };
    assert!(r.store.update_passage(q.id, fix).await.unwrap().0.has_face);
    r.store.maintain(now + Duration::hours(25)).await.unwrap();
    assert!(!r.store.passage(p.id).await.unwrap().has_face);
    assert!(!r.store.passage(lead.id).await.unwrap().has_face);
    assert!(r.store.passage(q.id).await.unwrap().has_face);
    // A name vision did give is kept.
    let named = r.pass(now, Some((a.id, 0.7)), Some(face(1, 0, 0.0))).await;
    assert_eq!(named.person.unwrap().id, a.id);
}

#[tokio::test]
async fn samples_are_capped_and_varied() {
    let r = rig().await;
    let a = r.store.create_person("a", "").await.unwrap();
    for i in 0..20 {
        // Ten nearly equal views, then ten distinct ones.
        let e = if i < 10 {
            face(1, 0, 0.01 * i as f32)
        } else {
            face(1, i, 0.7)
        };
        r.store
            .add_face(a.id, sample(e, 0.5 + 0.01 * i as f32))
            .await
            .unwrap();
    }
    assert_eq!(r.store.faces(a.id).await.unwrap().len(), 12);
    assert_eq!(files(&r.data().join("snapshots/faces")).len(), 12);
    let g = r.store.gallery();
    let distinct = (10..20)
        .filter(|i| g.load().iter().any(|g| g.embedding[100 + i] > 0.5))
        .count();
    assert_eq!(distinct, 10, "varied views survive");
}

#[tokio::test]
async fn correcting_a_passage_takes_back_what_was_learned() {
    let r = rig().await;
    let now = Utc::now();
    let a = r.store.create_person("a", "").await.unwrap();
    let b = r.store.create_person("b", "").await.unwrap();
    r.store
        .add_face(a.id, sample(face(1, 0, 0.0), 0.9))
        .await
        .unwrap();
    let p = r.pass(now, Some((a.id, 0.8)), Some(face(1, 2, 0.6))).await;
    assert_eq!(r.store.faces(a.id).await.unwrap().len(), 2);
    let patch = PassagePatch {
        person_id: Some(Some(b.id)),
        learn: true,
        note: Some("메모".into()),
        ..Default::default()
    };
    let (p, _) = r.store.update_passage(p.id, patch).await.unwrap();
    assert_eq!(
        (p.person.unwrap().id, p.similarity, p.note.as_str()),
        (b.id, None, "메모")
    );
    assert_eq!(r.store.faces(a.id).await.unwrap().len(), 1);
    assert_eq!(r.store.faces(b.id).await.unwrap().len(), 1);
    let none = PassagePatch {
        person_id: Some(None),
        ..Default::default()
    };
    let (p, _) = r.store.update_passage(p.id, none).await.unwrap();
    assert!(p.person.is_none() && !p.has_face);
    let s = r.pass(now, None, Some(face(3, 0, 0.0))).await;
    let learn = PassagePatch {
        learn: true,
        ..Default::default()
    };
    assert!(matches!(
        r.store.update_passage(s.id, learn).await,
        Err(Error::Conflict("not_registered"))
    ));
    // An unregistered visitor without passages is gone.
    let ghost = s.person.unwrap().id;
    r.store
        .update_passage(
            s.id,
            PassagePatch {
                person_id: Some(Some(a.id)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(matches!(r.store.person(ghost).await, Err(Error::NotFound)));
}

#[tokio::test]
async fn merging_moves_everything_and_redirects() {
    let r = rig().await;
    let now = Utc::now();
    let a = r.store.create_person("a", "").await.unwrap();
    let l = r.store.create_label("택배", "amber").await.unwrap();
    let s = r
        .pass(now, None, Some(face(3, 0, 0.0)))
        .await
        .person
        .unwrap();
    r.store.set_labels(s.id, &[l.id]).await.unwrap();
    assert!(matches!(
        r.store.merge_people(a.id, s.id).await,
        Err(Error::Conflict("merge_into_unregistered"))
    ));
    let (m, _) = r.store.merge_people(s.id, a.id).await.unwrap();
    assert_eq!((m.passage_count, m.face_count, m.labels.len()), (1, 1, 1));
    let p = r.pass(now, Some((s.id, 0.9)), Some(face(3, 0, 0.1))).await;
    assert_eq!(p.person.unwrap().id, a.id);
}

#[tokio::test]
async fn filters_and_cursor() {
    let r = rig().await;
    let t0 = Utc::now() - Duration::hours(1);
    let a = r.store.create_person("김철수", "").await.unwrap();
    let b = r.store.create_person("이영희", "").await.unwrap();
    let staff = r.store.create_label("직원", "green").await.unwrap();
    let post = r.store.create_label("택배", "amber").await.unwrap();
    assert!(matches!(
        r.store.create_label("직원", "red").await,
        Err(Error::Conflict("label_exists"))
    ));
    r.store.set_labels(a.id, &[staff.id]).await.unwrap();
    r.store
        .set_labels(b.id, &[post.id, staff.id])
        .await
        .unwrap();
    assert!(matches!(
        r.store.set_labels(b.id, &[999]).await,
        Err(Error::Conflict("unknown_label"))
    ));
    for i in 0..10 {
        let who = match i % 4 {
            0 => Some((a.id, 0.9)),
            1 => Some((b.id, 0.9)),
            _ => None,
        };
        let e = (i % 4 == 2).then(|| face(9, 0, 0.0));
        // Pairs share a start time, which the cursor must cope with.
        r.pass(t0 + Duration::seconds(i / 2), who, e).await;
    }
    let count = |f: PassageFilter| {
        let s = r.store.clone();
        async move { s.passages(&f, 100).await.unwrap().len() }
    };
    let f = PassageFilter::default;
    assert_eq!(count(f()).await, 10);
    assert_eq!(
        count(PassageFilter {
            person_ids: vec![a.id, b.id],
            ..f()
        })
        .await,
        6
    );
    assert_eq!(
        count(PassageFilter {
            label_ids: vec![post.id],
            ..f()
        })
        .await,
        3
    );
    assert_eq!(
        count(PassageFilter {
            label_ids: vec![post.id, staff.id],
            ..f()
        })
        .await,
        6
    );
    assert_eq!(
        count(PassageFilter {
            label_ids: vec![staff.id],
            person_ids: vec![a.id],
            ..f()
        })
        .await,
        3
    );
    assert_eq!(
        count(PassageFilter {
            q: Some("택배".into()),
            ..f()
        })
        .await,
        3
    );
    assert_eq!(
        count(PassageFilter {
            q: Some("철수".into()),
            ..f()
        })
        .await,
        3
    );
    assert_eq!(
        count(PassageFilter {
            q: Some("%".into()),
            ..f()
        })
        .await,
        0,
        "wildcards are literal"
    );
    assert_eq!(
        count(PassageFilter {
            kind: Some(PassageKind::Registered),
            ..f()
        })
        .await,
        6
    );
    assert_eq!(
        count(PassageFilter {
            kind: Some(PassageKind::Unregistered),
            ..f()
        })
        .await,
        2
    );
    assert_eq!(
        count(PassageFilter {
            kind: Some(PassageKind::NoFace),
            ..f()
        })
        .await,
        2
    );
    let from = DateTime::from_timestamp_millis((t0 + Duration::seconds(3)).timestamp_millis());
    assert_eq!(count(PassageFilter { from, ..f() }).await, 4);
    let (mut seen, mut after) = (vec![], None);
    loop {
        let page = r
            .store
            .passages(&PassageFilter { after, ..f() }, 3)
            .await
            .unwrap();
        let Some(last) = page.last() else { break };
        after = Some((last.started_at, last.id));
        seen.extend(page.iter().map(|p| p.id));
    }
    let all: Vec<i64> = r
        .store
        .passages(&f(), 100)
        .await
        .unwrap()
        .iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(seen, all);
}

#[tokio::test]
async fn refuses_a_wrong_or_missing_key() {
    let Rig { tmp, cfg, store } = rig().await;
    let path = tmp.path().join("face.key");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let good = fs::read(&path).unwrap();
    store
        .insert_passage(
            key(),
            Arc::new(passage(Utc::now(), None, Some(face(1, 0, 0.0)))),
        )
        .await
        .unwrap();
    store.close().await;
    drop(store);
    let start = |cfg: BootConfig| async move {
        let s = Store::open(&cfg).unwrap();
        s.init()
            .await
            .map(|()| s.gallery().load().len())
            .map_err(|e| format!("{e:#}"))
    };
    fs::write(&path, [9u8; 32]).unwrap();
    assert!(
        start(cfg.clone())
            .await
            .unwrap_err()
            .contains("not the key")
    );
    fs::remove_file(&path).unwrap();
    assert!(start(cfg.clone()).await.unwrap_err().contains("missing"));
    assert!(!path.exists(), "no new key may appear");
    fs::write(&path, good).unwrap();
    assert_eq!(start(cfg).await, Ok(1));
}

#[tokio::test]
async fn nothing_is_written_to_an_unmounted_disk() {
    let r = rig().await;
    let now = Utc::now();
    let p = r.pass(now, None, Some(face(1, 0, 0.0))).await;
    r.store
        .index_segment(&recording(&r, now, 10))
        .await
        .unwrap();
    assert_eq!(r.store.storage_state().await.unwrap(), StorageState::Ready);
    // The mount point is there, but empty.
    let away = r.tmp.path().join("away");
    fs::rename(r.data(), &away).unwrap();
    fs::create_dir(r.data()).unwrap();
    assert_eq!(
        r.store.storage_state().await.unwrap(),
        StorageState::Missing(r.data())
    );
    assert!(matches!(
        r.store.use_directory(&r.data()).await,
        Err(Error::StorageUnavailable(_))
    ));
    assert!(matches!(
        r.store.put_preview(now, vec![1]).await,
        Err(Error::StorageUnavailable(_))
    ));
    let q = Arc::new(passage(now, None, None));
    assert!(matches!(
        r.store.insert_passage(key(), q).await,
        Err(Error::StorageUnavailable(_))
    ));
    assert!(matches!(
        r.store.passage_snapshot(p.id).await,
        Err(Error::StorageUnavailable(_))
    ));
    // Neither upkeep nor reconciliation forgets what is on the missing disk.
    r.store.reconcile_recordings().await.unwrap();
    r.store.delete_person(p.person.unwrap().id).await.unwrap();
    r.store.maintain(now).await.unwrap();
    assert_eq!(r.store.recording_stats().await.unwrap().bytes, 10);
    assert_eq!(fs::read_dir(r.data()).unwrap().count(), 0);
    // Back again: usable at once, and the erased face goes now.
    fs::remove_dir(r.data()).unwrap();
    fs::rename(&away, r.data()).unwrap();
    assert_eq!(r.store.storage_state().await.unwrap(), StorageState::Ready);
    assert_eq!(r.images().len(), 3);
    r.store.maintain(now).await.unwrap();
    assert_eq!(r.images().len(), 1);
}

#[tokio::test]
async fn old_footage_stays_usable_after_a_move() {
    let r = rig().await;
    let now = Utc::now();
    let old = now - Duration::hours(1);
    r.store
        .index_segment(&recording(&r, old, 10))
        .await
        .unwrap();
    r.store.put_preview(old, b"old".to_vec()).await.unwrap();
    let p = r.pass(old, None, Some(face(1, 0, 0.0))).await;
    let b = r.data().with_file_name("b");
    fs::create_dir(&b).unwrap();
    r.store.use_directory(&b).await.unwrap();
    // A file finished in the old place after the change.
    r.store
        .index_segment(&recording(&r, old + Duration::minutes(1), 10))
        .await
        .unwrap();
    r.store.put_preview(now, b"new".to_vec()).await.unwrap();
    r.pass(now, None, None).await;
    assert_eq!(files(&b.join("snapshots")).len(), 1);
    assert_eq!(r.store.preview(old).await.unwrap(), b"old");
    assert_eq!(r.store.preview(now).await.unwrap(), b"new");
    assert_eq!(r.store.passage_face(p.id).await.unwrap(), b"face");
    let all = r.store.recordings(old, now).await.unwrap();
    assert_eq!(all.len(), 2);
    assert!(
        r.store
            .recording(all[0].id)
            .await
            .unwrap()
            .1
            .starts_with(r.data())
    );
    // A restart knows both, and retention covers the old one.
    let again = Store::open(&r.cfg).unwrap();
    again.init().await.unwrap();
    again.use_directory(&b).await.unwrap();
    assert!(again.recording(all[0].id).await.unwrap().1.exists());
    again.configure(&settings(|_| {}));
    again.maintain(now + Duration::days(31)).await.unwrap();
    assert!(
        files(&r.data().join("recordings")).is_empty()
            && files(&r.data().join("previews")).is_empty()
    );
    // The same disk mounted elsewhere is recognised.
    let c = r.data().with_file_name("c");
    fs::rename(r.data(), &c).unwrap();
    r.store.use_directory(&c).await.unwrap();
    // Not in the middle of another's footage, not outside.
    assert!(matches!(
        r.store.use_directory(&c.join("recordings")).await,
        Err(Error::Conflict("inside_storage"))
    ));
    assert!(r.store.use_directory(r.tmp.path()).await.is_err());
}

#[tokio::test]
async fn settings_are_versioned() {
    let r = rig().await;
    assert_eq!(r.store.settings().await.unwrap(), (Settings::default(), 0));
    let audit = || NewAudit {
        action: "settings_update",
        detail: "x".into(),
        ..Default::default()
    };
    let s = settings(|s| s.camera.name = "문".into());
    assert_eq!(r.store.save_settings(0, &s, audit()).await.unwrap(), 1);
    assert!(matches!(
        r.store.save_settings(0, &s, audit()).await,
        Err(Error::Conflict("version_conflict"))
    ));
    assert_eq!(r.store.save_settings(1, &s, audit()).await.unwrap(), 2);
    assert!(matches!(
        r.store.save_settings(1, &s, audit()).await,
        Err(Error::Conflict("version_conflict"))
    ));
    assert_eq!(r.store.settings().await.unwrap(), (s, 2));
    assert_eq!(r.store.audit_log(None, 10).await.unwrap().len(), 2);
}

fn recording(r: &Rig, start: DateTime<Utc>, bytes: usize) -> SegmentClosed {
    let dir = r
        .data()
        .join(start.format("recordings/%Y/%m/%d").to_string());
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(start.format("%Y-%m-%dT%H-%M-%S%.3f+0000.mp4").to_string());
    fs::write(&path, vec![0; bytes]).unwrap();
    SegmentClosed {
        path,
        started_at: start,
        ended_at: start + Duration::seconds(60),
        bytes: bytes as u64,
        had_motion: false,
    }
}

#[tokio::test]
async fn reconciles_with_the_disk() {
    let r = rig().await;
    let t = Utc::now() - Duration::hours(2);
    let kept = recording(&r, t, 10);
    r.store.index_segment(&kept).await.unwrap();
    let lost = recording(&r, t + Duration::minutes(1), 10);
    r.store.index_segment(&lost).await.unwrap();
    fs::remove_file(&lost.path).unwrap();
    recording(&r, t + Duration::minutes(2), 10);
    fs::write(kept.path.with_extension("mp4.part"), b"x").unwrap();
    r.store.reconcile_recordings().await.unwrap();
    let all = r
        .store
        .recordings(t - Duration::hours(1), Utc::now())
        .await
        .unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(
        all.iter().map(|r| r.had_motion).collect::<Vec<_>>(),
        [false, true]
    );
    let mut outside = kept.clone();
    outside.path = r.tmp.path().join("x.mp4");
    assert!(r.store.index_segment(&outside).await.is_err());
    let (id, offset) = r
        .store
        .recording_at(t + Duration::seconds(30))
        .await
        .unwrap();
    assert_eq!((id, offset), (all[0].id, 30.0));
    assert!(matches!(
        r.store.recording_at(t + Duration::seconds(90)).await,
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn retention_by_age() {
    let r = rig().await;
    let now = Utc::now();
    let old = now - Duration::days(31);
    let a = r.store.create_person("a", "").await.unwrap();
    for t in [old, now] {
        r.store.index_segment(&recording(&r, t, 10)).await.unwrap();
        r.store.put_preview(t, b"p".to_vec()).await.unwrap();
        r.store
            .put_motion(&MotionSpan {
                started_at: t,
                ended_at: t,
                peak: 0.1,
                reason: MotionReason::Person,
            })
            .await
            .unwrap();
        r.pass(t, Some((a.id, 0.9)), Some(face(1, 0, 0.0))).await;
    }
    r.store.maintain(now).await.unwrap();
    assert_eq!(files(&r.data().join("recordings")).len(), 1);
    assert!(
        !r.data()
            .join(old.format("recordings/%Y/%m/%d").to_string())
            .exists()
    );
    assert_eq!(files(&r.data().join("previews")).len(), 1);
    let p = r
        .store
        .passages(&PassageFilter::default(), 10)
        .await
        .unwrap();
    assert_eq!(
        p.iter().map(|p| p.has_face).collect::<Vec<_>>(),
        [true, false],
        "log entries stay"
    );
    assert_eq!(r.images().len(), 2);
    assert_eq!(
        r.store
            .timeline(old - Duration::days(1), now + Duration::days(1), &[], &[])
            .await
            .unwrap()
            .motion
            .len(),
        1
    );
}

#[tokio::test]
async fn retention_by_free_space_takes_the_oldest_first() {
    let r = rig().await;
    r.store.configure(&settings(|s| s.storage.min_free_gb = 1));
    let t = Utc::now() - Duration::days(3);
    for h in 0..10 {
        r.store
            .index_segment(&recording(&r, t + Duration::hours(h), 1000))
            .await
            .unwrap();
    }
    r.pass(t + Duration::minutes(30), None, None).await;
    r.pass(t + Duration::hours(9), None, None).await;
    let short = |by: u64| 1_000_000_000 - by;
    r.store
        .maintain_with_free(Utc::now(), Some(2_000_000_000))
        .await
        .unwrap();
    assert_eq!(files(&r.data().join("recordings")).len(), 10);
    r.store
        .maintain_with_free(Utc::now(), Some(short(2500)))
        .await
        .unwrap();
    let left = r
        .store
        .recordings(t - Duration::days(1), Utc::now())
        .await
        .unwrap();
    assert_eq!(left.len(), 7);
    assert_eq!(
        left[0].started_at.timestamp(),
        (t + Duration::hours(3)).timestamp()
    );
    assert_eq!(files(&r.data().join("recordings")).len(), 7);
    assert_eq!(
        r.images().len(),
        1,
        "the older snapshot went with the footage of its time"
    );
}

#[tokio::test]
async fn timeline_of_a_month_is_fast() {
    let r = rig().await;
    let mut c = <sqlx::PgConnection as sqlx::Connection>::connect(&r.cfg.database.url)
        .await
        .unwrap();
    for q in [
        "INSERT INTO recordings(location_id, path, started_at, ended_at, bytes, had_motion)
         SELECT 1, 'recordings/' || i, now() - i * interval '1 minute', now() - (i - 1) * interval '1 minute', 1, true
         FROM generate_series(1, 44640) i WHERE i <> 20000",
        "INSERT INTO motion(started_at, ended_at, peak)
         SELECT now() - i * interval '40 seconds', now() - i * interval '40 seconds' + interval '10 seconds', random()
         FROM generate_series(1, 66960) i",
        "INSERT INTO people(name, registered, consent_at, created_at) SELECT 'p' || i, true, now(), now() FROM generate_series(1, 50) i",
        "INSERT INTO labels(name, color) VALUES ('직원', 'green')",
        "INSERT INTO person_labels SELECT id, 1 FROM people WHERE id % 2 = 0",
        "INSERT INTO passages(run, track_no, started_at, ended_at, direction, person_id)
         SELECT 0, i, now() - i * interval '3 minutes', now() - i * interval '3 minutes' + interval '4 seconds', 'in', 1 + i % 50
         FROM generate_series(1, 14880) i",
        "INSERT INTO outages VALUES ('camera', now() - interval '3 days', now() - interval '2 days'), ('server', now() - interval '60 hours', now() - interval '30 hours')",
        "ANALYZE",
    ] {
        sqlx::query(q).execute(&mut c).await.unwrap();
    }
    let to = Utc::now();
    let mut best = u128::MAX;
    let mut t = None;
    for _ in 0..5 {
        let at = Instant::now();
        t = Some(
            r.store
                .timeline(to - Duration::days(31), to, &[], &[])
                .await
                .unwrap(),
        );
        best = best.min(at.elapsed().as_millis());
    }
    let t = t.unwrap();
    println!("31 days: {best} ms");
    assert_eq!(t.recordings.len(), 2);
    assert_eq!(t.offline.len(), 1, "overlapping outages are one");
    assert!(t.motion.len() <= 2000);
    assert_eq!(t.passages.len(), 14880);
    assert_eq!(
        t.passages.iter().filter(|p| p.color.is_some()).count(),
        14880 / 2
    );
    // About 70 ms alone; the other tests run at the same time.
    assert!(best < 250, "{best} ms");
    let t = r
        .store
        .timeline(to - Duration::days(31), to, &[2], &[1])
        .await
        .unwrap();
    assert!(t.passages.len() < 300 && t.passages.iter().all(|p| p.person_id == Some(2)));
    let at = Instant::now();
    let f = PassageFilter {
        label_ids: vec![1],
        ..Default::default()
    };
    assert_eq!(r.store.passages(&f, 50).await.unwrap().len(), 50);
    println!("page of passages: {} ms", at.elapsed().as_millis());
}

fn chunk(run: i64, t: DateTime<Utc>, n: i64) -> TrackChunk {
    let rect = |x| cctv_core::NormRect {
        x,
        y: 0.25,
        w: 0.1,
        h: 0.5,
    };
    let points = (0..n)
        .map(|i| TrackPoint {
            at: t + Duration::milliseconds(100 * i),
            body: Some(rect(0.01 * i as f32)),
            face: (i % 2 == 0).then(|| rect(0.5)),
        })
        .collect();
    TrackChunk {
        run,
        track_id: 1,
        points,
    }
}

#[tokio::test]
async fn boxes_follow_the_passage_s_identity() {
    let r = rig().await;
    let t = DateTime::from_timestamp_millis(Utc::now().timestamp_millis() - 60_000).unwrap();
    let to = t + Duration::minutes(5);
    let a = r.store.create_person("김철수", "").await.unwrap();
    r.store
        .add_face(a.id, sample(face(1, 0, 0.0), 0.9))
        .await
        .unwrap();
    let run = key();
    // Early boxes are stored before anybody was recognised.
    let chunks = [chunk(run, t, 50), chunk(run, t + Duration::seconds(5), 50)];
    r.store.put_tracks(&chunks).await.unwrap();
    r.store.put_tracks(&chunks).await.unwrap(); // a retry adds nothing
    let get = async || {
        let mut v = r.store.tracks(t, to).await.unwrap();
        assert_eq!(v.len(), 1);
        v.pop().unwrap()
    };
    let x = get().await;
    assert!(x.passage_id.is_none() && x.person.is_none());
    assert_eq!(x.points.len(), 100);
    assert!(x.points.windows(2).all(|w| w[0].at < w[1].at));
    assert_eq!(x.points[7].at, t + Duration::milliseconds(700));
    assert!((x.points[7].body.unwrap().x - 0.07).abs() < 1e-4 && x.points[7].face.is_none());

    let p = r
        .store
        .insert_passage(
            run,
            Arc::new(passage(t, Some((a.id, 0.8)), Some(face(1, 1, 0.6)))),
        )
        .await
        .unwrap();
    let x = get().await;
    assert_eq!(
        (
            x.passage_id,
            x.person.unwrap().name.as_deref(),
            x.similarity
        ),
        (Some(p.id), Some("김철수"), Some(0.8))
    );
    // Another run's track 1 is somebody else.
    r.store
        .put_tracks(&[chunk(key(), t + Duration::minutes(6), 5)])
        .await
        .unwrap();

    let none = PassagePatch {
        person_id: Some(None),
        ..Default::default()
    };
    r.store.update_passage(p.id, none).await.unwrap();
    assert!(get().await.person.is_none());
    let b = r.store.create_person("이영희", "").await.unwrap();
    r.store
        .update_passage(
            p.id,
            PassagePatch {
                person_id: Some(Some(b.id)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(get().await.person.unwrap().name.as_deref(), Some("이영희"));
    r.store.merge_people(b.id, a.id).await.unwrap();
    assert_eq!(get().await.person.unwrap().id, a.id);
    r.store.delete_person(a.id).await.unwrap();
    let x = get().await;
    assert!(x.person.is_none() && x.similarity.is_none());
    assert_eq!(x.points.len(), 100, "boxes stay");

    let part = r
        .store
        .tracks(t + Duration::seconds(1), t + Duration::seconds(2))
        .await
        .unwrap();
    assert_eq!(part[0].points.len(), 10);
}

#[tokio::test]
async fn joined_tracks_show_the_passage_s_identity() {
    let r = rig().await;
    let t = DateTime::from_timestamp_millis(Utc::now().timestamp_millis() - 60_000).unwrap();
    let a = r.store.create_person("김철수", "").await.unwrap();
    let b = r.store.create_person("이영희", "").await.unwrap();
    let run = key();
    // Tracks 2 and 3 became part of passage 1; 4 is somebody else, and so is
    // track 2 of another run.
    let mut chunks: Vec<_> = (1..=4)
        .map(|n| TrackChunk {
            track_id: n,
            ..chunk(run, t + Duration::seconds(n as i64), 5)
        })
        .collect();
    let elsewhere = key();
    chunks.push(TrackChunk {
        track_id: 2,
        ..chunk(elsewhere, t, 5)
    });
    r.store.put_tracks(&chunks).await.unwrap();
    let joined = Arc::new(Passage {
        joined_track_ids: vec![2, 3],
        ..passage(t, Some((a.id, 0.8)), None)
    });
    let p = r.store.insert_passage(run, joined.clone()).await.unwrap();
    // A retry after a lost acknowledgement changes nothing.
    assert_eq!(r.store.insert_passage(run, joined).await.unwrap().id, p.id);

    let names = async || {
        let rows = r.store.tracks(t, t + Duration::minutes(1)).await.unwrap();
        assert_eq!(rows.len(), 5);
        let mut v: Vec<_> = rows
            .into_iter()
            .map(|x| {
                (
                    x.run != run,
                    x.track_id,
                    x.passage_id,
                    x.person.and_then(|p| p.name),
                )
            })
            .collect();
        v.sort();
        v
    };
    let expect = |name: Option<&str>| {
        let of = |n| (false, n, Some(p.id), name.map(str::to_owned));
        vec![
            of(1),
            of(2),
            of(3),
            (false, 4, None, None),
            (true, 2, None, None),
        ]
    };
    assert_eq!(names().await, expect(Some("김철수")));
    for (who, name) in [(Some(b.id), Some("이영희")), (None, None)] {
        let patch = PassagePatch {
            person_id: Some(who),
            ..Default::default()
        };
        r.store.update_passage(p.id, patch).await.unwrap();
        assert_eq!(names().await, expect(name));
    }
}

#[tokio::test]
async fn boxes_go_with_their_footage() {
    let r = rig().await;
    let now = Utc::now();
    let old = now - Duration::days(2);
    r.store
        .index_segment(&recording(&r, now - Duration::days(1), 10))
        .await
        .unwrap();
    for t in [old, now - Duration::days(1), now - Duration::minutes(5)] {
        r.store.put_tracks(&[chunk(key(), t, 10)]).await.unwrap();
    }
    r.store.maintain(now).await.unwrap();
    let n = async |t| {
        r.store
            .tracks(t, t + Duration::minutes(5))
            .await
            .unwrap()
            .len()
    };
    assert_eq!(n(old).await, 0);
    assert_eq!(n(now - Duration::days(1)).await, 1);
    assert_eq!(n(now - Duration::minutes(5)).await, 1);
}

#[tokio::test]
async fn previews_by_time() {
    let r = rig().await;
    let t = DateTime::from_timestamp(1_800_000_000, 0).unwrap(); // on an hour's edge
    for s in [-20, -10, 0] {
        r.store
            .put_preview(t + Duration::seconds(s), s.to_string().into_bytes())
            .await
            .unwrap();
    }
    assert_eq!(
        r.store.preview(t - Duration::seconds(12)).await.unwrap(),
        b"-10"
    );
    assert_eq!(
        r.store.preview(t + Duration::seconds(29)).await.unwrap(),
        b"0"
    );
    assert!(matches!(
        r.store.preview(t + Duration::seconds(31)).await,
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn survives_a_database_outage() {
    let (mut proxy, url) = common::Proxy::start(&common::database().await).await;
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::config(tmp.path(), &url);
    proxy.down().await;
    let store = Store::open(&cfg).unwrap();
    assert!(matches!(store.init().await, Err(Error::Unavailable(_))));
    assert!(
        matches!(store.has_users().await, Err(Error::Unavailable(_))),
        "not initialised yet"
    );
    proxy.up().await;
    store.init().await.unwrap();
    let r = Rig { tmp, cfg, store };
    fs::create_dir(r.data()).unwrap();
    r.store.use_directory(&r.data()).await.unwrap();
    let (k, p) = (
        key(),
        Arc::new(passage(Utc::now(), None, Some(face(1, 0, 0.0)))),
    );
    proxy.down().await;
    for _ in 0..3 {
        let e = r.store.insert_passage(k, p.clone()).await;
        assert!(matches!(e, Err(Error::Unavailable(_))), "{e:?}");
    }
    proxy.up().await;
    r.store.insert_passage(k, p).await.unwrap();
    assert_eq!(r.store.gallery().load().len(), 1);
    assert_eq!(r.images().len(), 3);
}

#[tokio::test]
async fn accounts() {
    let r = rig().await;
    let s = &r.store;
    let id = s.create_first_user("Admin", "h1").await.unwrap();
    assert!(matches!(
        s.create_first_user("x", "h").await,
        Err(Error::Conflict("already_set_up"))
    ));
    let u = s.user("admin").await.unwrap().unwrap();
    assert_eq!((u.id, u.totp_enabled), (id, false));
    let exp = Utc::now() + Duration::hours(1);
    for t in 1..4u8 {
        s.create_session([t; 32], id, exp).await.unwrap();
    }
    s.create_session([9; 32], id, Utc::now() - Duration::seconds(1))
        .await
        .unwrap();
    assert!(s.session([9; 32]).await.unwrap().is_none(), "expired");
    let mut ended = s
        .enable_totp(id, b"secret", 100, &[[1; 32], [2; 32]], [1; 32])
        .await
        .unwrap();
    ended.sort();
    assert_eq!(ended, [[2; 32], [3; 32], [9; 32]]);
    assert_eq!(&s.totp(id).await.unwrap().unwrap().secret[..], b"secret");
    assert!(
        !s.spend_totp_step(id, 100).await.unwrap(),
        "the confirming code is spent"
    );
    assert!(s.spend_totp_step(id, 101).await.unwrap());
    assert!(!s.spend_totp_step(id, 101).await.unwrap());
    assert!(s.spend_recovery_code(id, [1; 32]).await.unwrap());
    assert!(!s.spend_recovery_code(id, [1; 32]).await.unwrap());
    assert_eq!(s.recovery_codes_left(id).await.unwrap(), 1);
    // Works beside the running server.
    Store::reset_auth(&r.cfg, "ADMIN", "h2").await.unwrap();
    let u = s.user("admin").await.unwrap().unwrap();
    assert_eq!((u.password_hash.as_str(), u.totp_enabled), ("h2", false));
    assert!(s.session([1; 32]).await.unwrap().is_none());
    assert_eq!(s.audit_log(None, 10).await.unwrap()[0].action, "auth_reset");
}

fn stamping(ids: &[&str]) -> Settings {
    settings(|s| {
        s.timestamping.enabled = !ids.is_empty();
        s.timestamping.services = ids
            .iter()
            .map(|id| cctv_core::config::TimestampService {
                id: (*id).into(),
                name: (*id).into(),
                kind: cctv_core::config::TimestampKind::Rfc3161,
                url: "https://tsa.example".into(),
                enabled: true,
                ca_pem: None,
                auth: Some(cctv_core::config::TimestampAuth::Basic {
                    username: "u".into(),
                    password: "p".into(),
                }),
            })
            .collect();
    })
}

#[tokio::test]
async fn digests_and_stamps_outlive_the_footage() {
    let r = rig().await;
    let now = Utc::now();
    let audit = || NewAudit {
        username: None,
        action: "t",
        detail: String::new(),
        ip: None,
    };
    let index = async |at: DateTime<Utc>| {
        r.store
            .index_segment(&recording(&r, at, 100))
            .await
            .unwrap()
    };
    let take = async |sha: u8| {
        let todo = r.store.to_hash(&[], 10).await.unwrap();
        for t in &todo {
            assert!(t.file.is_file());
            r.store
                .put_digest(t.recording_id, &[sha; 32])
                .await
                .unwrap();
        }
        todo.iter().map(|t| t.recording_id).collect::<Vec<_>>()
    };
    // Made before timestamping was on: hashed, not stamped.
    index(now - Duration::hours(2)).await;
    let old = take(1).await[0];
    r.store
        .save_settings(0, &stamping(&["a", "b"]), audit())
        .await
        .unwrap();
    assert!(
        r.store
            .due_stamp(now + Duration::hours(1), &[])
            .await
            .unwrap()
            .is_none()
    );
    index(now + Duration::minutes(1)).await;
    let new = take(2).await[0];
    let later = now + Duration::hours(1);
    let job = r.store.due_stamp(later, &[]).await.unwrap().unwrap();
    assert_eq!((job.sha256, job.stamp.state), ([2; 32], StampState::Queued));
    // The login is given for the request, and kept nowhere else.
    assert!(job.stamp.service.auth.is_some());
    let id = r.store.evidence(new).await.unwrap().unwrap().id;
    let kept = r.store.stamps(&[id]).await.unwrap();
    assert!(kept.len() == 2 && kept.iter().all(|s| s.service.auth.is_none()));
    let other = r
        .store
        .due_stamp(later, std::slice::from_ref(&job.stamp.service.id))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(other.stamp.service.id, job.stamp.service.id);
    let done = Stamp {
        state: StampState::Confirmed,
        proof: Some(1.into()),
        time: Some(now),
        ..job.stamp.clone()
    };
    r.store.save_stamp(&done, 1, None).await.unwrap();
    // Without the other service, its request is dropped and the proof stays.
    let (_, v) = r.store.settings().await.unwrap();
    r.store
        .save_settings(v, &stamping(&["c"]), audit())
        .await
        .unwrap();
    let id = r.store.evidence(new).await.unwrap().unwrap().id;
    let s = r.store.stamps(&[id]).await.unwrap();
    assert_eq!(
        (s.len(), s[0].service.id.as_str()),
        (1, job.stamp.service.id.as_str())
    );
    // On request also the older one.
    assert_eq!(r.store.restamp(old).await.unwrap(), 1);
    assert_eq!(
        r.store.due_stamp(later, &[]).await.unwrap().unwrap().sha256,
        [1; 32]
    );

    // A changed file is found out and the first digest stays.
    assert_eq!(r.store.start_integrity_check().await.unwrap(), 2);
    assert_eq!(
        r.store.put_digest(old, &[9; 32]).await.unwrap(),
        Hashed::Mismatch([1; 32])
    );
    assert_eq!(
        r.store.put_digest(new, &[2; 32]).await.unwrap(),
        Hashed::Same
    );
    let c = r.store.integrity_check().await.unwrap();
    assert_eq!(
        (c.total, c.unchecked, c.mismatched, c.missing),
        (2, 0, 1, 0)
    );

    // Lost, then back: known, and to be compared.
    let (_, file) = r.store.recording(new).await.unwrap();
    let kept = fs::read(&file).unwrap();
    fs::remove_file(&file).unwrap();
    r.store.reconcile_recordings().await.unwrap();
    assert_eq!(r.store.integrity_check().await.unwrap().missing, 1);
    fs::write(&file, kept).unwrap();
    r.store.reconcile_recordings().await.unwrap();
    let todo = r.store.to_hash(&[], 10).await.unwrap();
    assert!(todo.len() == 1 && todo[0].again);

    // Retention takes the footage only.
    r.store.maintain(now + Duration::days(40)).await.unwrap();
    assert_eq!(r.store.recording_stats().await.unwrap().bytes, 0);
    let e = r.store.find_digest(&[2; 32]).await.unwrap();
    assert_eq!(
        (
            e.recording_id,
            r.store.stamps(&[e.id]).await.unwrap()[0].time
        ),
        (None, s[0].time)
    );
    assert!(matches!(
        r.store.find_digest(&[7; 32]).await,
        Err(Error::NotFound)
    ));
}

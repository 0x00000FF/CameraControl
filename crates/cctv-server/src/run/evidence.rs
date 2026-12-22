//! Digests of finished recordings, and outside services that attest when
//! those existed.
use crate::{
    App,
    error::{Problem, codes},
    util::rfc3339,
};
use anyhow::Context;
use cctv_attest::{Proof, Reason, StampStatus, Verdict};
use cctv_core::config::TimestampService;
use cctv_store::{Hashed, NewAudit, Stamp, StampJob, StampState};
use chrono::{DateTime, Duration, Utc};
use futures_util::future::BoxFuture;
use serde_json::json;
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration as StdDuration, Instant},
};
use tokio::{
    task::JoinSet,
    time::{sleep, timeout},
};

/// The seam to the services, for tests and fake mode.
pub trait Attest: Send + Sync {
    fn stamp<'a>(
        &'a self,
        s: &'a TimestampService,
        sha256: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<Proof, Reason>>;
    fn upgrade<'a>(
        &'a self,
        s: &'a TimestampService,
        p: &'a Proof,
    ) -> BoxFuture<'a, Result<Option<Proof>, Reason>>;
    /// Without network.
    fn verify(&self, p: &Proof, sha256: &[u8; 32], s: &TimestampService) -> Verdict;
    fn min_interval(&self, s: &TimestampService) -> StdDuration;
}

impl Attest for cctv_attest::Client {
    fn stamp<'a>(
        &'a self,
        s: &'a TimestampService,
        sha256: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<Proof, Reason>> {
        Box::pin(cctv_attest::Client::stamp(self, s, sha256))
    }
    fn upgrade<'a>(
        &'a self,
        s: &'a TimestampService,
        p: &'a Proof,
    ) -> BoxFuture<'a, Result<Option<Proof>, Reason>> {
        Box::pin(cctv_attest::Client::upgrade(self, s, p))
    }
    fn verify(&self, p: &Proof, sha256: &[u8; 32], s: &TimestampService) -> Verdict {
        cctv_attest::verify(p, sha256, s)
    }
    fn min_interval(&self, s: &TimestampService) -> StdDuration {
        cctv_attest::min_interval(s)
    }
}

/// A file that cannot be read is tried again after this.
const RETRY_FILE: StdDuration = StdDuration::from_secs(600);
/// No answer to a request at all.
const REQUEST: StdDuration = StdDuration::from_secs(120);
/// Then a request is given up; an operator can queue it again.
const GIVE_UP: Duration = Duration::days(14);
/// Bitcoin blocks take hours; a calendar that needs weeks has lost it.
const GIVE_UP_PENDING: Duration = Duration::days(60);
/// Attempts at what looks like a permanent refusal.
const REFUSALS: i32 = 5;

/// Reads files one after the other. New recordings come first and at once;
/// checks of old ones leave the disk alone two thirds of the time.
pub async fn hasher(app: App) {
    let mut failed: HashMap<i64, Instant> = HashMap::new();
    while !app.stop.is_cancelled() {
        failed.retain(|_, t| t.elapsed() < RETRY_FILE);
        let skip: Vec<i64> = failed.keys().copied().collect();
        let next = app
            .store
            .to_hash(&skip, 1)
            .await
            .ok()
            .and_then(|mut v| v.pop());
        let Some(x) = next else {
            let _ = timeout(StdDuration::from_secs(20), app.hash.notified()).await;
            continue;
        };
        let began = Instant::now();
        if let Err(e) = digest(&app, x.recording_id, x.file).await {
            tracing::warn!(recording = x.recording_id, "not hashed: {e:#}");
            failed.insert(x.recording_id, Instant::now());
            // Whatever it is, do not run in circles.
            sleep(StdDuration::from_millis(500)).await;
        }
        if x.again {
            sleep(began.elapsed() * 2).await;
        }
    }
}

/// Hashes the file and stores or compares the digest. True if it is as ever.
pub async fn digest(app: &App, id: i64, file: std::path::PathBuf) -> anyhow::Result<bool> {
    let shown = file.display().to_string();
    let found = tokio::task::spawn_blocking(move || cctv_attest::hash_file(&file))
        .await?
        .context("reading the file")?;
    match app.store.put_digest(id, &found).await? {
        Hashed::New => app.stamp.notify_one(),
        Hashed::Same => {}
        Hashed::Mismatch(known) => {
            let hex = |b: &[u8]| data_encoding::HEXLOWER.encode(b);
            tracing::error!(
                recording = id,
                path = shown,
                "the recording is not what it was when it was made"
            );
            let detail =
                json!({"id": id, "expected": hex(&known), "found": hex(&found)}).to_string();
            let entry = NewAudit {
                username: None,
                action: "integrity_failure",
                detail,
                ip: None,
            };
            if let Err(e) = app.store.audit(entry).await {
                tracing::error!("audit entry not stored: {e}");
            }
            return Ok(false);
        }
    }
    Ok(true)
}

/// Asks the services, each at its own pace and one request at a time.
pub async fn stamper(app: App) {
    let mut running: JoinSet<()> = JoinSet::new();
    let mut busy: HashMap<tokio::task::Id, String> = HashMap::new();
    while !app.stop.is_cancelled() {
        let not: Vec<String> = busy.values().cloned().collect();
        if let Ok(Some(job)) = app.store.due_stamp(Utc::now(), &not).await {
            let id = job.stamp.service.id.clone();
            let app = app.clone();
            let task = running.spawn(async move {
                let pause = app.attest.min_interval(&job.stamp.service);
                ask(&app, job).await;
                // Here, so that the service counts as busy.
                sleep(pause).await;
            });
            busy.insert(task.id(), id);
            continue;
        }
        tokio::select! {
            () = app.stamp.notified() => {}
            Some(done) = running.join_next_with_id() => {
                let id = done.map_or_else(|e| e.id(), |d| d.0);
                busy.remove(&id);
            }
            () = sleep(StdDuration::from_secs(10)) => {}
            () = app.stop.cancelled() => {}
        }
    }
}

fn minutes(steps: &[i64], n: i32) -> Duration {
    let at = (n.max(0) as usize).min(steps.len() - 1);
    Duration::minutes(steps[at])
}

async fn ask(app: &App, job: StampJob) {
    let StampJob {
        mut stamp,
        sha256,
        tries,
        queued_at,
    } = job;
    let now = Utc::now();
    let age = now - queued_at;
    let service = stamp.service.clone();
    let proof: Option<Proof> = stamp
        .proof
        .clone()
        .and_then(|p| serde_json::from_value(p).ok());
    let silent = || Reason::Timeout {
        host: service.url.clone(),
    };
    let (tries, next) = match proof {
        None => match timeout(REQUEST, app.attest.stamp(&service, &sha256))
            .await
            .unwrap_or_else(|_| Err(silent()))
        {
            Ok(p) => {
                take(&mut stamp, &p);
                (
                    0,
                    (p.status == StampStatus::Pending).then(|| now + Duration::hours(2)),
                )
            }
            Err(e) => {
                let hopeless = age > GIVE_UP || (!e.is_retryable() && tries + 1 >= REFUSALS);
                let wait = minutes(&[1, 5, 15, 60, 180, 360], tries);
                let wait = match &e {
                    Reason::RateLimited {
                        retry_after_s: Some(s),
                        ..
                    } => wait.max(Duration::seconds((*s).min(86_400) as i64)),
                    _ => wait,
                };
                tracing::warn!(service = service.id, tries = tries + 1, "no timestamp: {e}");
                stamp.error = Some(json!(Problem::from(&e)));
                stamp.state = if hopeless {
                    StampState::Failed
                } else {
                    StampState::Queued
                };
                (tries + 1, (!hopeless).then(|| now + wait))
            }
        },
        Some(p) => {
            let more = timeout(REQUEST, app.attest.upgrade(&service, &p))
                .await
                .unwrap_or_else(|_| Err(silent()));
            stamp.error = None;
            match more {
                Ok(Some(p)) => take(&mut stamp, &p),
                Ok(None)
                | Err(Reason::PendingAttestation { .. } | Reason::BitcoinUnchecked { .. }) => {}
                Err(e) => stamp.error = Some(json!(Problem::from(&e))),
            }
            let waiting = stamp.state == StampState::Pending;
            if waiting && age > GIVE_UP_PENDING {
                stamp.state = StampState::Failed;
            }
            let wait = minutes(&[60, 60, 120, 120, 240, 240, 480, 1440], tries);
            (
                tries + 1,
                (stamp.state == StampState::Pending).then(|| now + wait),
            )
        }
    };
    // Losing a proof to a short outage of the database would be a waste.
    for wait in [1, 5, 30, 60] {
        match app.store.save_stamp(&stamp, tries, next).await {
            Ok(()) => return,
            Err(e) => tracing::warn!("timestamp not stored yet: {e}"),
        }
        sleep(StdDuration::from_secs(wait)).await;
    }
}

fn take(s: &mut Stamp, p: &Proof) {
    s.state = if p.status == StampStatus::Confirmed {
        StampState::Confirmed
    } else {
        StampState::Pending
    };
    s.time = p.time;
    s.bitcoin_block = p.bitcoin_block.map(Into::into);
    s.proof = serde_json::to_value(p).ok();
    s.error = None;
}

/// Checks what a service delivered. The digest is the stored one: whether the
/// file still has it is another question.
pub fn verdict(app: &App, s: &Stamp, sha256: &[u8; 32]) -> (bool, Option<Problem>) {
    match s.proof.clone().map(serde_json::from_value::<Proof>) {
        None => (false, Some(Problem::new(codes::STAMP_MISSING))),
        Some(Err(e)) => (
            false,
            Some(Problem::from(&Reason::Malformed {
                detail: e.to_string(),
            })),
        ),
        Some(Ok(p)) => {
            let v = app.attest.verify(&p, sha256, &s.service);
            (v.valid, v.reason.as_ref().map(Problem::from))
        }
    }
}

/// Stands in for the services in fake mode: authorities answer at once,
/// calendars confirm after a minute.
#[cfg(feature = "fake-devices")]
#[derive(Default)]
pub struct FakeAttest {
    /// Every request fails while set.
    pub down: std::sync::atomic::AtomicBool,
    pub asked: std::sync::atomic::AtomicU32,
}

#[cfg(feature = "fake-devices")]
impl FakeAttest {
    fn answer(&self) -> Result<(), Reason> {
        use std::sync::atomic::Ordering::Relaxed;
        self.asked.fetch_add(1, Relaxed);
        if self.down.load(Relaxed) {
            Err(Reason::DnsFailed {
                host: "tsa.example".into(),
            })
        } else {
            Ok(())
        }
    }
}

#[cfg(feature = "fake-devices")]
impl Attest for FakeAttest {
    fn stamp<'a>(
        &'a self,
        s: &'a TimestampService,
        sha256: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<Proof, Reason>> {
        Box::pin(async move {
            self.answer()?;
            let ots = s.kind == cctv_core::config::TimestampKind::OpenTimestamps;
            Ok(Proof {
                service_id: s.id.clone(),
                kind: s.kind,
                status: if ots {
                    StampStatus::Pending
                } else {
                    StampStatus::Confirmed
                },
                time: (!ots).then(Utc::now),
                bitcoin_block: None,
                data: sha256.to_vec(),
                bitcoin_header: None,
            })
        })
    }
    fn upgrade<'a>(
        &'a self,
        _: &'a TimestampService,
        p: &'a Proof,
    ) -> BoxFuture<'a, Result<Option<Proof>, Reason>> {
        Box::pin(async move {
            self.answer()?;
            Ok(Some(Proof {
                status: StampStatus::Confirmed,
                time: Some(Utc::now()),
                bitcoin_block: Some(900_000),
                ..p.clone()
            }))
        })
    }
    fn verify(&self, p: &Proof, sha256: &[u8; 32], _: &TimestampService) -> Verdict {
        let valid = p.data == sha256 && p.status == StampStatus::Confirmed;
        let reason = match p.status {
            _ if valid => None,
            StampStatus::Pending => Some(Reason::PendingAttestation {
                calendar: p.service_id.clone(),
            }),
            _ => Some(Reason::DigestMismatch),
        };
        Verdict {
            valid,
            status: p.status,
            time: p.time,
            bitcoin_block: p.bitcoin_block,
            reason,
            signer: None,
            root: None,
        }
    }
    fn min_interval(&self, _: &TimestampService) -> StdDuration {
        StdDuration::from_millis(50)
    }
}

pub fn real() -> anyhow::Result<Arc<dyn Attest>> {
    Ok(Arc::new(cctv_attest::Client::new()?))
}

pub fn stamp_view(s: &Stamp) -> serde_json::Value {
    let time: Option<DateTime<Utc>> = s.time;
    json!({
        "service_id": s.service.id,
        "name": s.service.name,
        "kind": s.service.kind,
        "status": s.state.as_str(),
        "time": time.map(rfc3339),
        "bitcoin_block": s.bitcoin_block,
        "error": s.error,
    })
}

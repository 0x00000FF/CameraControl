//! Keeps the timeline: motion, outages and preview pictures.
use super::picture::{PREVIEW_WIDTH, frame_jpeg};
use crate::App;
use cctv_store::{
    Error, MotionReason, MotionSpan, OutageKind, PREVIEW_SECONDS, Span, StorageState,
};
use chrono::{DateTime, Duration, Utc};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    time::Duration as StdDuration,
};
use tokio::time::{MissedTickBehavior, interval, timeout};

/// Shorter interruptions, as when settings are applied, are no outage.
const MIN_OUTAGE: Duration = Duration::seconds(4);
/// How far apart heartbeats may be before the server counts as having been down.
const MAX_SILENCE: Duration = Duration::seconds(30);
const SAVE_EVERY: Duration = Duration::seconds(10);
const MAX_UNSAVED: usize = 20_000;

/// Spans not in the database yet, by start.
#[derive(Default)]
struct Unsaved {
    motion: BTreeMap<DateTime<Utc>, MotionSpan>,
    outages: HashMap<(OutageKind, DateTime<Utc>), Span>,
}

impl Unsaved {
    async fn save(&mut self, app: &App) -> Result<(), Error> {
        while let Some(m) = self.motion.first_entry() {
            app.store.put_motion(m.get()).await?;
            m.remove();
        }
        for ((kind, start), s) in self.outages.clone() {
            app.store.put_outage(kind, &s).await?;
            self.outages.remove(&(kind, start));
        }
        Ok(())
    }
}

/// Runs until shutdown, then saves what is open.
pub async fn run(app: App) {
    let began = Utc::now();
    let mut unsaved = Unsaved::default();
    let mut motion: Option<MotionSpan> = None;
    let mut offline_since: Option<DateTime<Utc>> = None;
    let mut beaten = false;
    let mut last_save = began - SAVE_EVERY;
    let mut changes = app.hub.motion.subscribe();
    let mut tick = interval(StdDuration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        let stop = tokio::select! {
            _ = tick.tick() => false,
            _ = changes.changed() => false,
            () = app.stop.cancelled() => true,
        };
        let now = Utc::now();
        let state = changes.borrow_and_update().clone();
        let mut ended = false;
        let reason = match (state.active, state.person) {
            (true, _) => Some(MotionReason::Motion),
            (false, true) => Some(MotionReason::Person),
            _ => None,
        };
        if let Some(mut m) = motion.take_if(|m| Some(m.reason) != reason) {
            m.ended_at = now;
            unsaved.motion.insert(m.started_at, m);
            ended = true;
        }
        if let Some(reason) = reason {
            let m = motion.get_or_insert(MotionSpan {
                started_at: now,
                ended_at: now,
                peak: 0.0,
                reason,
            });
            m.ended_at = now;
            m.peak = m.peak.max(state.score);
        }

        let down = app.is_configured() && !app.hub.stats.borrow().online;
        match (down, offline_since) {
            // At start the camera has not been seen since the server went down.
            (true, None) => {
                offline_since = Some(if now - began < Duration::seconds(3) {
                    began
                } else {
                    now
                })
            }
            (false, Some(since)) => {
                if now - since >= MIN_OUTAGE {
                    unsaved.outages.insert(
                        (OutageKind::Camera, since),
                        Span {
                            started_at: since,
                            ended_at: now,
                        },
                    );
                }
                offline_since = None;
                ended = true;
            }
            _ => {}
        }

        if !(ended || stop || now - last_save >= SAVE_EVERY) {
            continue;
        }
        last_save = now;
        if let Some(m) = &motion {
            unsaved.motion.insert(m.started_at, m.clone());
        }
        if let Some(since) = offline_since.filter(|s| now - *s >= MIN_OUTAGE) {
            unsaved.outages.insert(
                (OutageKind::Camera, since),
                Span {
                    started_at: since,
                    ended_at: now,
                },
            );
        }
        while unsaved.motion.len() > MAX_UNSAVED {
            unsaved.motion.pop_first();
        }
        let saved = async {
            if app.is_configured() {
                let last = app.store.heartbeat(now).await?;
                if !beaten && let Some(last) = last.filter(|l| began - *l > MAX_SILENCE) {
                    unsaved.outages.insert(
                        (OutageKind::Server, last),
                        Span {
                            started_at: last,
                            ended_at: began,
                        },
                    );
                }
                beaten = true;
            }
            unsaved.save(&app).await
        };
        if let Ok(Err(e)) = timeout(StdDuration::from_secs(10), saved).await {
            tracing::debug!("timeline not saved yet: {e}");
        }
        if stop {
            return;
        }
    }
}

/// A preview every ten seconds of recorded time. The last few are kept in
/// memory while idle, so that the pre-roll gets one as well.
pub async fn previews(app: App) {
    let mut recent: VecDeque<(DateTime<Utc>, Vec<u8>)> = VecDeque::new();
    let mut last_made = DateTime::<Utc>::MIN_UTC;
    let mut last_kept = DateTime::<Utc>::MIN_UTC;
    let mut tick = interval(StdDuration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let step = Duration::seconds(PREVIEW_SECONDS);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            () = app.stop.cancelled() => return,
        }
        let recording = app.hub.stats.borrow().recording;
        let pre_roll = Duration::seconds(app.settings.load().0.recording.pre_roll_seconds.into());
        let now = Utc::now();
        // Often enough that one always falls into the pre-roll.
        let every = if recording {
            step
        } else {
            step.min(pre_roll.max(Duration::seconds(2)) / 2)
        };
        if now - last_made >= every || (recording && now - last_kept >= step) {
            let frame = app.hub.frames.borrow().clone();
            let Some(f) = frame.filter(|f| f.captured_at > last_made) else {
                continue;
            };
            let at = f.captured_at;
            let made = tokio::task::spawn_blocking(move || frame_jpeg(&f, PREVIEW_WIDTH, 70)).await;
            match made {
                Ok(Ok(jpeg)) => recent.push_back((at, jpeg)),
                Ok(Err(e)) => tracing::warn!("no preview: {e:#}"),
                Err(e) => tracing::error!("no preview: {e}"),
            }
            last_made = at;
        }
        if recording {
            for (at, jpeg) in recent.drain(..) {
                if at - last_kept < step {
                    continue;
                }
                match app.store.put_preview(at, jpeg).await {
                    Ok(()) => last_kept = at,
                    Err(e) => tracing::warn!("preview not stored: {e:#}"),
                }
            }
        } else {
            while recent.front().is_some_and(|r| now - r.0 > pre_roll) {
                recent.pop_front();
            }
        }
    }
}

/// Expiry, retention and reconciliation.
pub async fn upkeep(app: App) {
    let mut tick = interval(StdDuration::from_secs(60));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // At start, and again for files that were still open then.
    let mut reconcile_at = Utc::now();
    let mut was_ready = false;
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            () = app.reconcile.notified() => reconcile_at = Utc::now(),
            () = app.stop.cancelled() => return,
        }
        // A disk that comes back may bring files the index does not know.
        let ready = matches!(app.store.storage_state().await, Ok(StorageState::Ready));
        if ready && !was_ready {
            reconcile_at = Utc::now();
        }
        was_ready = ready;
        if ready && Utc::now() >= reconcile_at {
            match app.store.reconcile_recordings().await {
                Ok(()) => {
                    reconcile_at = Utc::now() + Duration::hours(6);
                    app.hash.notify_one();
                }
                Err(e) => tracing::warn!("recordings not reconciled: {e:#}"),
            }
        }
        if let Err(e) = app.store.maintain(Utc::now()).await {
            tracing::warn!("upkeep incomplete: {e:#}");
        }
    }
}

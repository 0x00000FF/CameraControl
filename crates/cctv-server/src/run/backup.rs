//! Daily copies of the database.
use crate::{
    App,
    error::{ApiError, Problem, codes},
};
use cctv_store::{Backup, Error};
use chrono::{DateTime, Duration, Utc};
use std::{
    sync::{Mutex, MutexGuard},
    time::Duration as StdDuration,
};
use tokio::time::sleep;

/// Not to come up against the start of everything else.
const FIRST: StdDuration = StdDuration::from_secs(60);
const RETRY: StdDuration = StdDuration::from_secs(3600);

#[derive(Default, Clone)]
pub struct State {
    pub last_at: Option<DateTime<Utc>>,
    pub error: Option<Problem>,
}

#[derive(Default)]
pub struct Backups(Mutex<State>);
impl Backups {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn get(&self) -> State {
        self.state().clone()
    }
}

pub async fn make(app: &App) -> Result<Backup, ApiError> {
    let made = app.store.backup().await;
    let mut s = app.backups.state();
    match made {
        Ok(b) => {
            *s = State {
                last_at: Some(b.at),
                error: None,
            };
            Ok(b)
        }
        Err(e) => {
            let e = match e {
                Error::Internal(e) => ApiError::detail(codes::BACKUP_FAILED, e),
                e => e.into(),
            };
            tracing::error!("no backup of the database: {}", e.problem());
            s.error = Some(e.problem().clone());
            Err(e)
        }
    }
}

pub async fn run(app: App) {
    let mut wait = FIRST;
    loop {
        tokio::select! {
            () = sleep(wait) => {}
            () = app.stop.cancelled() => return,
        }
        wait = RETRY;
        // Without a storage directory there is nowhere to put it; the status
        // says so already.
        let Ok(all) = app.store.backups().await else {
            continue;
        };
        let newest = all.iter().find(|b| b.ok).map(|b| b.at);
        app.backups.state().last_at = newest;
        let due = newest.map_or(Duration::zero(), |t| Duration::days(1) - (Utc::now() - t));
        if due <= Duration::zero() {
            // Not cut short by the shutdown: the program ends with it.
            let _ = make(&app).await;
        } else {
            wait = RETRY.min(due.to_std().unwrap_or(RETRY));
        }
    }
}

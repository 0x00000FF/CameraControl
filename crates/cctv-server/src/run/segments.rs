//! Indexes finished recordings. While the database is away they wait here; if
//! that lasts too long, reconciliation finds them on disk.
use crate::App;
use cctv_core::SegmentClosed;
use cctv_store::Error;
use std::{collections::VecDeque, time::Duration};
use tokio::{sync::mpsc, time::sleep};

const MAX_WAITING: usize = 2000;
const RETRY: Duration = Duration::from_secs(3);

/// Runs until every sender is gone.
pub async fn run(app: App, mut rx: mpsc::Receiver<SegmentClosed>) {
    let mut waiting: VecDeque<SegmentClosed> = VecDeque::new();
    loop {
        let next = tokio::select! {
            s = rx.recv() => match s {
                Some(s) => Some(s),
                None => break,
            },
            () = sleep(RETRY), if !waiting.is_empty() => None,
        };
        waiting.extend(next);
        if waiting.len() > MAX_WAITING {
            waiting.pop_front();
            app.reconcile.notify_one();
        }
        flush(&app, &mut waiting).await;
    }
    flush(&app, &mut waiting).await;
}

async fn flush(app: &App, waiting: &mut VecDeque<SegmentClosed>) {
    while let Some(s) = waiting.front() {
        match tokio::time::timeout(Duration::from_secs(10), app.store.index_segment(s)).await {
            Ok(Ok(())) => app.hash.notify_one(),
            Ok(Err(Error::Unavailable(_))) | Err(_) => return,
            Ok(Err(e)) => {
                tracing::error!(path = %s.path.display(), "recording not indexed: {e:#}");
                app.reconcile.notify_one();
            }
        }
        waiting.pop_front();
    }
}

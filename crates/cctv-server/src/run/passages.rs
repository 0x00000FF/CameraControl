//! Takes what vision reports: boxes go to viewers and the track store,
//! passages into the log. While that is impossible, passages wait.
use crate::{App, api::view};
use cctv_core::{Passage, TrackUpdate, VisionEvent};
use cctv_store::Error;
use serde_json::{Value, json};
use std::{collections::VecDeque, sync::Arc, time::Duration};
use tokio::{sync::mpsc, time::sleep};

/// With pictures each takes some 0.4 MB of memory.
const MAX_WAITING: usize = 250;
const RETRY: Duration = Duration::from_secs(3);

pub type Job = (i64, Arc<Passage>);

/// One run of vision, whose track ids are unique within `run`.
pub async fn listen(app: App, run: i64, mut rx: mpsc::Receiver<VisionEvent>) {
    while let Some(e) = rx.recv().await {
        match e {
            VisionEvent::Tracks(u) => {
                let age = (chrono::Utc::now() - u.captured_at).num_milliseconds();
                app.hub.saw_analysis(age.clamp(0, 60_000) as f32);
                app.tracks.add(run, &u);
                app.hub.publish(tracks_message(&app, &u));
            }
            VisionEvent::Following(seq) => {
                app.hub.followed.send_replace(seq);
            }
            VisionEvent::Passage(p) => {
                let _ = app.passages.send((run, Arc::from(p)));
            }
        }
    }
}

fn tracks_message(app: &App, u: &TrackUpdate) -> String {
    let tracks: Vec<Value> = u
        .tracks
        .iter()
        .map(|t| {
            let mut v = json!(t);
            let p = t.person_id.and_then(|id| app.store.label(id));
            v["name"] = json!(p.as_ref().and_then(|p| p.name.as_ref()));
            v["temp_no"] = json!(p.as_ref().and_then(|p| p.temp_no));
            v["registered"] = p.as_ref().is_some_and(|p| p.registered).into();
            v["color"] = json!(p.as_ref().and_then(|p| p.color.as_ref()));
            v
        })
        .collect();
    json!({"type": "tracks", "captured_at": crate::util::rfc3339(u.captured_at), "tracks": tracks})
        .to_string()
}

/// Runs until every sender is gone.
pub async fn run(app: App, mut rx: mpsc::UnboundedReceiver<Job>) {
    let mut waiting: VecDeque<(Job, u32)> = VecDeque::new();
    loop {
        let next = tokio::select! {
            j = rx.recv() => match j {
                Some(j) => Some((j, 0)),
                None => break,
            },
            () = sleep(RETRY), if !waiting.is_empty() => None,
        };
        waiting.extend(next);
        if waiting.len() > MAX_WAITING
            && let Some(((_, p), _)) = waiting.pop_front()
        {
            tracing::error!(at = %p.started_at, "too many passages wait for the database; one is lost");
        }
        flush(&app, &mut waiting).await;
    }
    flush(&app, &mut waiting).await;
}

async fn flush(app: &App, waiting: &mut VecDeque<(Job, u32)>) {
    while let Some(((run, p), tries)) = waiting.front_mut() {
        let stored = tokio::time::timeout(
            Duration::from_secs(30),
            app.store.insert_passage(*run, p.clone()),
        )
        .await;
        match stored {
            Ok(Ok(row)) => {
                app.tracks.passage_stored(*run, p);
                app.hub.publish(
                    json!({"type": "passage", "passage": view::passage(&row)}).to_string(),
                );
            }
            Ok(Err(e @ (Error::Unavailable(_) | Error::StorageUnavailable(_)))) => {
                tracing::warn!("a passage has to wait: {e}");
                return;
            }
            Err(_) => return,
            // Most likely it will fail again, but do not lose it to a fluke.
            Ok(Err(e)) => {
                *tries += 1;
                tracing::error!(at = %p.started_at, tries, "passage not stored: {e:#}");
                if *tries < 3 {
                    return;
                }
            }
        }
        waiting.pop_front();
    }
}

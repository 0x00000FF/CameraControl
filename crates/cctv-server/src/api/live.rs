use crate::{
    App,
    auth::User,
    error::{ApiError, ApiResult, codes},
    run::{
        live::{Item, Joined},
        picture::frame_jpeg,
    },
};
use axum::{
    extract::{
        State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket},
    },
    response::Response,
};
use chrono::Utc;
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use serde_json::json;
use std::{
    future::Future,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    sync::broadcast::error::RecvError,
    time::{interval, sleep, timeout},
};

/// A viewer that takes nothing for this long is gone.
const SEND_WITHIN: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(20);
const SILENCE: Duration = Duration::from_secs(65);
/// Sessions also end by `reset-auth`, which runs outside this process.
const CHECK_SESSION_EVERY: Duration = Duration::from_secs(20);

const RESTART: u16 = 1012;
const TRY_LATER: u16 = 1013;
const POLICY: u16 = 1008;
const GOING_AWAY: u16 = 1001;

type Sink = SplitSink<WebSocket, Message>;

async fn send(out: &mut Sink, m: Message) -> bool {
    matches!(timeout(SEND_WITHIN, out.send(m)).await, Ok(Ok(())))
}

async fn close(out: &mut Sink, code: u16, reason: &'static str) {
    let _ = timeout(
        Duration::from_secs(2),
        out.send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        }))),
    )
    .await;
}

/// Runs `f` until it ends by itself (with a close code), the viewer leaves,
/// the session ends or the server stops.
async fn guarded<F, Fut>(app: App, user: User, ws: WebSocket, f: F)
where
    F: FnOnce(Outlet) -> Fut,
    Fut: Future<Output = (Outlet, Option<(u16, &'static str)>)>,
{
    // Before the first check, or the session's end could be missed between.
    let ended = app.auth.socket(user.session);
    let (out, incoming) = ws.split();
    let check = async {
        let mut tick = interval(CHECK_SESSION_EVERY);
        loop {
            tick.tick().await;
            let gone = matches!(app.store.session(user.session).await, Ok(None));
            if gone || Utc::now() >= user.expires_at {
                return;
            }
        }
    };
    let out = Arc::new(tokio::sync::Mutex::new(out));
    let mine = out.clone();
    let why = tokio::select! {
        (_, why) = f(Outlet(out)) => why,
        () = listen(incoming) => None,
        () = ended.cancelled() => Some((POLICY, "session ended")),
        () = check => Some((POLICY, "session ended")),
        () = app.stop.cancelled() => Some((GOING_AWAY, "server stops")),
    };
    if let Some((code, reason)) = why {
        close(&mut *mine.lock().await, code, reason).await;
    }
}

struct Outlet(Arc<tokio::sync::Mutex<Sink>>);
impl Outlet {
    async fn send(&self, m: Message) -> bool {
        send(&mut *self.0.lock().await, m).await
    }
}

/// Returns when the viewer closes, breaks off or falls silent. Browsers
/// answer pings by themselves.
async fn listen(mut incoming: SplitStream<WebSocket>) {
    while let Ok(Some(Ok(m))) = timeout(SILENCE, incoming.next()).await {
        if matches!(m, Message::Close(_)) {
            break;
        }
    }
}

fn upgrade<F, Fut>(app: App, user: User, ws: WebSocketUpgrade, f: F) -> ApiResult
where
    F: FnOnce(App, Outlet) -> Fut + Send + 'static,
    Fut: Future<Output = (Outlet, Option<(u16, &'static str)>)> + Send + 'static,
{
    let place = app
        .sockets
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::from(codes::BUSY))?;
    // Nothing is expected from viewers.
    Ok(ws.max_message_size(4096).on_upgrade(async move |ws| {
        let a = app.clone();
        guarded(app, user, ws, |out| f(a, out)).await;
        drop(place);
    }))
}

pub async fn video(State(app): State<App>, user: User, ws: WebSocketUpgrade) -> ApiResult {
    upgrade(app, user, ws, async |app, out| {
        let why = stream_video(&app, &out).await;
        (out, why)
    })
}

/// None when the viewer is gone.
async fn stream_video(app: &App, out: &Outlet) -> Option<(u16, &'static str)> {
    let mut ready = app.hub.live.is_ready();
    let _ = timeout(Duration::from_secs(15), ready.wait_for(|r| *r)).await;
    let Some(Joined {
        header,
        gop,
        mut rest,
    }) = app.hub.live.join()
    else {
        return Some((TRY_LATER, "no video"));
    };
    let hello = [
        Message::text(json!({"codec": header.codec}).to_string()),
        Message::Binary(header.init.clone()),
    ];
    for m in hello
        .into_iter()
        .chain(gop.into_iter().map(|c| Message::Binary(c.data)))
    {
        if !out.send(m).await {
            return None;
        }
    }
    let mut need_key = false;
    let mut ping = interval(PING_EVERY);
    loop {
        let item = tokio::select! {
            i = rest.recv() => i,
            _ = ping.tick() => {
                if !out.send(Message::Ping(Default::default())).await {
                    return None;
                }
                continue;
            }
        };
        match item {
            Ok(Item::Chunk(c)) => {
                need_key &= !c.keyframe;
                if !need_key && !out.send(Message::Binary(c.data)).await {
                    return None;
                }
            }
            Ok(Item::End) | Err(RecvError::Closed) => return Some((RESTART, "encoder restarted")),
            // Too slow. Go on with the newest: what is still waiting in the
            // channel is seconds old. The end may be among what was lost.
            Err(RecvError::Lagged(_)) => {
                let Some(j) = app
                    .hub
                    .live
                    .join()
                    .filter(|j| Arc::ptr_eq(&j.header, &header))
                else {
                    return Some((RESTART, "encoder restarted"));
                };
                rest = j.rest;
                need_key = true;
            }
        }
    }
}

pub async fn events(State(app): State<App>, user: User, ws: WebSocketUpgrade) -> ApiResult {
    upgrade(app, user, ws, async |app, out| {
        stream_events(&app, &out).await;
        (out, None)
    })
}

async fn stream_events(app: &App, out: &Outlet) {
    let mut events = app.hub.events.subscribe();
    if !out
        .send(Message::text(super::status::message(app).await))
        .await
        || !out.send(Message::text(motion(app))).await
    {
        return;
    }
    let mut ping = interval(PING_EVERY);
    loop {
        let m = tokio::select! {
            e = events.recv() => match e {
                Ok(e) => Message::text(e.as_ref()),
                // Boxes and status are soon followed by newer ones.
                Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return,
            },
            _ = ping.tick() => Message::Ping(Default::default()),
        };
        if !out.send(m).await {
            return;
        }
    }
}

fn motion(app: &App) -> String {
    let mut v = json!(*app.hub.motion.borrow());
    v["type"] = "motion".into();
    v.to_string()
}

/// On change, at most five times a second.
pub async fn broadcast_motion(app: App) {
    let mut m = app.hub.motion.subscribe();
    let mut last = String::new();
    while m.changed().await.is_ok() {
        m.mark_unchanged();
        let now = motion(&app);
        if now != last {
            app.hub.publish(now.clone());
            last = now;
        }
        sleep(Duration::from_millis(200)).await;
    }
}

pub async fn snapshot(State(app): State<App>, _: User) -> ApiResult<Response> {
    let frame = app.hub.frames.borrow().clone().ok_or(codes::NO_VIDEO)?;
    let _permit = app.pictures.acquire().await.map_err(ApiError::internal)?;
    let began = Instant::now();
    let jpeg = tokio::task::spawn_blocking(move || frame_jpeg(&frame, u32::MAX, 88))
        .await
        .map_err(ApiError::internal)?;
    tracing::debug!(ms = began.elapsed().as_millis() as u64, "snapshot");
    Ok(super::jpeg(jpeg.map_err(ApiError::internal)?))
}

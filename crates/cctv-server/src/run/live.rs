//! Fan-out of the live video. The current GOP is kept, so that a new viewer
//! starts at once instead of waiting for the next keyframe.
use super::codec::codec_string;
use bytes::Bytes;
use cctv_core::{LiveChunk, LiveFeed};
use std::sync::{Arc, Mutex};
use tokio::sync::{broadcast, watch};

/// Chunks a viewer may fall behind, some five seconds.
const BACKLOG: usize = 160;
/// A GOP beyond this is not worth caching.
const MAX_GOP_BYTES: usize = 32 << 20;

#[derive(Clone)]
pub enum Item {
    Chunk(LiveChunk),
    /// The encoder is gone; what comes next needs another init segment.
    End,
}

#[derive(Clone)]
pub struct Header {
    pub codec: String,
    pub init: Bytes,
}

struct State {
    header: Option<Arc<Header>>,
    gop: Vec<LiveChunk>,
    gop_bytes: usize,
}

pub struct LiveHub {
    state: Mutex<State>,
    out: broadcast::Sender<Item>,
    /// Whether there is anything to join.
    ready: watch::Sender<bool>,
}

pub struct Joined {
    pub header: Arc<Header>,
    pub gop: Vec<LiveChunk>,
    pub rest: broadcast::Receiver<Item>,
}

impl Default for LiveHub {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                header: None,
                gop: vec![],
                gop_bytes: 0,
            }),
            out: broadcast::channel(BACKLOG).0,
            ready: watch::channel(false).0,
        }
    }
}

impl LiveHub {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_ready(&self) -> watch::Receiver<bool> {
        self.ready.subscribe()
    }

    /// Cached GOP and all that follows it, without gap or repetition.
    pub fn join(&self) -> Option<Joined> {
        let s = self.state();
        let header = s.header.clone()?;
        Some(Joined {
            header,
            gop: s.gop.clone(),
            rest: self.out.subscribe(),
        })
    }

    pub fn reset(&self, init: Option<Bytes>) {
        let header = init.and_then(|init| match codec_string(&init) {
            Some(codec) => Some(Arc::new(Header { codec, init })),
            None => {
                tracing::error!("live video has an unknown codec");
                None
            }
        });
        let mut s = self.state();
        if s.header.is_some() {
            let _ = self.out.send(Item::End);
        }
        self.ready.send_replace(header.is_some());
        *s = State {
            header,
            gop: vec![],
            gop_bytes: 0,
        };
    }

    fn push(&self, c: LiveChunk) {
        let mut s = self.state();
        if c.keyframe {
            s.gop.clear();
            s.gop_bytes = 0;
        }
        // Without its keyframe a GOP is of no use to anyone joining.
        if c.keyframe || !s.gop.is_empty() {
            s.gop_bytes += c.data.len();
            s.gop.push(c.clone());
            if s.gop_bytes > MAX_GOP_BYTES {
                s.gop = vec![];
            }
        }
        let _ = self.out.send(Item::Chunk(c));
    }

    /// Runs until the feed ends.
    pub async fn follow(&self, mut feed: LiveFeed) {
        let mut chunks = feed.chunks.subscribe();
        let first = feed.init.borrow_and_update().clone();
        self.reset(first);
        // Also after a restart: chunks from before it may still arrive.
        let mut need_key = true;
        loop {
            tokio::select! {
                biased;
                changed = feed.init.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    chunks = feed.chunks.subscribe();
                    need_key = true;
                    let init = feed.init.borrow_and_update().clone();
                    self.reset(init);
                }
                c = chunks.recv() => match c {
                    Ok(c) if need_key && !c.keyframe => {}
                    Ok(c) => {
                        need_key = false;
                        self.push(c);
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(chunks = n, "live fan-out fell behind");
                        need_key = true;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
        self.reset(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(n: u8, keyframe: bool) -> LiveChunk {
        LiveChunk {
            keyframe,
            data: Bytes::from(vec![n]),
        }
    }

    #[tokio::test]
    async fn joins_at_the_last_keyframe_without_a_seam() {
        let h = LiveHub::default();
        h.state().header = Some(Arc::new(Header {
            codec: "x".into(),
            init: Bytes::new(),
        }));
        h.push(chunk(0, false));
        for n in 1..=5 {
            h.push(chunk(n, n == 1 || n == 4));
        }
        let mut j = h.join().unwrap();
        h.push(chunk(6, false));
        let mut got: Vec<u8> = j.gop.iter().map(|c| c.data[0]).collect();
        while let Ok(Item::Chunk(c)) = j.rest.try_recv() {
            got.push(c.data[0]);
        }
        assert_eq!(got, [4, 5, 6]);
        h.reset(None);
        assert!(matches!(j.rest.try_recv(), Ok(Item::End)));
        assert!(h.join().is_none());
    }
}

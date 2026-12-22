# Architecture

Everything runs on one host:

```
browser → [tailscale serve, HTTPS] → HAProxy ┬ /api, WebSockets → cctv-server (Rust API, owns the camera) → PostgreSQL
                                              └ everything else  → web (Next.js frontend server)
```

Rust serves no pages; Next.js proxies no API. One camera, everything local. No image or biometric leaves the host.

```
V4L2 MJPEG 1080p30
  └ capture thread: decode → NV12 → burn timestamp → motion
      ├ every frame → ffmpeg child (h264_vaapi, fallback libx264), encoded ONCE
      │     ├ recorder: MP4 segments, max 60 s, crash safe → <data_dir>/recordings/YYYY/MM/DD/
      │     └ fMP4 on stdout → LiveFeed → WebSocket viewers
      └ latest frame (watch) → vision thread, only while motion is active or tracks are alive
            person + face detection → tracker → SFace embedding → gallery match
            └ VisionEvent → server → PostgreSQL + WebSocket
```

Recording is by motion unless `recording.mode = "continuous"`. The encoder always runs, for live view and pre-roll: the last `pre_roll_seconds` of encoded GOPs stay in memory, are written first when motion starts, and recording ends `post_roll_seconds` after motion stops. Overlapping motion extends the recording. Nothing is written to disk while idle, previews included.

| Crate | Public surface |
|---|---|
| `cctv-core` | Types and config. The contract; change only by agreement. |
| `cctv-capture` | `start(&Config, mpsc::Sender<SegmentClosed>, CancellationToken) -> Result<CaptureHandle>`; handle has `frames: watch::Receiver<Option<Arc<Frame>>>`, `motion: watch::Receiver<MotionState>`, `live: LiveFeed`, `stats: watch::Receiver<CaptureStats>`, `async fn join(self)` |
| `cctv-vision` | `Engine::new(&Config) -> Result<Engine>`; `engine.analyze_image(&[u8]) -> Result<Vec<FaceSample>>` for enrolment; `start(Arc<Engine>, &Config, frames, motion, Gallery, mpsc::Sender<VisionEvent>, CancellationToken) -> JoinHandle<()>` |
| `cctv-store` | `Store::open(&Config)`: PostgreSQL, embedding encryption, segment index, retention, gallery |
| `cctv-server` | Binary `cctv-server`: HTTP/WS API (docs/API.md), auth, wiring. API only |

Rules
- Never block capture. A slow consumer loses frames; recording takes priority over vision and live view.
- The camera, encoder and vision each recover on their own (unplug, crash) with backoff.
- Store times in UTC milliseconds; show them in `camera.timezone`.
- No path to data, models or keys is hardcoded. They come from the config file only.
- Entry vs exit: a track first seen in the door area and leaving it is `in`; the reverse is `out`; otherwise `unknown`.
- Passwords: Argon2id. TOTP secrets are encrypted with the same key file as embeddings; recovery codes are stored hashed. A lost second factor is reset only on the host (`cctv-server --config <file> reset-auth <user>`).
- The burned-in timestamp is evidence: on every recorded frame, from the capture clock, never missing. If it cannot be drawn, that is an error, not a silent skip.
- A passage without a usable face is still logged.
- Unregistered faces are grouped as temporary people ("미등록 #n") and their embeddings erased after `unknown_face_ttl_hours`. Registering one requires recording consent.
- Recording survives a database outage: segments are indexed afterwards from disk, passages are queued and retried.

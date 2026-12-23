# Architecture

Everything runs on one host:

```
browser → HTTPS :443 → HAProxy ┬ /api, WebSockets → cctv-server (Rust API, owns the camera) → PostgreSQL
                                              └ everything else  → web (Next.js frontend server)
```

Rust serves no pages; Next.js proxies no API.

HAProxy terminates TLS itself on port 443 (HTTP/2) and redirects port 80 to it; nothing else listens beyond loopback. Which networks reach port 443 is the host firewall's business. Certificate sources: Tailscale (`tailscale cert` for the machine's ts.net name, through the local tailscaled, renewed automatically), files supplied by the administrator, or a self-signed certificate as the last resort. A renewed certificate is loaded without dropping connections. One camera, everything local. No image or biometric leaves the host.

```
V4L2 MJPEG 1080p30
  └ capture thread: decode → NV12 → burn timestamp → motion
      ├ every frame → ffmpeg child (h264_vaapi, fallback libx264), encoded ONCE
      │     ├ recorder: MP4 segments, max 60 s, crash safe → <data_dir>/recordings/YYYY/MM/DD/
      │     └ fMP4 on stdout → LiveFeed → WebSocket viewers
      └ latest frame (watch) → vision thread, only while motion is active or tracks are alive
            person + face detection → tracker → SFace embedding → gallery match
            └ VisionEvent → server → PostgreSQL + WebSocket
                └ Following(frame) → hub → capture: keep recording
```

Recording is by motion unless `recording.mode = "continuous"`. The encoder always runs, for live view and pre-roll: the last `pre_roll_seconds` of encoded GOPs stay in memory, are written first when motion starts, and recording ends `post_roll_seconds` after motion stops. Overlapping motion extends the recording. Nothing is written to disk while idle, previews included.

Somebody in view is recorded even without motion: for every frame with a fresh detection of a person who would be logged, vision reports the frame's number, and capture treats the next 1.5 s from that frame like motion (vision looks twice a second at people who stand still). The report travels over a channel that keeps only the latest value, so capture never waits for it. If vision stalls or crashes, or a track is lost, no new number comes and recording ends after `post_roll_seconds`. A "person" around whom nothing has moved for 10 minutes is taken for an object and no longer holds the recording. The timeline shows such time with the reason `person`. Limits: vision only wakes on motion, and it does not see people who are only a few dozen pixels tall.

| Crate | Public surface |
|---|---|
| `cctv-core` | Types and config. The contract; change only by agreement. |
| `cctv-capture` | `start(&Config, mpsc::Sender<SegmentClosed>, CancellationToken) -> Result<CaptureHandle>`; handle has `frames: watch::Receiver<Option<Arc<Frame>>>`, `motion: watch::Receiver<MotionState>`, `live: LiveFeed`, `stats: watch::Receiver<CaptureStats>`, `async fn join(self)`. Also `list_cameras() -> Vec<CameraInfo>` (device by-id path, name, formats with sizes and rates), `controls(&Path) -> Result<Vec<CameraControl>>` and `set_controls(&Path, &BTreeMap<String,i64>)`, usable while capturing, and `probe_encoders(&BootConfig) -> Vec<EncoderInfo>` (kind, codec, available, reason), serialisable as in docs/API.md |
| `cctv-vision` | `Engine::new(&Config) -> Result<Engine>`; `engine.analyze_image(&[u8]) -> Result<Vec<FaceSample>>` for enrolment; `start(Arc<Engine>, &Config, frames, motion, Gallery, mpsc::Sender<VisionEvent>, CancellationToken) -> JoinHandle<()>` |
| `cctv-attest` | `hash_file(&Path) -> Result<[u8; 32]>` (SHA-256, blocking); `presets() -> Vec<TimestampService>`; `Client::stamp(&TimestampService, sha256) -> Result<Proof>`; `Client::upgrade(&TimestampService, &Proof) -> Result<Option<Proof>>`; `verify(&Proof, sha256, &TimestampService) -> Verdict`; `bundle(...)` for the proof ZIP |
| `cctv-store` | `Store::open(&Config)`: PostgreSQL, embedding encryption, segment index, retention, gallery |
| `cctv-server` | Binary `cctv-server`: HTTP/WS API (docs/API.md), auth, wiring. API only |

Rules
- Never block capture. A slow consumer loses frames; recording takes priority over vision and live view.
- The camera, encoder and vision each recover on their own (unplug, crash) with backoff.
- Store times in UTC milliseconds; show them in `camera.timezone`.
- The config file (`BootConfig`) holds only what is needed to start: database, key file, model directory, allowed storage roots, listen address. No environment variables beyond that.
- Camera, storage directory, video format, recording, motion and recognition are `Settings`: stored in PostgreSQL, edited in the admin screen, applied without restarting the server. No path is hardcoded. Until a camera and a storage directory are chosen the server runs in setup state and captures nothing.
- A settings change restarts only the parts it affects, by cancelling them and starting them with a newly assembled `Config`; the open recording is finalised first.
- Each storage directory gets a marker file with an id known to the database. A missing marker means the disk is not mounted: do not write there. After moving to a new directory, older footage stays where it is, indexed, playable and under retention.
- Entry vs exit: a track first seen in the door area and leaving it is `in`; the reverse is `out`; otherwise `unknown`. Who is only seen passing by outside, through the open door, is followed but not logged.
- Passwords: Argon2id. TOTP secrets are encrypted with the same key file as embeddings; recovery codes are stored hashed. A lost second factor is reset only on the host (`cctv-server --config <file> reset-auth <user>`).
- The burned-in timestamp is evidence: on every recorded frame, from the capture clock, never missing. If it cannot be drawn, that is an error, not a silent skip.
- A passage without a usable face is still logged.
- Unregistered faces are grouped as temporary people (numbered, `temp_no`; a new one only from a face of quality 0.8 or more, because a blurred or badly lit face resembles nobody) and their embeddings erased after `unknown_face_ttl_hours`. Registering one requires recording consent.
- Every recording is hashed as soon as its file is final: SHA-256 of the file itself. Outside services stamp that same digest, which `openssl ts` and `ots` can check without this software.
- Logins of timestamp services (`TimestampService.auth`: HTTP Basic or a TLS client certificate) are write-only: the API, the audit log and `Debug` never show a password or key, and a stored one is never used for another server than the one it was entered for. They are kept in the settings row only, not with the stamps. They are **not encrypted** there, unlike face data, because settings are read before the key file is, also by the installer when it takes over a database. So whoever can read the database or its backups can read them. Meant for contracted authorities, e.g. in Korea; untested against those, since they need a contract.
- Timestamping is optional and off by default. It runs from a persistent queue with retry and backoff, spaced out per service, and never delays recording. Only the digest leaves the host. Digests and proofs are kept after the footage expires, for exported copies.
- The data directory alone is enough to move house: besides the footage it holds the marker file and `backup/`, a `pg_dump` made daily and before migrations, verified after writing, last 7 kept, 0600. Encrypted columns stay encrypted in it. The key is never stored there; the administrator keeps it as the **recovery key**, the same 256 bits as text with a checksum.
- Recording survives a database outage: segments are indexed afterwards from disk, passages are queued and retried.

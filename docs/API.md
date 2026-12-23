# HTTP API

Served by Rust, reached by browsers through HAProxy, on one origin with the Next.js pages. JSON, prefix `/api`. Times are RFC 3339 UTC with milliseconds. Auth is the `cctv_session` HttpOnly SameSite=Strict cookie. Everything but `GET /api/session`, `setup` and the sign-in calls needs it. Mutations and WebSockets check `Origin` against `server.public_url` and `allowed_origins`. The API is language neutral: it returns codes and values, the frontend words them. Errors: `{"error":{"code":"snake_case","params":{},"message":"English, for logs and API users"}}`. Every `reason` or `error` inside a response is likewise `{code, params, message}|null`, 401 when signed out, 429 with `Retry-After` when throttled.

PATCH and PUT return the updated object. In a PATCH an absent field stays as it is, null clears it; `person_id: null` removes the identity from a passage.

## Session
- `GET /api/session` → `{authenticated, setup_required, username|null, timezone, camera_name, passkeys_available}`
- `POST /api/setup` `{setup_token, username, password}`: first run only; token is printed to the server log. Password min 10 chars.
- `POST /api/session` `{username, password}` → 200 `{"status":"ok"}`, or `{"status":"second_factor","methods":["totp","recovery"]}` plus a 5 minute single-purpose `cctv_pending` cookie that opens nothing else
- `POST /api/session/totp` `{code}` / `POST /api/session/recovery` `{code}` → `{"status":"ok"}`; needs `cctv_pending`, throttled, codes cannot be replayed
- `POST /api/session/passkey/options` → `{challenge_id, options}`; `POST /api/session/passkey` `{challenge_id, credential}` → `{"status":"ok"}`. Discoverable credential with user verification; replaces both password and second factor
- `DELETE /api/session` → 204
- `PUT /api/password` `{current_password, new_password}` → 204, ends other sessions

## Account security
Changes need a sign-in or re-authentication within the last 10 minutes, else 403 `reauth_required`.
- `POST /api/security/reauth` `{password}`, plus `code` when TOTP is on → 204; or `{challenge_id, credential}` after `POST /api/security/reauth/options`
- `GET /api/security` → `{totp_enabled, recovery_codes_left, passkeys:[{id, name, created_at, last_used_at|null}], passkeys_available, passkeys_unavailable_reason|null}`
- `POST /api/security/totp/begin` → `{secret, otpauth_uri}`; `POST /api/security/totp/confirm` `{code}` → `{recovery_codes:[10 strings]}` shown once; `DELETE /api/security/totp` → 204; `POST /api/security/recovery-codes` → new set
- `POST /api/security/passkeys/options` → `{challenge_id, options}`; `POST /api/security/passkeys` `{challenge_id, name, credential}` → passkey; `PATCH /api/security/passkeys/{id}` `{name}`; `DELETE`

- `POST /api/security/recovery-key` → `{recovery_key}`: always needs fresh re-authentication, audited

`options` and `credential` use the WebAuthn JSON forms (`PublicKeyCredential.parseCreationOptionsFromJSON` / `toJSON`). Passkeys need `server.public_url` with a host name over HTTPS (or localhost); browsers refuse IP addresses.

## Settings
Changes need recent authentication (403 `reauth_required`) and are audited with old and new values.
- `GET /api/settings` → `{settings: Settings, version, system_timezone, missing:["camera.device","storage.data_dir"]}`; `Settings` as in cctv-core; `camera.timezone` null means the system zone. Elsewhere the API reports the zone in effect. `camera.door: NormRect|null` is where people enter and leave; `vision.ignore: [NormRect]`, at most 16, are areas where nobody is followed or logged, such as glass that mirrors people. Each `NormRect` `{x, y, w, h}` lies inside 0..1 with a positive size; otherwise `error.fields` names it (`camera.door`, `vision.ignore.2`) with `out_of_range` `{min: 0, max: 1}`, and too many give `vision.ignore` `out_of_range` `{min: 0, max: 16}`
- `PUT /api/settings` `{version, settings}` → `{settings, version, restarted:["capture","vision"]}`. 409 `version_conflict`; 422 `invalid_settings` with `error.fields: {"camera.fps": {code, params, message}}`. If capture delivers no frames within 10 s of a camera or video change, the old settings return and the answer is 422 `camera_failed`; `?force=true` keeps them.
- `GET /api/settings/cameras` → `[{device, name, in_use, formats:[{format, width, height, fps:[]}]}]`
- `GET /api/settings/camera/controls` → `[{name, label, type:"int"|"bool"|"menu", min, max, step, default, value, inactive, menu:[{value,label}]}]`; `PUT` `{name: value}` applies at once for preview, unsaved until in `settings.camera.controls`
- `GET /api/settings/encoders` → `[{encoder:"vaapi"|"software", codec:"h264"|"hevc"|"av1", available, reason|null}]`
- `GET /api/settings/timestamp-presets` → `[TimestampService]`; `POST /api/settings/timestamp-test` `TimestampService` → `{ok, time|null, latency_ms, error|null}`, stamps a random digest
  - `TimestampService.auth` (optional, `rfc3161` only; a client certificate needs an `https` URL, and Basic over `http` sends the password unencrypted): `{type:"basic", username, password}` or `{type:"client_cert", cert_pem, key_pem}` (certificate chain, unencrypted key). Secrets are never sent out: answers have `password: null, has_password` or `key_pem: null, has_key` instead. Null in `PUT` or in the test keeps the stored secret of the service with the same `id`, as long as the type of login and the scheme, host and port of `url` are unchanged; otherwise the field is answered with `required`. A string replaces it, `""` clears a password, and `auth: null` removes the login. `has_*` is ignored in requests
  - Errors: `auth`, `auth.username`, `auth.password`, `auth.cert_pem` (`invalid_certificate`, also if it contains a key), `auth.key_pem` (`invalid_private_key`), `url` (`https_required`). The audit log shows the user name, the certificate's hash and `secret_replaced: true`, never a secret
  - For contracted authorities such as the Korean KICA, KOSCOM, yessign and CrossCert. They need a contract, so this is **untested against them**; it is tested against local servers only. An authority with a protocol of its own on top of RFC 3161 will not work. If its root is not a public one, set `ca_pem` too
- `GET /api/settings/storage/volumes` → `[{path, fs, total_bytes, free_bytes, writable}]` for the allowed roots and disks mounted below them
- `GET /api/settings/storage/directories?path` → `[{name, path, writable}]`; `POST` `{path}` creates one. Outside the allowed roots, symlinks resolved: 403 `outside_roots`

## Backup and retention hold
- `GET /api/backups` → `{items:[{name, at, bytes, ok}], last_error|null}`; `POST /api/backups` makes one now
- `GET /api/retention` → `{paused, reason:"reinstalled"|"manual"|null, would_delete:{recordings, passages, bytes, oldest_at|null}}`; `POST /api/retention/pause`, `POST /api/retention/resume` (re-authentication). The pause protects footage, passages and backups; the face data of unregistered people still expires after `unknown_face_ttl_hours`, also after a reinstall
- `GET /api/integrity` → `{running, checked, total, mismatched, missing}` for the check after a reinstall; `POST` starts one

## Status
`GET /api/status` → `{capture: CaptureStats, recording: {mode:"motion"|"continuous", pre_roll_seconds, post_roll_seconds, current_started_at|null}, motion: MotionState, vision: {enabled, ok, avg_ms}, storage: {total_bytes, free_bytes, recordings_bytes, oldest_at|null, retention_days, retention_paused, cleanup_below_bytes, stop_below_bytes, recording_stops_at|null, error|null, broken_files}, uptime_s, today: {in, out, unknown_direction, unregistered}, camera: {name, width, height, fps, door: NormRect|null}}`. Recording stops cleanly with `storage.error` = `storage_full` when free space falls below `stop_below_bytes`, and resumes by itself; `recording_stops_at` is the estimate for that while deletion is paused

## Live
- `WS /api/live`: first text message `{"codec":"avc1.xxxxxx"}`, then binary: init segment, then fMP4 chunks starting at a keyframe. Closed with 1012 on encoder restart; reconnect.
- `GET /api/live/snapshot.jpg`: newest frame
- `WS /api/events`: text messages
  - `{"type":"tracks","captured_at","tracks":[TrackBox + {name|null, temp_no|null, registered, color|null}]}` where TrackBox is `{track_id, body, face, person_id, similarity}` and rects are `{x,y,w,h}` in 0..1. `person_id` is stricter than the log: it appears once the similarity is 0.10 above the match threshold, goes back to null when later faces disagree, and never becomes somebody else on the same track
  - `{"type":"motion","active","person","score","regions"}` (on change, max 5/s); `person`: somebody is being followed, moving or not, which keeps recording going
  - `{"type":"passage","passage":Passage}`
  - `{"type":"status", ...same as /api/status}` every 2 s

## Passages (출입 기록)
`Passage` = `{id, started_at, ended_at, direction:"in"|"out"|"unknown", person:{id,name|null,temp_no|null,registered,labels:[Label]}|null, similarity|null, face_quality|null, face_url|null, snapshot_url, note}`. `person` null means nobody could be told: no face was seen (`face_quality` null too), it was too poor to make a new visitor (below 0.8), or two people were taken for one.
- `GET /api/passages?from&to&person_id&label_id&q&direction&kind=registered|unregistered|noface (`noface`: every passage without a person, whatever the reason)&limit=50&cursor` (`person_id` and `label_id` repeat, OR within each, AND between; `q` matches name, label and note) → `{items, next_cursor|null}` newest first
- `GET /api/passages/{id}`; `PATCH` `{person_id?, direction?, note?, learn?}` (correction; `learn:true` also adds this face to a registered person); `DELETE`
- `GET /api/passages.csv` same filters plus `lang=ko|en|ja` for headers and values, UTF-8 with BOM
- `GET /api/passages/{id}/face.jpg`, `/snapshot.jpg`

## People
`Label` = `{id, name, color}`, `color` one of `red|amber|green|teal|blue|violet|pink|gray`. Any number per person, registered or not (e.g. 직원, 택배, 방문객).
- `GET /api/labels` → `[Label + {people_count}]`; `POST /api/labels` `{name, color}`; `PATCH|DELETE /api/labels/{id}`
- `PUT /api/people/{id}/labels` `{label_ids:[]}`
- `POST /api/faces/search` multipart `image` → `[{person: Person, similarity}]` best first; the image is not stored

An unregistered group has `name` null and a number `temp_no`, shown as 미등록 #n / Unregistered #n / 未登録 #n; the same holds wherever a person appears.

`Person` = `{id, name|null, temp_no|null, registered, labels:[Label], note, consent_at|null, created_at, last_seen_at|null, face_count, passage_count, face_url|null, expires_at|null}`
- `GET /api/people?registered=true|false&label_id&q`
- `POST /api/people` `{name, note, consent:true}` → Person
- `GET|PATCH|DELETE /api/people/{id}`; PATCH `{name?, note?}`. DELETE erases embeddings and face images; passages keep no identity.
- `POST /api/people/{id}/register` `{name, note, consent:true}`: turn an unregistered group into a registered person
- `POST /api/people/{id}/merge` `{into_id}`
- `GET /api/people/{id}/faces` → `[{id, quality, created_at, url}]`; `POST` multipart `image` (exactly one face; errors `no_face`, `multiple_faces`, `low_quality`); `DELETE /api/people/{id}/faces/{face_id}`
- `GET /api/faces/{id}.jpg`

## Timeline
- `GET /api/timeline?from&to&person_id&label_id` → `{mode, offline:[{started_at, ended_at}], recordings:[{id, started_at, ended_at}], motion:[{started_at, ended_at, peak, reason:"motion"|"person"}], passages:[{id, started_at, ended_at, direction, person_id|null, name|null, temp_no|null, registered, color|null}]}`. Up to 31 days. Adjacent recordings and motion are merged to at most ~2000 intervals per list on long ranges (`id` is then the first recording). `offline` is time the camera or server was down. Other gaps are idle time in motion mode; in continuous mode every gap is missing footage. `motion` with reason `person` is time without motion in which somebody was in view. Filters apply to passages only.
- `GET /api/timeline/thumb.jpg?t=`: nearest preview (320 px wide, one per 10 s), 404 when none within 30 s; previews exist only for recorded time

## Recordings
- `GET /api/recordings?from&to` → `[Recording]` oldest first, max 24 h. `Recording` = `{id, started_at, ended_at, bytes, had_motion, sha256|null, timestamps:[Stamp]}`; `sha256` is hex, null while being computed. `Stamp` = `{service_id, name, kind:"rfc3161"|"opentimestamps", status:"queued"|"pending"|"confirmed"|"failed", time|null, bitcoin_block|null, error|null}`; `pending` is an OpenTimestamps proof not yet in a Bitcoin block (takes hours), `time` is the time the service attests
- `GET /api/recordings/{id}` → `Recording`
- `POST /api/recordings/{id}/verify` → `{sha256_ok, timestamps:[Stamp + {valid, reason|null}]}`, rereads the file
- `POST /api/recordings/{id}/timestamp`: queue again for services without a proof
- `GET /api/recordings/{id}/proof.zip`: digest, `.tsr`, `.ots`, certificates and instructions (README in Korean, English and Japanese) for checking with `openssl` and `ots`
- `GET /api/verify?sha256=` → `Recording`-like record without `id` playback, also for expired footage, or 404; for checking an exported file hashed in the browser
- `GET /api/recordings/{id}.mp4`: supports Range; `?download=1`
- `GET /api/recordings/at?t=` → `{id, offset_s}` or 404

### Boxes for playback
- `GET /api/tracks?from&to` (max 10 min) → `{tracks:[{track_id, passage_id|null, person:{id, name|null, temp_no|null, registered, color|null}|null, similarity|null, points:[{t, body:NormRect|null, face:NormRect|null}]}]}`, `t` in ms after `from`, ascending. `track_id` is a string, unique across restarts. Several tracks can share a `passage_id`: somebody lost for a moment is one passage, and all their boxes carry its identity. Identity is the passage's current one, so corrections, registration, merges and deletions show on old footage too. Kept as long as the footage.

## Audit
`GET /api/audit?limit&cursor` → `{items:[{id, at, username, action, detail, ip}], next_cursor}`: logins, playback, exports, person changes, deletions, `backup`, `recovery_key`, `retention_pause`, `retention_resume`. All action names are listed in crates/cctv-server/ERRORS.md.

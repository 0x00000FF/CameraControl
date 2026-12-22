# HTTP API

Same origin, JSON, prefix `/api`. Times are RFC 3339 UTC with milliseconds. Auth is the `cctv_session` HttpOnly SameSite=Strict cookie. Everything but `session` GET/POST and `setup` needs it. Mutations and WebSockets check `Origin`. Errors: `{"error":{"code":"snake_case","message":"한국어 문장"}}`, 401 when signed out, 429 with `Retry-After` when throttled.

## Session
- `GET /api/session` → `{authenticated, setup_required, username|null, timezone, camera_name}`
- `POST /api/setup` `{setup_token, username, password}`: first run only; token is printed to the server log. Password min 10 chars.
- `POST /api/session` `{username, password}` → 204; `DELETE /api/session` → 204
- `PUT /api/password` `{current_password, new_password}` → 204, ends other sessions

## Status
`GET /api/status` → `{capture: CaptureStats, motion: MotionState, vision: {enabled, ok, avg_ms}, storage: {total_bytes, free_bytes, recordings_bytes, oldest_at|null, retention_days}, uptime_s, today: {in, out, unknown_direction, unregistered}, camera: {name, width, height, fps, door: NormRect|null}}`

## Live
- `WS /api/live`: first text message `{"codec":"avc1.xxxxxx"}`, then binary: init segment, then fMP4 chunks starting at a keyframe. Closed with 1012 on encoder restart; reconnect.
- `GET /api/live/snapshot.jpg`: newest frame
- `WS /api/events`: text messages
  - `{"type":"tracks","captured_at","tracks":[TrackBox + {label}]}` where TrackBox is `{track_id, body, face, person_id, similarity}` and rects are `{x,y,w,h}` in 0..1
  - `{"type":"motion","active","score","regions"}` (on change, max 5/s)
  - `{"type":"passage","passage":Passage}`
  - `{"type":"status", ...same as /api/status}` every 2 s

## Passages (출입 기록)
`Passage` = `{id, started_at, ended_at, direction:"in"|"out"|"unknown", person:{id,name,registered}|null, similarity|null, face_quality|null, face_url|null, snapshot_url, note}`. `person` null means no usable face.
- `GET /api/passages?from&to&person_id&direction&kind=registered|unregistered|noface&limit=50&cursor` → `{items, next_cursor|null}` newest first
- `GET /api/passages/{id}`; `PATCH` `{person_id?, direction?, note?}` (correction); `DELETE`
- `GET /api/passages.csv` same filters, UTF-8 with BOM
- `GET /api/passages/{id}/face.jpg`, `/snapshot.jpg`

## People
`Person` = `{id, name, registered, note, consent_at|null, created_at, last_seen_at|null, face_count, passage_count, face_url|null, expires_at|null}`
- `GET /api/people?registered=true|false&q`
- `POST /api/people` `{name, note, consent:true}` → Person
- `GET|PATCH|DELETE /api/people/{id}`; PATCH `{name?, note?}`. DELETE erases embeddings and face images; passages keep no identity.
- `POST /api/people/{id}/register` `{name, note, consent:true}`: turn an unregistered group into a registered person
- `POST /api/people/{id}/merge` `{into_id}`
- `GET /api/people/{id}/faces` → `[{id, quality, created_at, url}]`; `POST` multipart `image` (exactly one face; errors `no_face`, `multiple_faces`, `low_quality`); `DELETE /api/people/{id}/faces/{face_id}`
- `GET /api/faces/{id}.jpg`

## Recordings
- `GET /api/recordings?from&to` → `[{id, started_at, ended_at, bytes, had_motion}]` oldest first, max 24 h
- `GET /api/recordings/{id}.mp4`: supports Range; `?download=1`
- `GET /api/recordings/at?t=` → `{id, offset_s}` or 404

## Audit
`GET /api/audit?limit&cursor` → `{items:[{id, at, username, action, detail, ip}], next_cursor}`: logins, playback, exports, person changes, deletions.

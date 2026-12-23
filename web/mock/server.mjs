// Development stand-in for cctv-server, following docs/API.md. Never ship it.
//   MOCK_PORT=8080  MOCK_SETUP=1 (first run)  MOCK_CONTINUOUS=1 (24 h recording)
//   MOCK_UNSET=1 (no camera or storage chosen yet; saving both starts it)  MOCK_NO_PASSKEY=1 (as if server.public_url were unset)
// Sign in with admin / operator-1234; the setup token is "setup-token".
// Settings: 60 fps makes the camera fail, a bitrate under 200 is invalid.
// Passkey assertions are matched by credential id and challenge; signatures are not verified.
// POST /__mock/{expire|stale|encoder|camera|wrong-codec|down|bump|full|soon|low|roomy} provokes failures.
import http from 'node:http';
import { createReadStream, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { createHash, createHmac, randomBytes, randomUUID } from 'node:crypto';
import { WebSocketServer } from 'ws';
import { CYCLE, DOOR, FPS, H, LiveEncoder, W, figureBody, figureFace, figureX, prepare } from './media.mjs';

const PORT = Number(process.env.MOCK_PORT ?? 8080);
const CONTINUOUS = !!process.env.MOCK_CONTINUOUS;
const DIR = process.env.MOCK_DIR ?? path.join(tmpdir(), 'cctv-mock');
const TZ = 'Asia/Seoul';
const MIN = 60_000, DAY = 86_400_000, DAYS = 31;

const media = await prepare(DIR);
const live = new LiveEncoder(DIR);
const boot = Date.now();
let seed = 7;
const rnd = () => ((seed = (seed * 48271) % 2147483647) / 2147483647);
const pick = (a) => a[Math.floor(rnd() * a.length)];
const iso = (ms) => new Date(ms).toISOString();

const state = { setup: !!process.env.MOCK_SETUP, user: 'admin', password: 'operator-1234', online: true, wrongCodec: false, down: false, fails: 0 };
const sessions = new Map();
const people = new Map(), passages = [], faces = new Map(), audit = [], labels = new Map();
const security = { secret: null, pendingSecret: null, recovery: [], passkeys: [], lastCode: '' };
const pending = new Map(), challenges = new Set();
let nextLabel = 1, nextPasskey = 1;
for (const [name, color] of [['직원', 'teal'], ['임원', 'violet'], ['방문객', 'blue'], ['택배', 'pink'], ['청소', 'gray'], ['출입 제한', 'red']]) { const id = nextLabel++; labels.set(id, { id, name, color }); }
let nextPerson = 1, nextFace = 1, nextPassage = 1, nextAudit = 1;

function addFace(person, img) {
  const f = { id: nextFace++, person, quality: 0.55 + rnd() * 0.42, created_at: iso(Date.now() - rnd() * 20 * DAY), img };
  faces.set(f.id, f);
  return f;
}
function addPerson(name, registered, note = '', temp_no = null) {
  const id = nextPerson++, at = boot - rnd() * 60 * DAY;
  people.set(id, { id, label_ids: registered ? [id === 5 ? 2 : id === 7 ? 3 : 1, ...(id === 5 ? [1] : [])] : id % 5 === 0 ? [4] : id % 7 === 0 ? [5] : [], name, temp_no, registered, note, consent_at: registered ? iso(at) : null, created_at: iso(registered ? at : boot - rnd() * DAY * 0.8) });
  const n = registered ? 1 + Math.floor(rnd() * 5) : 1 + Math.floor(rnd() * 3);
  for (let i = 0; i < n; i++) addFace(id, media.faces[(id - 1) % media.faces.length]);
  return id;
}
for (const [n, note] of [['김서준', '개발팀'], ['이하윤', '개발팀'], ['박도현', '디자인'], ['최지우', '경영지원'], ['정민재', '대표'], ['한소율', '인턴 (~2월)'], ['Alexander Kowalczyk-Brennan', '해외 협력사 방문, 정문 출입증 14번'], ['윤채원', '']]) addPerson(n, true, note);
for (let i = 1; i <= 14; i++) addPerson(null, false, '', i);

const labelsOf = (p) => p.label_ids.map((l) => labels.get(l)).filter(Boolean);
const personOut = (id) => {
  const p = people.get(id), fs = [...faces.values()].filter((f) => f.person === id), ps = passages.filter((x) => x.person_id === id);
  return { ...p, label_ids: undefined, labels: labelsOf(p), last_seen_at: ps[0]?.started_at ?? null, face_count: fs.length, passage_count: ps.length, face_url: fs[0] ? `/api/faces/${fs[0].id}.jpg` : null, expires_at: p.registered ? null : iso(Date.parse(p.created_at) + DAY) };
};
const passageOut = (x) => {
  const p = people.get(x.person_id);
  return { id: x.id, started_at: x.started_at, ended_at: x.ended_at, direction: x.direction, person: p ? { id: p.id, name: p.name, temp_no: p.temp_no ?? null, registered: p.registered, labels: labelsOf(p) } : null, similarity: x.similarity, face_quality: x.face_quality, face_url: x.face_quality === null ? null : `/api/passages/${x.id}/face.jpg`, snapshot_url: `/api/passages/${x.id}/snapshot.jpg`, note: x.note };
};
function addPassage(start, direction, person_id) {
  const p = { id: nextPassage++, started_at: iso(start), ended_at: iso(start + 2000 + rnd() * 9000), direction, person_id, similarity: person_id ? 0.41 + rnd() * 0.5 : null, face_quality: person_id ? 0.4 + rnd() * 0.58 : null, note: '', shot: Math.floor(rnd() * 4) + (direction === 'out' ? 4 : 0), face: media.faces[((person_id ?? 1) - 1) % media.faces.length] };
  passages.unshift(p);
  return p;
}
const hourKst = (ms) => new Date(ms + 9 * 3600_000).getUTCHours();
for (let t = boot - DAYS * DAY; t < boot - 30_000; t += 3 * MIN + rnd() * 14 * MIN) {
  const h = hourKst(t), day = new Date(t + 9 * 3600_000).getUTCDay();
  const busy = h >= 8 && h < 20 ? (day === 0 || day === 6 ? 0.1 : [9, 12, 13, 18].includes(h) ? 1 : 0.5) : 0.04;
  if (rnd() > busy) continue;
  const r = rnd();
  const x = addPassage(t, r < 0.03 ? 'unknown' : h < 12 ? pick(['in', 'in', 'out']) : pick(['in', 'out', 'out']), r < 0.12 ? null : r < 0.28 ? 9 + Math.floor(rnd() * 14) : 1 + Math.floor(rnd() * 8));
  if (rnd() < 0.05) x.note = pick(['택배 수령', '방문증 발급', '우산 두고 감']);
}
function log(username, action, detail, ip = '100.92.14.7') { audit.unshift({ id: nextAudit++, at: iso(Date.now()), username, action, detail, ip }); }
for (let i = 0; i < 260; i++) {
  audit.unshift({ id: nextAudit++, at: iso(boot - (260 - i) * 47 * MIN), username: 'admin', ip: pick(['100.92.14.7', '192.168.0.23', '127.0.0.1']), ...pick([{ action: 'login', detail: '' }, { action: 'recording_play', detail: `녹화 #${29_000_000 + i}` }, { action: 'login_failed', detail: 'wrong password' }, { action: 'passage_export', detail: 'CSV 412건' }, { action: 'person_register', detail: '미등록 #3 → 윤채원' }, { action: 'passage_delete', detail: `출입 기록 #${i}` }]) });
}

const SEG0 = boot - DAYS * DAY;
const offline = [[9.4, 0.42], [16.2, 0.03], [3.1, 0.06], [0.13, 0.008]].map(([ago, len]) => ({ s: boot - ago * DAY, e: boot - (ago - len) * DAY }));
const down = (s, e = s) => offline.some((o) => s < o.e && e > o.s);
for (let i = passages.length - 1; i >= 0; i--) if (down(Date.parse(passages[i].started_at) - 9000, Date.parse(passages[i].ended_at) + 15000)) passages.splice(i, 1);
const moves = passages.map((p) => ({ s: Date.parse(p.started_at) - 500, e: Date.parse(p.ended_at) + 1500, peak: 0.01 + (p.id % 9) / 200 }));
for (let t = SEG0; t < boot; t += rnd() * 100 * MIN) if (!down(t - 6000, t + 20000)) moves.push({ s: t, e: t + 2000 + rnd() * 8000, peak: 0.005 });
moves.sort((a, b) => a.s - b.s);

const recs = [];
let nextRec = 1;
let nextTake = 1;
function record(s, e, moved = true) {
  const take = nextTake++;
  for (let end = s + Math.ceil((e - s) / 5000) * 5000, off = 0; s < end; off = off ? 0 : 25) {
    const z = Math.min(end, s + (off ? 35_000 : 25_000));
    recs.push({ id: nextRec++, s, e: z, off, take, moved });
    s = z;
  }
}
const clipOf = (x) => media.clips.get(`${x.off}-${Math.round((x.e - x.s) / 1000)}`);
/** Boxes where the drawn figure really is in each recording, named after the passages around it. */
function tracks(q) {
  const from = Date.parse(q.get('from')), to = Date.parse(q.get('to')), out = new Map();
  if (!(to > from) || to - from > 10 * MIN) throw bad('invalid request');
  for (const x of recs) {
    if (x.e <= from || x.s >= to) continue;
    for (let t = Math.max(from, x.s + ((100 - (x.s % 100)) % 100)); t < Math.min(to, x.e); t += 100) {
      const m = x.off + (t - x.s) / 1000, fx = figureX(m);
      if (fx === null) continue;
      const id = `${x.take}-${Math.floor((t - m * 1000) / 60000)}-${Math.floor(m / CYCLE)}`;
      if (!out.has(id)) {
        const p = passages.reduce((b, c) => (Math.abs(Date.parse(c.started_at) - t) < Math.abs(Date.parse(b.started_at) - t) ? c : b)), who = people.get(p.person_id);
        out.set(id, { track_id: id, passage_id: p.id, person: who ? { id: who.id, name: who.name, temp_no: who.temp_no ?? null, registered: who.registered, color: labelsOf(who)[0]?.color ?? null } : null, similarity: p.similarity, points: [] });
      }
      out.get(id).points.push({ t: Math.round(t - from), body: figureBody(fx), face: figureFace(fx) });
    }
  }
  return { tracks: [...out.values()] };
}
if (CONTINUOUS) {
  for (let t = SEG0; t + MIN < boot; t += MIN) if (!down(t, t + MIN)) record(t, t + MIN, false);
  setInterval(() => record(Date.now() - MIN, Date.now()), MIN);
} else for (const x of merge(moves.map((m) => ({ ...m, s: m.s - 5000, e: m.e + 10000 })), Infinity, 0)) record(x.s, x.e);
const recAt = (t) => recs.find((x) => t >= x.s && t < x.e);

function merge(list, cap = 2000, gap = 1500) {
  for (; ; gap = gap * 2 + 1) {
    const out = [];
    for (const x of list) { const last = out.at(-1); if (last && x.s - last.e <= gap) { last.e = Math.max(last.e, x.e); last.peak = Math.max(last.peak, x.peak); } else out.push({ ...x }); }
    if (out.length <= cap) return out;
  }
}
function timeline(q) {
  const from = Date.parse(q.get('from')), to = Date.parse(q.get('to'));
  if (!(to > from) || to - from > 31 * DAY) throw bad('invalid request');
  const within = (x) => x.e > from && x.s < to, raw = recs.filter(within).map((x) => ({ s: x.s, e: x.e, id: x.id, peak: 0 }));
  const ps = passages.filter((p) => Date.parse(p.ended_at) > from && Date.parse(p.started_at) < to).reverse();
  const seen = new Set(filtered(q));
  return {
    mode: CONTINUOUS ? 'continuous' : 'motion',
    offline: offline.filter(within).map((x) => ({ started_at: iso(x.s), ended_at: iso(x.e) })),
    recordings: (raw.length > 2000 ? merge(raw) : raw).map((x) => ({ id: x.id, started_at: iso(x.s), ended_at: iso(x.e) })),
    motion: merge(moves.filter(within)).map((x) => ({ started_at: iso(x.s), ended_at: iso(x.e), peak: x.peak, reason: 'motion' })),
    passages: ps.filter((p) => seen.has(p)).map((x) => { const p = people.get(x.person_id); return { id: x.id, started_at: x.started_at, ended_at: x.ended_at, direction: x.direction, person_id: p?.id ?? null, name: p?.name ?? null, temp_no: p?.temp_no ?? null, registered: !!p?.registered, color: p ? labelsOf(p)[0]?.color ?? null : null }; }),
  };
}

const B32 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
function totp(secret, step) {
  let bits = ''; for (const c of secret) bits += B32.indexOf(c).toString(2).padStart(5, '0');
  const key = Buffer.from(bits.match(/.{8}/g).map((b) => parseInt(b, 2))), msg = Buffer.alloc(8);
  msg.writeBigUInt64BE(BigInt(step));
  const h = createHmac('sha1', key).update(msg).digest(), o = h[19] & 15;
  return String((h.readUInt32BE(o) & 0x7fffffff) % 1e6).padStart(6, '0');
}
const codeOk = (secret, code) => { const s = Math.floor(Date.now() / 30000); return [s - 1, s, s + 1].some((x) => totp(secret, x) === code); };
const newRecovery = () => (security.recovery = Array.from({ length: 10 }, () => randomBytes(5).toString('hex').replace(/(.{5})/, '$1-')));
const challenge = () => { const c = randomBytes(32).toString('base64url'); challenges.add(c); return c; };
function knownPasskey(b) {
  const data = JSON.parse(Buffer.from(b.credential.response.clientDataJSON, 'base64url').toString());
  const k = challenges.delete(data.challenge) && security.passkeys.find((p) => p.cred === b.credential.id);
  if (!k) throw new Fail(401, 'invalid_credentials', 'bad credentials');
  k.last_used_at = iso(Date.now());
}
const requestOptions = () => { const c = challenge(); return { challenge_id: c, options: { publicKey: { challenge: c, rpId: 'localhost', timeout: 60000, userVerification: 'required', allowCredentials: [] } } }; };
const passkeyReason = process.env.MOCK_NO_PASSKEY ? { code: 'passkeys_no_url', params: {}, message: 'server.public_url is not set' } : null;

const settings = {
  version: 4,
  value: {
    camera: { device: '/dev/v4l/by-id/usb-046d_Logitech_BRIO_8C2F11A0-video-index0', name: '정문 CAM-01', width: W, height: H, fps: FPS, timezone: null, door: DOOR, controls: { brightness: 128 } },
    storage: { data_dir: '/srv/cctv/footage', retention_days: 30, min_free_gb: 50, unknown_face_ttl_hours: 24 },
    video: { codec: 'h264', encoder: 'auto', vaapi_device: '/dev/dri/renderD128', bitrate_kbps: 4000, segment_seconds: 60 },
    recording: { mode: CONTINUOUS ? 'continuous' : 'motion', pre_roll_seconds: 5, post_roll_seconds: 10 },
    motion: { threshold: 0.004, hold_ms: 3000 },
    timestamping: { enabled: true, services: [{ id: 'freetsa', name: 'freeTSA.org', kind: 'rfc3161', url: 'https://freetsa.org/tsr', enabled: true, ca_pem: null }, { id: 'ots-alice', name: 'OpenTimestamps Alice', kind: 'opentimestamps', url: 'https://alice.btc.calendar.opentimestamps.org', enabled: true, ca_pem: null }, { id: 'own-1', name: '계약 TSA', kind: 'rfc3161', url: 'https://tsa.example.kr/tsa', enabled: false, ca_pem: null, auth: { type: 'basic', username: 'cctv', password: 'mock' } }] },
    vision: { enabled: true, fps: 10, threads: 4, match_threshold: 0.4, min_face_px: 48, track_timeout_ms: 2000, ignore: [{ x: 0.74, y: 0.08, w: 0.2, h: 0.46 }] },
  },
};
if (process.env.MOCK_UNSET) { settings.value.camera.device = settings.value.storage.data_dir = null; settings.value.camera.door = null; state.online = false; }
const missingSettings = () => [...(settings.value.camera.device ? [] : ['camera.device']), ...(settings.value.storage.data_dir ? [] : ['storage.data_dir'])];
const sizes = [[1920, 1080, [5, 15, 24, 30, 60]], [1280, 720, [10, 15, 30, 60]], [640, 480, [15, 30]]].map(([width, height, fps]) => ({ format: 'MJPG', width, height, fps }));
const cameras = [
  { device: '/dev/v4l/by-id/usb-046d_Logitech_BRIO_8C2F11A0-video-index0', name: 'Logitech BRIO', in_use: true, formats: sizes },
  { device: '/dev/v4l/by-id/usb-Generic_USB_Camera-video-index0', name: 'USB Camera', in_use: false, formats: sizes.slice(1) },
];
const control = (name, label, type, min, max, step, def, value, menu = []) => ({ name, label, type, min, max, step, default: def, value, inactive: false, menu });
const cameraControls = [
  control('brightness', 'Brightness', 'int', 0, 255, 1, 128, 128), control('contrast', 'Contrast', 'int', 0, 255, 1, 128, 128), control('saturation', 'Saturation', 'int', 0, 255, 1, 128, 128), control('gain', 'Gain', 'int', 0, 255, 1, 0, 12),
  control('power_line_frequency', 'Power Line Frequency', 'menu', 0, 2, 1, 2, 2, [{ value: 0, label: 'Disabled' }, { value: 1, label: '50 Hz' }, { value: 2, label: '60 Hz' }]),
  control('auto_exposure', 'Auto Exposure', 'menu', 0, 3, 1, 3, 3, [{ value: 1, label: 'Manual Mode' }, { value: 3, label: 'Aperture Priority Mode' }]),
  control('exposure_time_absolute', 'Exposure Time, Absolute', 'int', 3, 2047, 1, 250, 250), control('white_balance_automatic', 'White Balance, Automatic', 'bool', 0, 1, 1, 1, 1), control('white_balance_temperature', 'White Balance Temperature', 'int', 2000, 7500, 10, 4000, 4600),
];
const activity = () => { const v = (n) => cameraControls.find((c) => c.name === n); v('exposure_time_absolute').inactive = v('auto_exposure').value !== 1; v('white_balance_temperature').inactive = !!v('white_balance_automatic').value; return cameraControls; };
const kept = { paused: !!process.env.MOCK_PAUSED, reason: process.env.MOCK_PAUSED ? 'reinstalled' : null, failed: false, items: Array.from({ length: 7 }, (_, i) => ({ name: `cctv-${7 - i}.dump`, at: iso(boot - (7 - i) * DAY + 3 * 3600_000), bytes: 41_000_000 + i * 900_000, ok: i !== 2 })) };
const integrity = { from: 0, total: 0 };
const integrityOut = () => { const checked = integrity.from ? Math.min(integrity.total, Math.floor((Date.now() - integrity.from) / 4)) : 0; return { running: checked < integrity.total, checked, total: integrity.total, mismatched: checked > 900 ? 1 : 0, missing: checked > 1200 ? 2 : 0 }; };
function retentionOut() {
  const line = Date.now() - settings.value.storage.retention_days * DAY, old = recs.filter((r) => r.e < line);
  return { paused: kept.paused, reason: kept.paused ? kept.reason : null, would_delete: { recordings: old.length, passages: passages.filter((p) => Date.parse(p.ended_at) < line).length, bytes: old.reduce((a, r) => a + clipOf(r).bytes, 0), oldest_at: old.length ? iso(old[0].s) : null } };
}
const presets = [...settings.value.timestamping.services.slice(0, 2), { id: 'digicert', name: 'DigiCert', kind: 'rfc3161', url: 'http://timestamp.digicert.com', enabled: false, ca_pem: null }, { id: 'sectigo', name: 'Sectigo', kind: 'rfc3161', url: 'http://timestamp.sectigo.com', enabled: false, ca_pem: null }].map((p) => ({ ...p, enabled: false }));
const hashes = new Map();
function sha(x) { const { file } = clipOf(x); if (!hashes.has(file)) hashes.set(file, createHash('sha256').update(readFileSync(file)).digest('hex')); return hashes.get(file); }
const restamped = new Map();
function recordingOut(x) {
  const age = Date.now() - x.e, fresh = age < 8000, failed = x.id % 7 === 3 && !restamped.has(x.id);
  return { id: x.id, started_at: iso(x.s), ended_at: iso(x.e), bytes: clipOf(x).bytes, had_motion: x.moved, sha256: fresh ? null : sha(x), timestamps: fresh ? [] : [
    { service_id: 'freetsa', name: 'freeTSA.org', kind: 'rfc3161', status: failed ? 'failed' : Date.now() - (restamped.get(x.id) ?? 0) < 4000 ? 'queued' : 'confirmed', time: failed ? null : iso(x.e + 3200), bitcoin_block: null, error: failed ? { code: 'stamp_timeout', params: { host: 'freetsa.org' }, message: 'no answer from freetsa.org in time' } : null },
    { service_id: 'ots-alice', name: 'OpenTimestamps Alice', kind: 'opentimestamps', status: age > 6 * 3600_000 ? 'confirmed' : 'pending', time: age > 6 * 3600_000 ? iso(x.e + 3 * 3600_000) : null, bitcoin_block: age > 6 * 3600_000 ? 930_000 - Math.floor(age / 600_000) : null, error: null },
  ] };
}
const encoders = [['vaapi', 'h264', true], ['vaapi', 'hevc', true], ['vaapi', 'av1', false, { code: 'encoder_unavailable', params: { detail: 'no usable encoding profile found' }, message: 'This encoder does not work here' }], ['software', 'h264', true], ['software', 'hevc', true], ['software', 'av1', false, { code: 'encoder_unavailable', params: { detail: 'ffmpeg lacks libsvtav1' }, message: 'This encoder does not work here' }]].map(([encoder, codec, available, reason = null]) => ({ encoder, codec, available, reason }));
const roots = ['/srv/cctv', '/mnt/backup'], dirs = new Set(['/srv/cctv', '/srv/cctv/footage', '/srv/cctv/old', '/srv/cctv/old/2025', '/mnt/backup', '/mnt/backup/cctv']);
const volumes = [{ path: '/srv/cctv', fs: 'ext4', total_bytes: 982e9, free_bytes: 611e9, writable: true }, { path: '/mnt/backup', fs: 'xfs', total_bytes: 4e12, free_bytes: 3.4e12, writable: false }];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const SECRETS = { basic: ['password', 'has_password'], client_cert: ['key_pem', 'has_key'] };
const originOf = (u) => { try { return new URL(u).origin; } catch { return null; } };
/** As the server: secrets are shown as null, and null brings back the stored one, for the same server. */
function hideLogins(v) {
  const out = structuredClone(v);
  for (const { auth } of out.timestamping.services) if (auth) { const [k, flag] = SECRETS[auth.type]; auth[flag] = !!auth[k]; auth[k] = null; }
  return out;
}
function restoreLogin(x) {
  if (!x.auth) return true;
  const [k, flag] = SECRETS[x.auth.type], old = settings.value.timestamping.services.find((y) => y.id === x.id && y.auth?.type === x.auth.type && originOf(y.url) === originOf(x.url));
  delete x.auth[flag];
  x.auth[k] ??= old?.auth[k] ?? null;
  return x.auth[k] !== null;
}
async function settingsApi(m, parts, q, req, json, done, user) {
  const s = sessions.get(cookieOf(req)), what = parts.slice(1).join('/');
  if (m !== 'GET' && Date.now() - s.fresh > 10 * MIN) throw new Fail(403, 'reauth_required', 'reauth required');
  const out = () => ({ settings: hideLogins(settings.value), version: settings.version, missing: missingSettings(), system_timezone: TZ });
  if (!what && m === 'GET') return json(out());
  if (!what && m === 'PUT') {
    const b = await readJson(req), v = b.settings, fields = {};
    if (b.version !== settings.version) throw new Fail(409, 'version_conflict', 'version conflict');
    if (v.video.bitrate_kbps < 200) fields['video.bitrate_kbps'] = { code: 'out_of_range', params: { min: 200, max: 50000 }, message: 'must be within 200..50000' };
    const outside = (r) => !(r && [r.x, r.y, r.w, r.h].every((n) => n >= 0 && n <= 1) && r.w > 0 && r.h > 0 && r.x + r.w <= 1.001 && r.y + r.h <= 1.001);
    if (v.camera.door && outside(v.camera.door)) fields['camera.door'] = { code: 'out_of_range', params: { min: 0, max: 1 }, message: 'must be between 0 and 1' };
    if (v.vision.ignore.length > 16) fields['vision.ignore'] = { code: 'out_of_range', params: { min: 0, max: 16 }, message: 'must be between 0 and 16' };
    v.vision.ignore.forEach((r, i) => { if (outside(r)) fields[`vision.ignore.${i}`] = { code: 'out_of_range', params: { min: 0, max: 1 }, message: 'must be between 0 and 1' }; });
    v.timestamping.services.forEach((x, i) => { if (!restoreLogin(x)) fields[`timestamping.services.${i}.auth.${SECRETS[x.auth.type][0]}`] = { code: 'required', params: {}, message: 'required' }; });
    if (!v.camera.name.trim()) fields['camera.name'] = { code: 'required', params: {}, message: 'required' };
    if (Object.keys(fields).length) throw Object.assign(new Fail(422, 'invalid_settings', 'invalid settings'), { fields });
    if (v.camera.fps === 60 && settings.value.camera.fps !== 60 && !q.has('force')) { await sleep(2500); throw new Fail(422, 'camera_failed', 'no frames'); }
    await sleep(600);
    if (!settings.value.camera.device && v.camera.device) state.online = true;
    settings.value = v; settings.version++;
    log(user, 'settings_update', JSON.stringify(v.camera.name));
    return json({ ...out(), restarted: ['capture'] });
  }
  if (what === 'timestamp-presets') return json(presets);
  if (what === 'timestamp-test') { const b = await readJson(req); await sleep(500); if (!restoreLogin(b)) return json({ ok: false, time: null, latency_ms: 0, error: { code: 'required', params: {}, message: 'A value is needed.' } }); const ok = !b.url.includes('bad'); return json({ ok, time: ok ? iso(Date.now()) : null, latency_ms: 412, error: ok ? null : { code: 'stamp_connection_failed', params: { host: new URL(b.url).host, detail: 'invalid peer certificate' }, message: 'The TLS certificate could not be verified' } }); }
  if (what === 'cameras') return json(cameras);
  if (what === 'camera/controls') { if (m === 'PUT') { for (const [k, x] of Object.entries(await readJson(req))) { const c = cameraControls.find((y) => y.name === k); if (!c) throw bad(`unknown control ${k}`); c.value = x; } return done(); } return json(activity()); }
  if (what === 'encoders') return json(encoders);
  if (what === 'storage/volumes') return json(volumes);
  if (what === 'storage/directories') {
    const p = m === 'POST' ? (await readJson(req)).path : q.get('path');
    if (!roots.some((r) => p === r || p.startsWith(`${r}/`))) throw new Fail(403, 'outside_roots', 'outside roots');
    if (m === 'POST') { if (dirs.has(p)) throw new Fail(409, 'directory_exists', 'The directory already exists.'); dirs.add(p); return done(); }
    return json([...dirs].filter((d) => d.startsWith(`${p}/`) && !d.slice(p.length + 1).includes('/')).map((d) => ({ name: d.split('/').at(-1), path: d, writable: d.startsWith('/srv') })));
  }
  throw missing();
}

const visionMs = () => 31 + Math.sin(Date.now() / 9000) * 6;
let motion = { active: false, person: false, score: 0, regions: [] }, frames = 0;
let current = null;
/** Pre-roll included; follows the same conditions as capture.recording. */
function openSince() {
  const on = state.online && (CONTINUOUS || motion.active || Date.now() < state.recordUntil);
  current = on ? current ?? iso(Math.max(CONTINUOUS ? recs.at(-1)?.e ?? 0 : 0, Date.now() - 5000)) : null;
  return current;
}
function status() {
  const midnight = Math.floor((Date.now() + 9 * 3600_000) / DAY) * DAY - 9 * 3600_000;
  const today = passages.filter((p) => Date.parse(p.started_at) >= midnight);
  const n = (f) => today.filter(f).length;
  frames = Math.floor((Date.now() - boot) / 33.4);
  return {
    recording: { mode: CONTINUOUS ? 'continuous' : 'motion', pre_roll_seconds: 5, post_roll_seconds: 10, current_started_at: openSince() },
    capture: { online: state.online, recording: state.online && (CONTINUOUS || motion.active || Date.now() < state.recordUntil), fps: state.online ? 29.7 + Math.random() * 0.4 : 0, frames, dropped: 3, encoder: 'h264_vaapi', restarts: 0 }, motion,
    vision: { enabled: true, ok: true, avg_ms: visionMs() },
    storage: { total_bytes: 982e9, free_bytes: { full: 4.1e9, soon: 21e9, low: 44e9 }[state.free] ?? 611e9, recordings_bytes: 318e9, oldest_at: iso(SEG0), retention_days: settings.value.storage.retention_days, retention_paused: kept.paused,
      cleanup_below_bytes: 50e9, stop_below_bytes: 5e9, broken_files: state.free ? 2 : 0, recording_stops_at: kept.paused && state.free !== 'full' ? iso(Date.now() + (state.free === 'soon' ? 31 : 24 * 19) * 3600_000) : null,
      error: state.free === 'full' ? { code: 'storage_full', params: { path: '/srv/cctv/footage', free_bytes: 4_100_000_000, resume_at_bytes: 10_000_000_000 }, message: 'The disk is full.' } : null },
    uptime_s: 273_000 + (Date.now() - boot) / 1000,
    today: { in: n((p) => p.direction === 'in'), out: n((p) => p.direction === 'out'), unknown_direction: n((p) => p.direction === 'unknown'), unregistered: n((p) => p.person_id && !people.get(p.person_id)?.registered) },
    camera: { name: settings.value.camera.name, width: W, height: H, fps: FPS, door: settings.value.camera.door },
  };
}

class Fail extends Error { constructor(status, code, message, headers, params) { super(message); Object.assign(this, { status, code, headers, params }); } }
const bad = (m) => new Fail(400, 'invalid_request', m), missing = () => new Fail(404, 'not_found', 'not found');
async function readBody(req) { const b = []; for await (const c of req) b.push(c); return Buffer.concat(b); }
const readJson = async (req) => { try { return JSON.parse((await readBody(req)).toString() || '{}'); } catch { throw bad('invalid request'); } };
const cookieOf = (req, name = 'session') => new RegExp(`(?:^|; )cctv_${name}=([^;]+)`).exec(req.headers.cookie ?? '')?.[1];
const userOf = (req) => sessions.get(cookieOf(req))?.user;
const sameOrigin = (req) => !req.headers.origin || [req.headers.host, req.headers['x-forwarded-host']].includes(new URL(req.headers.origin).host);

function filtered(q) {
  const from = Date.parse(q.get('from') ?? '') || 0, to = Date.parse(q.get('to') ?? '') || Infinity;
  const kind = q.get('kind'), dir = q.get('direction'), pids = q.getAll('person_id').map(Number), lids = q.getAll('label_id').map(Number), s = q.get('q') ?? '';
  return passages.filter((x) => {
    const t = Date.parse(x.started_at), p = people.get(x.person_id);
    return t >= from && t < to && (!dir || x.direction === dir) && (!pids.length || pids.includes(x.person_id)) &&
      (!lids.length || p?.label_ids.some((l) => lids.includes(l))) && (!s || x.note.includes(s) || p?.name?.includes(s) || (p && labelsOf(p).some((l) => l.name.includes(s)))) &&
      (!kind || (kind === 'noface' ? !p : kind === 'registered' ? p?.registered : p && !p.registered));
  });
}
function page(list, q, map) {
  const limit = Math.min(200, Number(q.get('limit') ?? 50)), cursor = Number(q.get('cursor')) || Infinity;
  const rest = list.filter((x) => x.id < cursor), items = rest.slice(0, limit);
  return { items: items.map(map), next_cursor: rest.length > limit ? String(items.at(-1).id) : null };
}

async function api(req, res, url) {
  const q = url.searchParams, m = req.method, parts = url.pathname.slice(5).split('/');
  const json = (v, s = 200) => { res.writeHead(s, { 'content-type': 'application/json', 'cache-control': 'no-store' }); res.end(JSON.stringify(v)); };
  const done = (h = {}) => { res.writeHead(204, h); res.end(); };
  const jpeg = (b) => { res.writeHead(200, { 'content-type': 'image/jpeg', 'cache-control': 'private, max-age=60' }); res.end(b); };
  if (m !== 'GET' && !sameOrigin(req)) throw new Fail(403, 'bad_origin', 'bad origin');
  const user = userOf(req), route = `${m} ${parts[0]}`;
  const signIn = () => { const id = randomUUID(); sessions.set(id, { user: state.user, fresh: Date.now() }); log(state.user, 'login', ''); res.setHeader('set-cookie', `cctv_session=${id}; HttpOnly; SameSite=Strict; Path=/`); json({ status: 'ok' }); };

  if (route === 'GET install' && parts[1] === 'status') return json({ pending: !!process.env.MOCK_INSTALL });
  if (process.env.MOCK_INSTALL) throw new Fail(503, 'internal', 'not installed yet');
  if (route === 'GET session') return json({ authenticated: !!user, setup_required: state.setup, username: user ?? null, passkeys_available: !passkeyReason, timezone: settings.value.camera.timezone ?? TZ, camera_name: settings.value.camera.name });
  if (route === 'POST setup') {
    const b = await readJson(req);
    if (!state.setup) throw new Fail(409, 'already_set_up', 'already set up');
    if (b.setup_token !== 'setup-token') throw new Fail(403, 'invalid_setup_token', 'bad token');
    if ((b.password ?? '').length < 10) throw new Fail(400, 'weak_password', 'too short');
    Object.assign(state, { setup: false, user: b.username, password: b.password });
    return done();
  }
  if (route === 'POST session' && parts[1] === 'passkey') {
    if (passkeyReason) throw new Fail(409, passkeyReason.code ?? 'passkeys_no_https', passkeyReason.message ?? 'Passkeys need HTTPS.');
    if (parts[2] === 'options') return json(requestOptions());
    knownPasskey(await readJson(req));
    return signIn();
  }
  if (route === 'POST session' && parts[1]) {
    const b = await readJson(req);
    if (!pending.has(cookieOf(req, 'pending'))) throw new Fail(401, 'pending_expired', 'pending expired');
    if (parts[1] === 'totp' ? !codeOk(security.secret, b.code) : !security.recovery.includes(b.code)) throw new Fail(401, 'invalid_code', 'bad code');
    security.recovery = security.recovery.filter((c) => c !== b.code);
    pending.delete(cookieOf(req, 'pending'));
    return signIn();
  }
  if (route === 'POST session') {
    const b = await readJson(req);
    if (state.fails >= 5) { setTimeout(() => (state.fails = 0), 8000); throw new Fail(429, 'too_many_attempts', 'too_many_attempts', { 'retry-after': '8' }); }
    if (b.username !== state.user || b.password !== state.password) { state.fails++; throw new Fail(401, 'invalid_credentials', 'bad credentials'); }
    state.fails = 0;
    if (security.secret) {
      const id = randomUUID(); pending.set(id, 1);
      res.setHeader('set-cookie', `cctv_pending=${id}; HttpOnly; SameSite=Strict; Path=/; Max-Age=300`);
      return json({ status: 'second_factor', methods: ['totp', 'recovery'] });
    }
    return signIn();
  }
  if (!user) throw new Fail(401, 'unauthorized', 'unauthorized');
  if (route === 'DELETE session') { sessions.delete(cookieOf(req)); return done(); }
  if (route === 'PUT password') {
    const b = await readJson(req);
    if (b.current_password !== state.password) throw new Fail(403, 'invalid_credentials', 'bad credentials');
    if ((b.new_password ?? '').length < 10) throw new Fail(400, 'weak_password', 'too short');
    state.password = b.new_password; log(user, 'password_change', ''); return done();
  }
  if (parts[0] === 'security') {
    const s = sessions.get(cookieOf(req)), what = parts[1];
    if (m === 'GET') return json({ totp_enabled: !!security.secret, recovery_codes_left: security.recovery.length, passkeys: security.passkeys.map((k) => ({ ...k, cred: undefined })), passkeys_available: !passkeyReason, passkeys_unavailable_reason: passkeyReason });
    if (what === 'reauth') {
      if (parts[2] === 'options') return json(requestOptions());
      const b = await readJson(req);
      if (b.credential) knownPasskey(b);
      else if (b.password !== state.password) throw new Fail(403, 'invalid_credentials', 'bad credentials');
      else if (security.secret && !codeOk(security.secret, b.code)) throw new Fail(403, 'invalid_code', 'bad code');
      s.fresh = Date.now(); return done();
    }
    if (Date.now() - s.fresh > 10 * MIN) throw new Fail(403, 'reauth_required', 'reauth required');
    if (what === 'recovery-key') { log(user, 'recovery_key', ''); return json({ recovery_key: 'K7QF-2M9X-RT4B-HW8N-C3ZD-6VPL-YJ5E-A1GS-UF7K-9QXM-D2TB-N4RH-W8C6' }); }
    if (what === 'totp') {
      if (m === 'DELETE') { security.secret = null; security.recovery = []; log(user, 'totp_disable', ''); return done(); }
      if (parts[2] === 'begin') { security.pendingSecret = Array.from(randomBytes(32), (b) => B32[b & 31]).join(''); return json({ secret: security.pendingSecret, otpauth_uri: `otpauth://totp/CCTV:${encodeURIComponent(user)}?secret=${security.pendingSecret}&issuer=CCTV&algorithm=SHA1&digits=6&period=30` }); }
      const b = await readJson(req);
      if (!security.pendingSecret || !codeOk(security.pendingSecret, b.code)) throw new Fail(422, 'invalid_code', 'bad code');
      security.secret = security.pendingSecret; security.pendingSecret = null; log(user, 'totp_enable', '');
      return json({ recovery_codes: newRecovery() });
    }
    if (what === 'recovery-codes') return json({ recovery_codes: newRecovery() });
    if (what === 'passkeys') {
      if (parts[2] === 'options') { if (passkeyReason) throw new Fail(409, passkeyReason.code ?? 'passkeys_no_https', passkeyReason.message ?? 'Passkeys need HTTPS.'); const c = challenge(); return json({ challenge_id: c, options: { publicKey: { challenge: c, rp: { id: 'localhost', name: 'CCTV' }, user: { id: Buffer.from(user).toString('base64url'), name: user, displayName: user }, pubKeyCredParams: [{ type: 'public-key', alg: -7 }, { type: 'public-key', alg: -257 }], authenticatorSelection: { residentKey: 'required', requireResidentKey: true, userVerification: 'required' }, excludeCredentials: security.passkeys.map((k) => ({ type: 'public-key', id: k.cred })), timeout: 60000, attestation: 'none' } } }); }
      const i = security.passkeys.findIndex((k) => k.id === Number(parts[2]));
      if (m === 'DELETE') { security.passkeys.splice(i, 1); return done(); }
      const b = await readJson(req);
      if (m === 'PATCH') { security.passkeys[i].name = b.name; return done(); }
      const k = { id: nextPasskey++, name: b.name, created_at: iso(Date.now()), last_used_at: null, cred: b.credential.id };
      security.passkeys.push(k); log(user, 'passkey_add', b.name); return json({ ...k, cred: undefined });
    }
    throw missing();
  }
  if (parts[0] === 'settings') return settingsApi(m, parts, q, req, json, done, user);
  if (parts[0] === 'backups') { if (m === 'POST') { await sleep(900); kept.items.push({ name: `cctv-${Date.now()}.dump`, at: iso(Date.now()), bytes: 48_100_000, ok: true }); kept.items = kept.items.slice(-7); return done(); } return json({ items: kept.items, last_error: null }); }
  if (parts[0] === 'integrity') { if (m === 'POST') { integrity.from = Date.now(); integrity.total = recs.length; return done(); } return json(integrityOut()); }
  if (parts[0] === 'retention') {
    if (m === 'GET') return json(retentionOut());
    if (parts[1] === 'resume' && Date.now() - sessions.get(cookieOf(req)).fresh > 10 * MIN) throw new Fail(403, 'reauth_required', 'reauth required');
    kept.paused = parts[1] === 'pause'; kept.reason = 'manual'; return done();
  }
  if (parts[0] === 'verify') { const x = recs.findLast((r) => Date.now() - r.e > 7 * 3600_000 && sha(r) === q.get('sha256')); if (!x) throw missing(); return json({ ...recordingOut(x), id: undefined }); }
  if (url.pathname === '/api/tracks') return json(tracks(q));
  if (url.pathname === '/api/timeline') return json(timeline(q));
  if (url.pathname === '/api/timeline/thumb.jpg') {
    const t = Date.parse(q.get('t'));
    if (!recs.some((x) => t > x.s - 30000 && t < x.e + 30000)) throw missing();
    const p = passages.find((x) => Math.abs(Date.parse(x.started_at) + 4000 - t) < 9000);
    return jpeg(media.thumbs[p ? 1 + p.shot : 0]);
  }
  if (parts[0] === 'labels') {
    const id = Number(parts[1]), l = labels.get(id), out = (x) => ({ ...x, people_count: [...people.values()].filter((p) => p.label_ids.includes(x.id)).length });
    if (m === 'GET') return json([...labels.values()].map(out));
    if (m === 'DELETE') { labels.delete(id); for (const p of people.values()) p.label_ids = p.label_ids.filter((x) => x !== id); return done(); }
    const b = await readJson(req);
    if ([...labels.values()].some((x) => x.name === b.name && x.id !== id)) throw new Fail(409, 'label_exists', 'label_exists');
    if (m === 'POST') { const n = { id: nextLabel++, name: b.name, color: b.color }; labels.set(n.id, n); return json(out(n)); }
    if (!l) throw missing();
    Object.assign(l, b); return json(out(l));
  }
  if (route === 'POST faces' && parts[1] === 'search') {
    const b = (await readBody(req)).toString('latin1');
    if (b.includes('no_face')) throw new Fail(422, 'no_face', 'no face');
    return json([[4, 0.78], [12, 0.44], [2, 0.39]].filter(([i]) => people.has(i)).map(([i, similarity]) => ({ person: personOut(i), similarity })));
  }
  if (route === 'GET status') return json(status());
  if (url.pathname === '/api/live/snapshot.jpg') return jpeg(media.shots[Math.floor(Date.now() / 1000) % media.shots.length]);
  if (url.pathname === '/api/passages.csv') {
    log(user, 'passage_export', '');
    res.writeHead(200, { 'content-type': 'text/csv; charset=utf-8', 'content-disposition': 'attachment; filename="passages.csv"' });
    return res.end('\ufeffid,started_at,direction,person\n' + filtered(q).map((x) => [x.id, x.started_at, x.direction, people.get(x.person_id)?.name ?? ''].join(',')).join('\n'));
  }
  if (route === 'GET audit') return json(page(audit, q, (x) => x));

  if (parts[0] === 'passages') {
    if (!parts[1]) return json(page(filtered(q), q, passageOut));
    const x = passages.find((p) => p.id === Number(parts[1]));
    if (!x) throw missing();
    if (parts[2] === 'face.jpg') { if (x.face_quality === null) throw missing(); return jpeg(x.face); }
    if (parts[2] === 'snapshot.jpg') return jpeg(media.shots[x.shot]);
    if (m === 'DELETE') { passages.splice(passages.indexOf(x), 1); log(user, 'passage_delete', `#${x.id}`); return done(); }
    if (m === 'PATCH') {
      const b = await readJson(req);
      if (b.person_id !== undefined && !people.has(b.person_id)) throw bad('invalid request');
      if (b.learn && people.get(b.person_id ?? x.person_id)?.registered) addFace(b.person_id ?? x.person_id, x.face);
      for (const k of ['person_id', 'direction', 'note']) if (b[k] !== undefined) x[k] = b[k];
      log(user, 'passage_update', `#${x.id}`);
    }
    return json(passageOut(x));
  }
  if (parts[0] === 'faces') { const f = faces.get(parseInt(parts[1])); if (!f) throw missing(); return jpeg(f.img); }
  if (parts[0] === 'people') {
    const id = Number(parts[1]);
    if (!parts[1]) {
      if (m === 'POST') {
        const b = await readJson(req);
        if (b.consent !== true) throw new Fail(422, 'consent_required', 'consent required');
        const n = nextPerson++;
        people.set(n, { id: n, label_ids: [], name: b.name, temp_no: null, registered: true, note: b.note ?? '', consent_at: iso(Date.now()), created_at: iso(Date.now()) });
        log(user, 'person_create', b.name);
        return json(personOut(n));
      }
      const r = q.get('registered'), s = q.get('q') ?? '', lids = q.getAll('label_id').map(Number);
      return json([...people.values()].filter((p) => (r === null || String(p.registered) === r) && (!s || p.name?.includes(s)) && (!lids.length || p.label_ids.some((l) => lids.includes(l)))).map((p) => personOut(p.id)));
    }
    const p = people.get(id);
    if (!p) throw missing();
    if (parts[2] === 'labels') { p.label_ids = (await readJson(req)).label_ids; return json(personOut(id)); }
    if (parts[2] === 'register') {
      const b = await readJson(req);
      if (b.consent !== true) throw new Fail(422, 'consent_required', 'consent required');
      Object.assign(p, { registered: true, temp_no: null, name: b.name, note: b.note ?? '', consent_at: iso(Date.now()) });
      log(user, 'person_register', b.name); return json(personOut(id));
    }
    if (parts[2] === 'merge') {
      const b = await readJson(req);
      if (!people.has(b.into_id) || b.into_id === id) throw bad('invalid request');
      for (const x of passages) if (x.person_id === id) x.person_id = b.into_id;
      for (const f of faces.values()) if (f.person === id) f.person = b.into_id;
      people.delete(id); log(user, 'person_merge', `${p.name}`); return json(personOut(b.into_id));
    }
    if (parts[2] === 'faces') {
      if (m === 'DELETE') { faces.delete(Number(parts[3])); return done(); }
      if (m === 'POST') {
        const b = await readBody(req), name = /filename="([^"]*)"/.exec(b.toString('latin1'))?.[1] ?? '';
        for (const [k, msg] of [['no_face', 'no face'], ['multiple_faces', 'several faces'], ['low_quality', 'low quality']]) if (name.includes(k)) throw new Fail(422, k, msg, {}, { count: 2, quality: 31, min: 50 });
        const f = addFace(id, b.subarray(b.indexOf('\r\n\r\n') + 4, b.lastIndexOf('\r\n--')));
        return json({ id: f.id, quality: f.quality, created_at: f.created_at, url: `/api/faces/${f.id}.jpg` });
      }
      return json([...faces.values()].filter((f) => f.person === id).map((f) => ({ id: f.id, quality: f.quality, created_at: f.created_at, url: `/api/faces/${f.id}.jpg` })));
    }
    if (m === 'DELETE') {
      people.delete(id);
      for (const f of [...faces.values()]) if (f.person === id) faces.delete(f.id);
      for (const x of passages) if (x.person_id === id) Object.assign(x, { person_id: null, similarity: null, face_quality: null });
      log(user, 'person_delete', p.name); return done();
    }
    if (m === 'PATCH') { const b = await readJson(req); for (const k of ['name', 'note']) if (b[k] !== undefined) p[k] = b[k]; }
    return json(personOut(id));
  }
  if (parts[0] === 'recordings') {
    if (parts[1] === 'at') {
      const t = Date.parse(q.get('t')), x = recAt(t);
      if (!x) throw missing();
      return json({ id: x.id, offset_s: (t - x.s) / 1000 });
    }
    if (parts[1]) {
      const x = recs.find((r) => r.id === parseInt(parts[1]));
      if (!x) throw missing();
      const { file, bytes } = clipOf(x);
      if (parts[2] === 'verify') { await sleep(400); const r = recordingOut(x); return json({ sha256_ok: true, timestamps: r.timestamps.map((t) => ({ ...t, valid: t.status === 'confirmed', reason: t.status === 'confirmed' ? null : t.status === 'pending' ? { code: 'stamp_pending_attestation', params: { calendar: 'https://alice.btc.calendar.opentimestamps.org' }, message: 'Not in a Bitcoin block yet' } : { code: 'stamp_missing', params: {}, message: 'There is no proof' } })) }); }
      if (parts[2] === 'timestamp') { restamped.set(x.id, Date.now()); return done(); }
      if (parts[2] === 'proof.zip') { res.writeHead(200, { 'content-type': 'application/zip' }); return res.end(Buffer.from('504b0506000000000000000000000000000000000000', 'hex')); }
      if (!parts[1].endsWith('.mp4')) return json(recordingOut(x));
      const range = /bytes=(\d*)-(\d*)/.exec(req.headers.range ?? '');
      const a = range?.[1] ? Number(range[1]) : 0, z = range?.[2] ? Math.min(Number(range[2]), bytes - 1) : bytes - 1;
      res.writeHead(range ? 206 : 200, { 'content-type': 'video/mp4', 'accept-ranges': 'bytes', 'content-length': z - a + 1, ...(range && { 'content-range': `bytes ${a}-${z}/${bytes}` }), ...(q.has('download') && { 'content-disposition': `attachment; filename="${x.id}.mp4"` }) });
      return createReadStream(file, { start: a, end: z }).on('error', () => res.destroy()).pipe(res);
    }
    const from = Date.parse(q.get('from')), to = Date.parse(q.get('to'));
    if (!(to > from) || to - from > DAY) throw bad('invalid request');
    return json(recs.filter((x) => x.e > from && x.s < to).map(recordingOut));
  }
  throw missing();
}

const wss = new WebSocketServer({ noServer: true });
const liveViewers = new Set(), eventViewers = new Set();
const failures = {
  full() { state.free = 'full'; }, soon() { state.free = 'soon'; }, low() { state.free = 'low'; }, roomy() { state.free = null; },
  bump() { settings.version++; settings.value = { ...settings.value, storage: { ...settings.value.storage, retention_days: 45 } }; },
  stale() { for (const s of sessions.values()) s.fresh = 0; },
  expire() { sessions.clear(); for (const w of [...liveViewers, ...eventViewers]) w.close(1008); },
  encoder() { live.restart(); },
  camera() { state.online = !state.online; if (!state.online) for (const w of liveViewers) w.close(1012); },
  'wrong-codec'() { state.wrongCodec = !state.wrongCodec; for (const w of liveViewers) w.close(1012); },
  down() { state.down = !state.down; if (state.down) for (const w of [...liveViewers, ...eventViewers]) w.terminate(); },
};

const server = http.createServer((req, res) => {
  const url = new URL(req.url, 'http://x');
  if (url.pathname.startsWith('/__mock/')) { failures[url.pathname.slice(8)]?.(); return res.end('ok\n'); }
  if (state.down) return req.socket.destroy();
  if (!url.pathname.startsWith('/api/')) {
    res.writeHead(404); return res.end();
  }
  api(req, res, url).catch((e) => {
    if (!(e instanceof Fail)) console.error(e);
    if (res.headersSent) return res.destroy();
    res.writeHead(e.status ?? 500, { 'content-type': 'application/json', ...e.headers });
    res.end(JSON.stringify({ error: { code: e.code ?? 'internal', params: e.params ?? {}, message: e.message, fields: e.fields } }));
  });
});
server.on('upgrade', (req, socket, head) => {
  if (state.down) return socket.destroy();
  if (!userOf(req) || !sameOrigin(req)) return socket.end('HTTP/1.1 401 Unauthorized\r\nconnection: close\r\n\r\n');
  wss.handleUpgrade(req, socket, head, (ws) => (req.url.startsWith('/api/live') ? serveLive(ws) : serveEvents(ws)));
});
function serveLive(ws) {
  if (!live.init || !state.online) return ws.close(1013);
  liveViewers.add(ws);
  ws.send(JSON.stringify({ codec: state.wrongCodec ? 'avc1.ffffff' : live.init.codec }));
  ws.send(live.init.data);
  let started = false;
  const chunk = (c) => { if ((started ||= c.key)) ws.send(c.data); };
  live.on('chunk', chunk);
  ws.on('close', () => { live.off('chunk', chunk); liveViewers.delete(ws); });
}
live.on('restart', () => { for (const w of liveViewers) w.close(1012); });
function serveEvents(ws) { eventViewers.add(ws); ws.on('close', () => eventViewers.delete(ws)); ws.send(JSON.stringify({ type: 'status', ...status() })); }
const emit = (m) => { const s = JSON.stringify(m); for (const w of eventViewers) w.send(s); };
setInterval(() => emit({ type: 'status', ...status() }), 2000);

let walker = null, seen = null, track = 100;
setInterval(() => {
  if (!live.startedAt || !state.online) return;
  const now = Date.now(), t = (now - live.startedAt) / 1000, x = figureX(t);
  if (x !== null) {
    if (!seen) { seen = now; track++; const r = Math.random(); walker = r < 0.1 ? null : r < 0.4 ? 9 + Math.floor(Math.random() * 14) : 1 + Math.floor(Math.random() * 8); if (!people.has(walker)) walker = null; }
    const known = now - seen > 900 && walker ? people.get(walker) : null;
    setTimeout(() => emit({ type: 'tracks', captured_at: iso(now), tracks: [{ track_id: track, body: figureBody(x), face: figureFace(x), person_id: known?.id ?? null, similarity: known ? 0.62 + Math.sin(t) * 0.05 : null, name: known?.name ?? null, temp_no: known?.temp_no ?? null, registered: !!known?.registered, color: known ? labelsOf(known)[0]?.color ?? null : null }] }), visionMs());
  } else if (seen) {
    emit({ type: 'tracks', captured_at: iso(now), tracks: [] });
    emit({ type: 'passage', passage: passageOut(addPassage(seen, Math.floor(t / CYCLE) % 2 ? 'out' : 'in', walker)) });
    const s = seen;
    seen = null;
    moves.push({ s, e: now, peak: 0.03 });
    state.recordUntil = now + 10_000;
    if (!CONTINUOUS) setTimeout(() => record(s - 5000, now + 5000), 10_500);
  }
}, 100);
setInterval(() => {
  const active = seen !== null;
  if (!active && !motion.active && motion.score < 0.0005) return;
  motion = { active, person: active, score: active ? 0.018 + Math.random() * 0.03 : motion.score * 0.4, regions: [] };
  emit({ type: 'motion', ...motion });
}, 220);

server.listen(PORT, '127.0.0.1', () => console.log(`mock: http://127.0.0.1:${PORT}  admin / operator-1234`));
for (const s of ['SIGINT', 'SIGTERM']) process.on(s, () => { live.stop(); process.exit(0); });

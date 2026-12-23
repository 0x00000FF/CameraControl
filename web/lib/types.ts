// Mirrors docs/API.md.
import type { MessageKey, Reason } from './i18n';
export type Ms = number;
export interface NormRect { x: number; y: number; w: number; h: number }
export type Direction = 'in' | 'out' | 'unknown';
export type Kind = 'registered' | 'unregistered' | 'noface';

export const LABEL_COLORS = ['red', 'amber', 'green', 'teal', 'blue', 'violet', 'pink', 'gray'] as const;
export type LabelColor = (typeof LABEL_COLORS)[number];
export interface Label { id: number; name: string; color: LabelColor }
export interface LabelCount extends Label { people_count: number }

export interface Session {
  authenticated: boolean;
  setup_required: boolean;
  username: string | null;
  timezone: string;
  camera_name: string;
  passkeys_available: boolean;
}
export type SignInResult = { status: 'ok' } | { status: 'second_factor'; methods: ('totp' | 'recovery')[] };

export interface Motion { active: boolean; /** Somebody is being followed, moving or not. */ person: boolean; score: number; regions: NormRect[] }
export interface Status {
  capture: { online: boolean; recording: boolean; fps: number; frames: number; dropped: number; encoder: string; restarts: number; error?: Reason | null };
  recording: { mode: 'motion' | 'continuous'; pre_roll_seconds: number; post_roll_seconds: number; current_started_at: string | null };
  motion: Motion;
  vision: { enabled: boolean; ok: boolean; avg_ms: number };
  storage: { total_bytes: number; free_bytes: number; recordings_bytes: number; oldest_at: string | null; retention_days: number; retention_paused: boolean;
    /** Free space below which old footage goes, and below which recording stops. */
    cleanup_below_bytes: number; stop_below_bytes: number; recording_stops_at: string | null; error: Reason | null; broken_files: number };
  uptime_s: number;
  today: { in: number; out: number; unknown_direction: number; unregistered: number };
  camera: { name: string; width: number; height: number; fps: number; door: NormRect | null };
}

export interface Track {
  track_id: number;
  body: NormRect | null;
  face: NormRect | null;
  person_id: number | null;
  similarity: number | null;
  name: string | null;
  temp_no: number | null;
  registered: boolean;
  color: string | null;
}
export interface PassagePerson { id: number; name: string | null; temp_no: number | null; registered: boolean; labels: Label[] }
export interface Passage {
  id: number;
  started_at: string;
  ended_at: string;
  direction: Direction;
  person: PassagePerson | null;
  similarity: number | null;
  face_quality: number | null;
  face_url: string | null;
  snapshot_url: string;
  note: string | null;
}
export type LiveEvent =
  | { type: 'tracks'; captured_at: string; tracks: Track[] }
  | ({ type: 'motion' } & Motion)
  | { type: 'passage'; passage: Passage }
  | ({ type: 'status' } & Status);

export interface Person {
  id: number;
  name: string | null;
  temp_no: number | null;
  registered: boolean;
  labels: Label[];
  note: string | null;
  consent_at: string | null;
  created_at: string;
  last_seen_at: string | null;
  face_count: number;
  passage_count: number;
  face_url: string | null;
  expires_at: string | null;
}
export interface Face { id: number; quality: number; created_at: string; url: string }
export interface FaceMatch { person: Person; similarity: number }

export interface Recording { id: number; started_at: string; ended_at: string; bytes: number; had_motion: boolean; sha256: string | null; timestamps: Stamp[] }
export interface TimelineData {
  mode: 'motion' | 'continuous';
  offline: { started_at: string; ended_at: string }[];
  recordings: { id: number; started_at: string; ended_at: string }[];
  motion: { started_at: string; ended_at: string; peak: number; reason: 'motion' | 'person' }[];
  passages: {
    id: number; started_at: string; ended_at: string; direction: Direction;
    person_id: number | null; name: string | null; temp_no: number | null; registered: boolean; color: LabelColor | null;
  }[];
}
export interface RecordedTrack {
  track_id: string;
  passage_id: number | null;
  person: { id: number; name: string | null; temp_no: number | null; registered: boolean; color: LabelColor | null } | null;
  similarity: number | null;
  /** `t` is in ms after the requested `from`. */
  points: { t: number; body: NormRect | null; face: NormRect | null }[];
}
export type Codec = 'h264' | 'hevc' | 'av1';
export type EncoderKind = 'auto' | 'vaapi' | 'software';
export interface Settings {
  camera: { device: string | null; name: string; width: number; height: number; fps: number; timezone: string | null; door: NormRect | null; controls: Record<string, number> };
  storage: { data_dir: string | null; retention_days: number; min_free_gb: number; unknown_face_ttl_hours: number };
  video: { codec: Codec; encoder: EncoderKind; vaapi_device: string; bitrate_kbps: number; segment_seconds: number };
  recording: { mode: 'motion' | 'continuous'; pre_roll_seconds: number; post_roll_seconds: number };
  motion: { threshold: number; hold_ms: number };
  vision: { enabled: boolean; fps: number; threads: number; match_threshold: number; min_face_px: number; track_timeout_ms: number; ignore: NormRect[] };
  timestamping: { enabled: boolean; services: TimestampService[] };
}
export type TimestampKind = 'rfc3161' | 'opentimestamps';
export interface TimestampService { id: string; name: string; kind: TimestampKind; url: string; enabled: boolean; ca_pem?: string | null; auth?: TimestampAuth | null }
/** The server shows a secret as null, with whether there is one; null sent back keeps it. */
export type TimestampAuth =
  | { type: 'basic'; username: string; password: string | null; has_password?: boolean }
  | { type: 'client_cert'; cert_pem: string; key_pem: string | null; has_key?: boolean };
export interface TimestampTest { ok: boolean; time: string | null; latency_ms: number; error: Reason | null }
export interface Stamp { service_id: string; name: string; kind: TimestampKind; status: 'queued' | 'pending' | 'confirmed' | 'failed'; time: string | null; bitcoin_block: number | null; error: Reason | null }
export interface Verdict { sha256_ok: boolean; timestamps: (Stamp & { valid: boolean; reason: Reason | null })[] }
export interface SettingsDoc { settings: Settings; version: number; system_timezone?: string; missing?: string[] }
export interface CameraInfo { device: string; name: string; in_use: boolean; formats: { format: string; width: number; height: number; fps: number[] }[] }
export interface CameraControl { name: string; label: string; type: 'int' | 'bool' | 'menu'; min: number; max: number; step: number; default: number; value: number; inactive: boolean; menu: { value: number; label: string }[] }
export interface EncoderInfo { encoder: 'vaapi' | 'software'; codec: Codec; available: boolean; reason: Reason | null }
export interface Volume { path: string; fs: string; total_bytes: number; free_bytes: number; writable: boolean }
export interface Directory { name: string; path: string; writable: boolean }
export interface Backups { items: { name: string; at: string; bytes: number; ok: boolean }[]; last_error: Reason | null }
export interface Retention { paused: boolean; reason: 'reinstalled' | 'manual' | null; would_delete: { recordings: number; passages: number; bytes: number; oldest_at: string | null } }
export interface IntegrityCheck { running: boolean; checked: number; total: number; mismatched: number; missing: number }
export interface AuditItem { id: number; at: string; username: string | null; action: string; detail: string | null; ip: string | null }
export interface Page<T> { items: T[]; next_cursor: string | null }

export interface Passkey { id: number | string; name: string; created_at: string; last_used_at: string | null }
export interface Security {
  totp_enabled: boolean;
  recovery_codes_left: number;
  passkeys: Passkey[];
  passkeys_available: boolean;
  passkeys_unavailable_reason: Reason | null;
}

export const kindOf = (p: { registered: boolean } | null): Kind => (p ? (p.registered ? 'registered' : 'unregistered') : 'noface');
export const KIND_KEY = { registered: 'registered', unregistered: 'unregistered', noface: 'no_face' } as const satisfies Record<Kind, MessageKey>;
export const DIRECTION_KEY = { in: 'dir_in', out: 'dir_out', unknown: 'dir_unknown' } as const satisfies Record<Direction, MessageKey>;

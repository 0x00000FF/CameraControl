'use client';
import { type MessageKey, useT } from '@/lib/i18n';
import { useMemo, useState } from 'react';
import { statusStore } from '@/lib/events';
import { usePaged } from '@/lib/query';
import { useSession } from '@/lib/session';
import { useStore } from '@/lib/store';
import { fBytes, fDateTime, fSpan, getZone, ms, now } from '@/lib/time';
import type { AuditItem } from '@/lib/types';
import { PasswordModal } from '../auth';
import { BackupPanel } from '../backup';
import { SecurityPanel } from '../security';
import { Button, cx } from '../ui/controls';
import { toast } from '../ui/toast';
import { VirtualGrid } from '../ui/virtual';

const id = (a: AuditItem) => a.id, NONE = {};
export function System() {
  const tx = useT();
  const s = useStore(statusStore), { session } = useSession();
  const audit = usePaged<AuditItem>('audit', NONE, 100);
  const [password, setPassword] = useState(false), [pick, setPick] = useState<number | null>(null);
  const rows = useMemo(() => {
    if (!s) return [];
    const { storage: d } = s, days = d.oldest_at ? (now() - ms(d.oldest_at)) / 86_400_000 : 0, perDay = days > 0.5 ? d.recordings_bytes / days : 0;
    return [
      [tx('camera'), s.capture.online ? tx('connected') : tx('no_signal'), !s.capture.online],
      [tx('video'), `${s.camera.width}×${s.camera.height}, ${s.capture.fps.toFixed(1)}/${s.camera.fps} fps`],
      [tx('encoder'), s.capture.encoder || '-'],
      [tx('recording_mode'), s.recording.mode === 'motion' ? tx('mode_motion_roll', { pre: s.recording.pre_roll_seconds, post: s.recording.post_roll_seconds }) : tx('all_day')],
      [tx('state_now'), s.capture.recording ? tx('recording_now') : tx('standby')],
      [tx('frames'), tx('frames_n', { n: s.capture.frames.toLocaleString(), dropped: s.capture.dropped.toLocaleString() }), false],
      [tx('capture_restarts'), tx('times_n', { n: s.capture.restarts })],
      [tx('face_recognition'), !s.vision.enabled ? tx('turned_off') : s.vision.ok ? tx('vision_ok', { n: s.vision.avg_ms.toFixed(0) }) : tx('error'), s.vision.enabled && !s.vision.ok],
      [tx('uptime_server'), fSpan(s.uptime_s * 1000)],
      [tx('timezone'), getZone()],
      [tx('retention'), tx('days_n', { n: d.retention_days })],
      [tx('oldest'), d.oldest_at ? fDateTime(ms(d.oldest_at)) : tx('none')],
      [tx('daily_amount'), perDay ? tx('about', { size: fBytes(perDay) }) : '-'],
    ] as [string, string, boolean?][];
  }, [s, tx]);
  const d = s?.storage, pct = (n: number) => `${(n / Math.max(1, d?.total_bytes ?? 1)) * 100}%`;
  return (
    <div className="system-screen">
      <section className="pane">
        <h2 className="pane-title">{tx('state')}</h2>
        <dl className="kv">{rows.map(([k, v, bad]) => <div key={k}><dt>{k}</dt><dd className={cx('num', bad && 'bad')}>{v}</dd></div>)}</dl>
        {d && <><h2 className="pane-title">{tx('storage_space')}</h2><div className="disk">
          <svg width="100%" height="14" role="img" aria-label={tx('storage_label', { total: fBytes(d.total_bytes), used: fBytes(d.recordings_bytes), free: fBytes(d.free_bytes) })}><rect className="other" width={pct(d.total_bytes - d.free_bytes)} height="14" /><rect className="ours" width={pct(d.recordings_bytes)} height="14" /></svg>
          <p className="num"><span><i className="ours" />{tx('recording')} {fBytes(d.recordings_bytes)}</span><span><i className="other" />{tx('other_files')} {fBytes(Math.max(0, d.total_bytes - d.free_bytes - d.recordings_bytes))}</span><span><i />{tx('free')} {fBytes(d.free_bytes)} / {fBytes(d.total_bytes)}</span></p>
        </div></>}
      </section>
      <section className="pane">
        <h2 className="pane-title">{tx('account_security')}<span className="grow" /><span className="dim">{session?.username}</span></h2>
        <div className="line"><span className="grow">{tx('password')}</span><Button icon="key" onClick={() => setPassword(true)}>{tx('change')}</Button></div>
        <SecurityPanel />
        <BackupPanel />
      </section>
      <section className="pane audit">
        <h2 className="pane-title">{tx('audit_log')}<span className="grow" /><Button kind="ghost" icon="reset" onClick={audit.reload}>{tx('refresh')}</Button></h2>
        <VirtualGrid label="audit" className="h24 audit-table" rowHeight={24} items={audit.items} rowId={id} selected={pick} onSelect={(a) => setPick(a.id)} more={audit.hasMore} onEnd={audit.more} empty={audit.error ?? (audit.loading ? tx('loading') : tx('no_record'))}
          head={[tx('time'), tx('user'), tx('action'), tx('details'), tx('address')].map((h) => <span role="columnheader" key={h}>{h}</span>)}
          row={(a) => <><span role="gridcell" className="num">{fDateTime(ms(a.at))}</span><span role="gridcell" className="cut">{a.username ?? '-'}</span><span role="gridcell" className={cx('cut', /fail|denied/.test(a.action) && 'bad')} title={a.action}>{ACTIONS[a.action] ? tx(ACTIONS[a.action]!) : a.action}</span><span role="gridcell" className="cut" title={a.detail ?? undefined}>{a.detail}</span><span role="gridcell" className="num dim cut">{a.ip}</span></>} />
      </section>
      {password && <PasswordModal onClose={() => setPassword(false)} onDone={() => { setPassword(false); toast(tx('password_changed')); }} />}
    </div>
  );
}
/** Names not listed are shown as the server sent them. */
const ACTION_KEYS = {
  login: 'act_login', logout: 'act_logout', login_failed: 'act_login_failed', setup: 'act_setup', reauth: 'act_reauth', reauth_failed: 'act_reauth_failed', password_change: 'act_password',
  totp_enable: 'act_totp_on', totp_disable: 'act_totp_off', recovery_codes_new: 'act_codes', passkey_add: 'act_passkey_add', passkey_rename: 'act_passkey_rename', passkey_delete: 'act_passkey_delete', recovery_key: 'act_recovery_key',
  recording_play: 'act_play', recording_export: 'act_download', passage_export: 'act_export', passage_update: 'act_passage_update', passage_delete: 'act_passage_delete',
  person_create: 'act_person_create', person_register: 'act_register', person_update: 'act_person_update', person_merge: 'act_person_merge', person_absorb: 'act_absorb', person_delete: 'act_person_delete', person_labels: 'act_labels', face_add: 'act_face_add', face_delete: 'act_face_delete', face_search: 'act_face_search',
  label_create: 'act_label_create', label_update: 'act_label_update', label_delete: 'act_label_delete', settings_update: 'act_settings', camera_controls: 'act_camera', directory_create: 'act_directory',
  backup: 'act_backup', retention_pause: 'act_retention_pause', retention_resume: 'act_retention_resume',
} as const satisfies Record<string, MessageKey>;
const ACTIONS: Partial<Record<string, (typeof ACTION_KEYS)[keyof typeof ACTION_KEYS]>> = ACTION_KEYS;

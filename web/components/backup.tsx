'use client';
import { useEffect, useState } from 'react';
import { api, saveText } from '@/lib/api';
import { changes } from '@/lib/directory';
import { reasonText, useT } from '@/lib/i18n';
import { useQuery } from '@/lib/query';
import { loadSettings } from '@/lib/settings';
import { statusStore } from '@/lib/events';
import { Store, useStore, useStoreValue } from '@/lib/store';
import { fBytes, fDateTime, fSpan, fStamp, ms, now } from '@/lib/time';
import type { Backups, IntegrityCheck, Retention } from '@/lib/types';
import { copy } from './security';
import { Button, Checkbox, cx, NumberField } from './ui/controls';
import { Modal } from './ui/modal';
import { toast, toastError } from './ui/toast';

const DAY = 86_400_000;
/** Rises whenever the pause may have changed. */
const retentionVersion = new Store(0);
const refreshRetention = () => retentionVersion.update((n) => n + 1);
function useRetention() {
  // Another session may have paused or resumed, and a disk running full adds to what would go.
  const state = useStoreValue(statusStore, (s) => (s?.storage.retention_paused ? 0.5 : 0) + (s && s.storage.free_bytes < s.storage.cleanup_below_bytes ? 0.25 : 0));
  const q = useQuery<Retention>('retention', undefined, useStore(retentionVersion) + useStore(changes) + state), { reload } = q;
  useEffect(() => { const t = setInterval(reload, 60_000); return () => clearInterval(t); }, [reload]);
  return q.data;
}
const amount = (r: Retention) => r.would_delete.recordings + r.would_delete.passages > 0;

/** Stays on every screen while nothing is deleted by age. */
export function RetentionBar() {
  const tx = useT(), r = useRetention(), [modal, setModal] = useState<'resume' | 'raise' | null>(null);
  const stops = useStoreValue(statusStore, (s) => s?.storage.recording_stops_at), days = useStoreValue(statusStore, (s) => s?.storage.retention_days), full = useStoreValue(statusStore, (s) => !!s?.storage.error);
  if (!r?.paused) return null;
  const w = r.would_delete, left = stops ? ms(stops) - now() : Infinity, urgent = left < 2 * DAY;
  // Keeping footage longer is no way out when it has to go for space.
  const aged = amount(r) && !urgent && !full && !!w.oldest_at && !!days && now() - ms(w.oldest_at) > days * DAY;
  return <div className={cx('retention', urgent && 'urgent')} role={urgent ? 'alert' : 'status'}>
    <p><b>{tx(r.reason === 'reinstalled' ? 'hold_reinstalled' : 'hold_manual')}</b> {amount(r)
      ? tx('hold_amount', { recordings: w.recordings, passages: w.passages, size: fBytes(w.bytes), since: w.oldest_at ? fDateTime(ms(w.oldest_at)) : '-' })
      : !stops && tx('hold_nothing')}{stops && <> <b>{urgent ? tx('hold_stops_soon', { span: fSpan(Math.ceil(Math.max(left, 60_000) / 60_000) * 60_000), time: fDateTime(ms(stops)) }) : tx('hold_stops', { time: fDateTime(ms(stops)) })}</b></>}</p>
    <span className="buttons">{aged && <Button kind="primary" onClick={() => setModal('raise')}>{tx('raise_retention')}</Button>}<Button kind={urgent ? undefined : amount(r) ? 'danger' : 'primary'} onClick={() => setModal('resume')}>{tx('resume_deletion')}</Button></span>
    {modal === 'resume' && <ResumeModal retention={r} onClose={() => setModal(null)} onRaise={aged ? () => setModal('raise') : undefined} />}
    {modal === 'raise' && <RaiseModal retention={r} onClose={() => setModal(null)} />}
  </div>;
}

function ResumeModal({ retention: r, onClose, onRaise }: { retention: Retention; onClose: () => void; onRaise?: () => void }) {
  const tx = useT(), [sure, setSure] = useState(false), w = r.would_delete, loss = amount(r);
  return <Modal title={tx('resume_deletion')} danger={loss} submit={tx(loss ? 'delete_and_resume' : 'resume_deletion')} invalid={loss && !sure} onClose={onClose}
    extra={loss && onRaise && <Button onClick={onRaise}>{tx('raise_retention')}</Button>}
    onSubmit={async () => { await api('POST', 'retention/resume'); refreshRetention(); toast(tx('deletion_resumed')); onClose(); }}>
    {loss ? <>
      <p>{tx('resume_text', { since: w.oldest_at ? fDateTime(ms(w.oldest_at)) : '-' })}</p>
      <dl className="kv"><div><dt>{tx('recordings')}</dt><dd className="num">{w.recordings.toLocaleString(tx.locale)} ({fBytes(w.bytes)})</dd></div><div><dt>{tx('entry_log')}</dt><dd className="num">{w.passages.toLocaleString(tx.locale)}</dd></div></dl>
      <Checkbox checked={sure} onChange={setSure}>{tx('resume_confirm', { recordings: w.recordings, passages: w.passages })}</Checkbox>
    </> : <p>{tx('hold_nothing')}</p>}
  </Modal>;
}

function RaiseModal({ retention: r, onClose }: { retention: Retention; onClose: () => void }) {
  const tx = useT(), oldest = r.would_delete.oldest_at, [need] = useState(() => (oldest ? Math.ceil((now() - ms(oldest)) / DAY) + 1 : 30)), [days, setDays] = useState(Math.min(3650, need));
  return <Modal title={tx('raise_retention')} submit={tx('save')} onClose={onClose} onSubmit={async () => {
    const d = await loadSettings();
    await api('PUT', 'settings', { body: { version: d.version, settings: { ...d.settings, storage: { ...d.settings.storage, retention_days: days } } } });
    await loadSettings();
    refreshRetention();
    toast(tx('saved'));
    onClose();
  }}>
    <div className="field"><span>{tx('retention')}</span><NumberField label={tx('retention')} value={days} min={1} max={3650} unit={tx('days_unit')} onChange={setDays} /></div>
    <p className={days < need ? 'warn' : 'dim'}>{tx('raise_text', { n: need })}</p>
  </Modal>;
}

/** Backups, the recovery key, and the check of all footage against its hashes. */
export function BackupPanel() {
  const tx = useT(), b = useQuery<Backups>('backups'), check = useQuery<IntegrityCheck>('integrity'), retention = useRetention();
  const [busy, setBusy] = useState<string | null>(null), [key, setKey] = useState<string | null>(null);
  const last = b.data?.items.reduce<Backups['items'][number] | null>((a, x) => (!a || x.at > a.at ? x : a), null), c = check.data, { reload } = check;
  useEffect(() => { if (!c?.running) return; const t = setInterval(reload, 1500); return () => clearInterval(t); }, [c?.running, reload]);
  const run = (name: string, f: () => Promise<void>) => { setBusy(name); f().catch(toastError).finally(() => setBusy(null)); };
  const wrong = c ? c.mismatched + c.missing : 0;
  return <>
    <h2 className="pane-title">{tx('backup')}</h2>
    {b.data?.last_error && <p className="notice bad">{tx('backup_failed', { why: reasonText(b.data.last_error) })}</p>}
    <div className="line"><span className="grow">{!b.data ? (b.error ?? tx('loading')) : !last ? <span className="warn">{tx('no_backup')}</span> : <>{tx('last_backup')} <span className="num">{fDateTime(ms(last.at))}</span> <span className={last.ok ? 'registered' : 'bad'}>{tx(last.ok ? 'backup_ok' : 'backup_bad')}</span></>}</span>
      <Button icon="archive" busy={busy === 'backup'} onClick={() => run('backup', async () => { await api('POST', 'backups'); b.reload(); toast(tx('backup_done')); })}>{tx('backup_now')}</Button></div>
    {!!b.data?.items.length && <ul className="keys">{[...b.data.items].sort((x, y) => (x.at < y.at ? 1 : -1)).map((x) => <li key={x.name}><span className="grow cut num" title={x.name}>{fDateTime(ms(x.at))}</span><span className="dim num">{fBytes(x.bytes)}</span><span className={x.ok ? 'registered' : 'bad'}>{tx(x.ok ? 'backup_ok' : 'backup_bad')}</span></li>)}</ul>}
    <div className="line"><span className="grow">{tx('recovery_key')}</span><Button icon="key" busy={busy === 'key'} onClick={() => run('key', async () => setKey((await api<{ recovery_key: string }>('POST', 'security/recovery-key')).recovery_key))}>{tx('view')}</Button></div>
    <p className="line dim">{tx('recovery_key_text')}</p>
    <h2 className="pane-title">{tx('integrity_check')}</h2>
    <div className="line"><span className="grow">{!c ? (check.error ?? tx('loading')) : c.running ? <span className="num">{tx('check_running', { checked: c.checked, total: c.total })}</span> : !c.total ? <span className="dim">{tx('check_never')}</span> : wrong ? <span className="bad">{tx('check_bad', { mismatched: c.mismatched, missing: c.missing })}</span> : <span className="registered">{tx('check_good', { n: c.checked })}</span>}</span>
      <Button icon="shield" busy={busy === 'check' || c?.running} onClick={() => run('check', async () => { await api('POST', 'integrity'); reload(); })}>{tx('check_all')}</Button></div>
    {c?.running && <><div className="progress" role="progressbar" aria-label={tx('integrity_check')} aria-valuemin={0} aria-valuemax={c.total} aria-valuenow={c.checked}><svg width="100%" height="6" aria-hidden="true"><rect width={`${(c.checked / Math.max(1, c.total)) * 100}%`} height="6" /></svg></div>{wrong > 0 && <p className="line bad">{tx('check_bad', { mismatched: c.mismatched, missing: c.missing })}</p>}</>}
    <h2 className="pane-title">{tx('deletion')}</h2>
    <div className="line"><span className={cx('grow', retention?.paused && 'warn')}>{retention ? tx(retention.paused ? 'deletion_paused' : 'deletion_running') : tx('loading')}</span>
      {retention && !retention.paused && <Button icon="pause" busy={busy === 'pause'} onClick={() => run('pause', async () => { await api('POST', 'retention/pause'); refreshRetention(); })}>{tx('pause_deletion')}</Button>}</div>
    {key && <KeyModal value={key} onClose={() => setKey(null)} />}
  </>;
}

function KeyModal({ value, onClose }: { value: string; onClose: () => void }) {
  const tx = useT();
  return <Modal title={tx('recovery_key')} className="integrity" onClose={onClose} extra={<><Button icon="copy" onClick={() => void copy(value)}>{tx('copy')}</Button><Button icon="down" onClick={() => saveText(tx('recovery_key_file', { time: fDateTime(now()), key: value }), `cctv-recovery-key-${fStamp(now())}.txt`)}>{tx('save_file')}</Button></>}>
    <p>{tx('recovery_key_warn')}</p>
    <div className="hash"><code className="num big">{value}</code></div>
  </Modal>;
}

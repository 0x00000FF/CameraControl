'use client';
import { reasonText, tr, useT } from '@/lib/i18n';
import { useCallback, useEffect, useRef, useState } from 'react';
import { api, ApiError, download, errorText } from '@/lib/api';
import { useQuery } from '@/lib/query';
import { fBytes, fDateTime, fStamp, fTime, ms } from '@/lib/time';
import type { Recording, Stamp, Verdict } from '@/lib/types';
import { windows } from './people-bits';
import { copy } from './security';
import { Button, cx, Field } from './ui/controls';
import { Modal } from './ui/modal';
import { toast, toastError } from './ui/toast';

/** Opens the integrity window of the recording that covers a moment. */
export async function integrityAt(t: string) {
  try {
    windows.set({ kind: 'integrity', id: (await api<{ id: number }>('GET', 'recordings/at', { query: { t } })).id });
  } catch (e) {
    throw e instanceof ApiError && e.status === 404 ? new Error(tr()('err_no_recording_at')) : e;
  }
}

function stateOf(s: Stamp): [string, string] {
  if (s.status === 'confirmed') return [tr()('stamp_confirmed'), 'registered'];
  if (s.status === 'failed') return [tr()('failed'), 'bad'];
  return s.status === 'pending' ? [tr()('stamp_pending'), 'warn'] : [tr()('queued'), 'dim'];
}
function Stamps({ list, verdict }: { list: Stamp[]; verdict?: Verdict | null }) {
  const tx = useT();
  if (!list.length) return <p className="line dim">{tx('no_stamps')}</p>;
  return <ul className="stamps">{list.map((s) => {
    const [text, tone] = stateOf(s), v = verdict?.timestamps.find((x) => x.service_id === s.service_id);
    return <li key={s.service_id}>
      <span className="grow cut">{s.name}</span><span className={tone}>{text}</span>
      <p>{s.time ? <span className="num">{fDateTime(ms(s.time))}</span> : <span className="dim">{s.error ? reasonText(s.error) : (s.status === 'pending' ? tx('stamp_pending_text') : tx('stamp_queued_text'))}</span>}{s.bitcoin_block !== null && <span className="dim num"> {tx('btc_block', { n: s.bitcoin_block })}</span>}
        {v && <span className={v.valid ? 'registered' : s.status === 'pending' ? 'warn' : 'bad'}> {v.valid ? tx('verify_pass') : (reasonText(v.reason) || tx('verify_fail'))}</span>}</p>
    </li>;
  })}</ul>;
}
function Hash({ value }: { value: string }) {
  const tx = useT();
  return <div className="hash"><code className="num">{value}</code><Button icon="copy" aria-label={tx('copy_sha')} onClick={() => void copy(value)} /></div>;
}

export function IntegrityModal({ id, onClose }: { id: number; onClose: () => void }) {
  const tx = useT();
  const q = useQuery<Recording>(`recordings/${id}`), r = q.data, { reload } = q;
  const [verdict, setVerdict] = useState<Verdict | null>(null), [busy, setBusy] = useState<string | null>(null);
  const moving = !!r && (!r.sha256 || r.timestamps.some((s) => s.status === 'queued'));
  useEffect(() => { if (!moving) return; const t = setInterval(reload, 3000); return () => clearInterval(t); }, [moving, reload]);
  const run = (name: string, f: () => Promise<void>) => { setBusy(name); f().catch(toastError).finally(() => setBusy(null)); };
  const lacking = r?.timestamps.some((s) => s.status === 'failed') || (!!r?.sha256 && !r.timestamps.length);
  return (
    <Modal title={tx('integrity_title')} className="integrity" onClose={onClose} extra={<Button onClick={() => windows.set({ kind: 'verify' })}>{tx('verify_other')}</Button>}>
      {!r ? <p className="empty">{q.error ?? tx('loading')}</p> : <>
        <p className="num">{fDateTime(ms(r.started_at))} ~ {fTime(ms(r.ended_at))} <span className="dim">{fBytes(r.bytes)}</span></p>
        <h3>SHA-256</h3>
        {r.sha256 ? <Hash value={r.sha256} /> : <p className="dim">{tx('hash_computing')}</p>}
        {verdict && <p role="status" className={cx('notice', verdict.sha256_ok ? 'good' : 'bad')}>{verdict.sha256_ok ? tx('file_unchanged') : tx('file_changed')}</p>}
        <h3>{tx('external_stamps')}</h3>
        <Stamps list={r.timestamps} verdict={verdict} />
        <div className="actions">
          <Button kind="primary" icon="shield" busy={busy === 'verify'} disabled={!r.sha256} onClick={() => run('verify', async () => setVerdict(await api<Verdict>('POST', `recordings/${id}/verify`)))}>{tx('verify_now')}</Button>
          <Button icon="down" busy={busy === 'zip'} disabled={!r.sha256} onClick={() => run('zip', () => download(`recordings/${id}/proof.zip`, {}, `cctv-proof-${fStamp(ms(r.started_at))}.zip`))}>{tx('proof_zip')}</Button>
          <Button icon="reset" busy={busy === 'stamp'} disabled={!lacking} title={lacking ? undefined : tx('stamps_complete')} onClick={() => run('stamp', async () => { await api('POST', `recordings/${id}/timestamp`); toast(tx('stamp_again_done')); setVerdict(null); reload(); })}>{tx('stamp_again')}</Button>
        </div>
      </>}
    </Modal>
  );
}

type Result = { sha: string; name: string | null; found: Omit<Recording, 'id'> | null };
export function VerifyModal({ onClose }: { onClose: () => void }) {
  const tx = useT();
  const input = useRef<HTMLInputElement>(null);
  const [state, setState] = useState<{ busy?: string; error?: string; result?: Result }>({}), [over, setOver] = useState(false), [typed, setTyped] = useState('');
  const secure = typeof crypto !== 'undefined' && !!crypto.subtle;
  const look = useCallback(async (sha: string, name: string | null) => {
    setState({ busy: tx('comparing') });
    try { setState({ result: { sha, name, found: await api<Recording>('GET', 'verify', { query: { sha256: sha } }) } }); } catch (e) {
      if (e instanceof ApiError && e.status === 404) setState({ result: { sha, name, found: null } }); else setState({ error: errorText(e) });
    }
  }, [tx]);
  const hash = async (f: File | undefined) => {
    if (!f || !secure) return;
    setState({ busy: tx('hashing', { name: f.name, size: fBytes(f.size) }) });
    let digest: ArrayBuffer;
    try { digest = await crypto.subtle.digest('SHA-256', await f.arrayBuffer()); } catch { return setState({ error: tx('file_unreadable') }); }
    await look([...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, '0')).join(''), f.name);
  };
  const clean = typed.trim().toLowerCase(), r = state.result, x = r?.found, ok = x?.timestamps.filter((s) => s.status === 'confirmed' && s.time) ?? [];
  return (
    <Modal title={tx('verify_file')} className="integrity" onClose={onClose}>
      {secure ? <div className={cx('drop', over && 'over')} onDragOver={(e) => { e.preventDefault(); setOver(true); }} onDragLeave={() => setOver(false)} onDrop={(e) => { e.preventDefault(); setOver(false); void hash([...e.dataTransfer.files][0]); }}>
        <input ref={input} type="file" hidden accept="video/mp4,.mp4" onChange={(e) => { void hash(e.target.files?.[0]); e.target.value = ''; }} />
        <div><Button icon="film" busy={!!state.busy} onClick={() => input.current?.click()}>{tx('pick_mp4')}</Button><p className="dim">{tx('drop_mp4')}</p></div>
      </div> : <p className="notice warning">{tx.rich('hash_needs_https', { command: <code className="num">sha256sum video.mp4</code> })}</p>}
      <form className="hash-form" onSubmit={(e) => { e.preventDefault(); e.stopPropagation(); if (/^[0-9a-f]{64}$/.test(clean)) void look(clean, null); }}>
        <Field bare label={tx('enter_sha')} className="grow" placeholder={tx('paste_sha')} value={typed} maxLength={80} error={clean && !/^[0-9a-f]{64}$/.test(clean) ? tx('sha_invalid') : null} onChange={(e) => setTyped(e.target.value)} /><Button type="submit" disabled={!/^[0-9a-f]{64}$/.test(clean)}>{tx('look_up')}</Button>
      </form>
      {state.busy && <p role="status" className="dim">{state.busy}</p>}
      {state.error && <p role="alert" className="notice bad">{state.error}</p>}
      {r && <div role="status" className="result">
        <p className={cx('notice', x ? 'good' : 'bad')}><b>{x ? tx('verify_match') : tx('verify_no_match')}</b></p>
        {r.name && <p className="cut">{r.name}</p>}<Hash value={r.sha} />
        {x ? <>
          <p>{tx.rich('verify_match_text', { range: <span className="num">{fDateTime(ms(x.started_at))} ~ {fTime(ms(x.ended_at))}</span> })}</p>
          <Stamps list={x.timestamps} />
          <p className="dim">{ok.length ? tx('verify_stamped', { time: fDateTime(Math.min(...ok.map((s) => ms(s.time!)))) }) : tx('verify_unstamped')} {tx('verify_scene')}</p>
        </> : <p>{tx('verify_no_match_text')}</p>}
      </div>}
    </Modal>
  );
}

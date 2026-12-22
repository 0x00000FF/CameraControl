'use client';
import { reasonText, tr, useT } from '@/lib/i18n';
import { useMemo, useState } from 'react';
import { encode } from 'uqr';
import { api, saveUrl } from '@/lib/api';
import { useQuery } from '@/lib/query';
import { useSession } from '@/lib/session';
import { fDate, fDateTime, ms, now } from '@/lib/time';
import type { Passkey, Security } from '@/lib/types';
import { createPasskey, passkeyError, passkeysSupported, type Challenge } from '@/lib/webauthn';
import { Button, Checkbox, Field } from './ui/controls';
import { Modal } from './ui/modal';
import { toast, toastError } from './ui/toast';

type Dialog = { kind: 'totp'; secret: string; uri: string } | { kind: 'codes'; codes: string[] } | { kind: 'totp-off' } | { kind: 'renew' } | { kind: 'add' } | { kind: 'rename'; key: Passkey } | { kind: 'drop'; key: Passkey } | null;

export function SecurityPanel() {
  const tx = useT();
  const { data: s, error, reload } = useQuery<Security>('security');
  const [d, setD] = useState<Dialog>(null), [busy, setBusy] = useState(false);
  const close = () => setD(null);
  if (!s) return <p className="line dim">{error ?? tx('loading')}</p>;
  const begin = async () => {
    setBusy(true);
    try { const r = await api<{ secret: string; otpauth_uri: string }>('POST', 'security/totp/begin'); setD({ kind: 'totp', secret: r.secret, uri: r.otpauth_uri }); } catch (e) { toastError(e); } finally { setBusy(false); }
  };
  const blocked = !s.passkeys_available ? (reasonText(s.passkeys_unavailable_reason) || tx('passkeys_unavailable')) : !passkeysSupported() ? tx('passkeys_browser') : null;
  return <>
    <div className="line"><span className="grow">{tx('two_factor')} <span className={s.totp_enabled ? 'registered' : 'warn'}>{s.totp_enabled ? tx('turned_on') : tx('turned_off')}</span></span>{s.totp_enabled ? <Button onClick={() => setD({ kind: 'totp-off' })}>{tx('turn_off')}</Button> : <Button kind="primary" busy={busy} onClick={() => void begin()}>{tx('set_up')}</Button>}</div>
    {s.totp_enabled && <div className="line"><span className="grow">{tx('recovery_code')} <span className={s.recovery_codes_left < 3 ? 'warn num' : 'num'}>{tx('codes_left', { n: s.recovery_codes_left })}</span></span><Button onClick={() => setD({ kind: 'renew' })}>{tx('make_again')}</Button></div>}
    <div className="line"><span className="grow">{tx('passkey')} <span className="num">{s.passkeys.length}</span></span><Button icon="plus" disabled={!!blocked} onClick={() => setD({ kind: 'add' })}>{tx('add')}</Button></div>
    {blocked && <p className="line dim">{blocked}</p>}
    <ul className="keys">{s.passkeys.map((k) => <li key={k.id}><span className="grow cut">{k.name}</span><span className="dim num" title={k.last_used_at ? tx('last_used', { time: fDateTime(ms(k.last_used_at)) }) : undefined}>{tx(k.last_used_at ? 'passkey_added_on' : 'passkey_added_unused', { date: fDate(ms(k.created_at)) })}</span><Button kind="ghost" icon="edit" aria-label={tx('rename_named', { name: k.name })} onClick={() => setD({ kind: 'rename', key: k })} /><Button kind="ghost" icon="trash" aria-label={tx('delete_named', { name: k.name })} onClick={() => setD({ kind: 'drop', key: k })} /></li>)}</ul>

    {d?.kind === 'totp' && <TotpSetup secret={d.secret} uri={d.uri} onClose={close} onDone={(codes) => { setD({ kind: 'codes', codes }); reload(); }} />}
    {d?.kind === 'codes' && <RecoveryCodes codes={d.codes} onClose={close} />}
    {d?.kind === 'totp-off' && <Modal title={tx('totp_off_title')} danger submit={tx('turn_off')} onClose={close} onSubmit={async () => { await api('DELETE', 'security/totp'); close(); reload(); toast(tx('totp_off_done')); }}><p>{tx('totp_off_text')}</p></Modal>}
    {d?.kind === 'renew' && <Modal title={tx('codes_again_title')} submit={tx('make_again')} onClose={close} onSubmit={async () => { const r = await api<{ recovery_codes: string[] }>('POST', 'security/recovery-codes'); setD({ kind: 'codes', codes: r.recovery_codes }); reload(); }}><p>{tx('codes_again_text')}</p></Modal>}
    {d?.kind === 'add' && <NamePasskey title={tx('add_passkey')} submit={tx('create')} initial="" hint={tx('passkey_name_hint')} onClose={close} onSave={async (name) => {
      const c = await api<Challenge>('POST', 'security/passkeys/options');
      let credential;
      try { credential = await createPasskey(c.options); } catch (e) { throw new Error(passkeyError(e)); }
      await api('POST', 'security/passkeys', { body: { challenge_id: c.challenge_id, name, credential } });
      close(); reload(); toast(tx('passkey_added'));
    }} />}
    {d?.kind === 'rename' && <NamePasskey title={tx('rename_passkey')} submit={tx('save')} initial={d.key.name} onClose={close} onSave={async (name) => { await api('PATCH', `security/passkeys/${d.key.id}`, { body: { name } }); close(); reload(); }} />}
    {d?.kind === 'drop' && <Modal title={tx('delete_passkey')} danger submit={tx('delete')} onClose={close} onSubmit={async () => { await api('DELETE', `security/passkeys/${d.key.id}`); close(); reload(); }}><p>{tx('delete_passkey_text', { name: d.key.name })}</p></Modal>}
  </>;
}

function NamePasskey({ title, submit, initial, hint, onClose, onSave }: { title: string; submit: string; initial: string; hint?: string; onClose: () => void; onSave: (n: string) => Promise<void> }) {
  const tx = useT();
  const [name, setName] = useState(initial);
  return <Modal title={title} submit={submit} invalid={!name.trim()} onClose={onClose} onSubmit={() => onSave(name.trim())}><Field label={tx('name')} autoFocus maxLength={60} placeholder={tx('passkey_example')} value={name} hint={hint} onChange={(e) => setName(e.target.value)} /></Modal>;
}

/** Drawn here: the secret must not reach any QR service. */
function Qr({ text }: { text: string }) {
  const tx = useT();
  const { path, size } = useMemo(() => {
    const q = encode(text, { ecc: 'M', border: 3 });
    return { size: q.size, path: q.data.flatMap((row, y) => row.map((on, x) => (on ? `M${x} ${y}h1v1h-1z` : ''))).join('') };
  }, [text]);
  return <svg className="qr" viewBox={`0 0 ${size} ${size}`} role="img" aria-label={tx('qr_alt')} shapeRendering="crispEdges"><rect width={size} height={size} fill="#fff" /><path d={path} fill="#000" /></svg>;
}
function TotpSetup({ secret, uri, onClose, onDone }: { secret: string; uri: string; onClose: () => void; onDone: (codes: string[]) => void }) {
  const tx = useT();
  const [code, setCode] = useState('');
  return (
    <Modal title={tx('totp_setup')} className="totp" submit={tx('turn_on')} invalid={!/^\s*(\d\s*){6}$/.test(code)} onClose={onClose} onSubmit={async () => onDone((await api<{ recovery_codes: string[] }>('POST', 'security/totp/confirm', { body: { code: code.replace(/\s/g, '') } })).recovery_codes)}>
      <div className="totp-body"><Qr text={uri} /><div>
        <p>{tx('totp_scan')}</p>
        <div className="secret"><code className="num">{secret.match(/.{1,4}/g)?.join(' ')}</code><Button icon="copy" aria-label={tx('copy_secret')} onClick={() => void copy(secret)} /></div>
        <Field label={tx('totp_enter')} className="code" inputMode="numeric" autoComplete="one-time-code" autoFocus maxLength={9} value={code} onChange={(e) => setCode(e.target.value)} />
      </div></div>
    </Modal>
  );
}
export async function copy(text: string) {
  try { await navigator.clipboard.writeText(text); toast(tr()('copied')); } catch { toast(tr()('copy_failed'), true); }
}
function RecoveryCodes({ codes, onClose }: { codes: string[]; onClose: () => void }) {
  const tx = useT();
  const { session } = useSession(), [kept, setKept] = useState(false);
  const save = () => {
    const url = URL.createObjectURL(new Blob([tx('codes_file', { user: session?.username ?? '', time: fDateTime(now()), codes: codes.join('\n') })], { type: 'text/plain' }));
    saveUrl(url, 'cctv-recovery-codes.txt');
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
  };
  // No way out but the button: these are never shown again.
  return (
    <Modal title={tx('recovery_code')} className="codes" submit={tx('close')} invalid={!kept} onSubmit={onClose} extra={<><Button icon="copy" onClick={() => void copy(codes.join('\n'))}>{tx('copy')}</Button><Button icon="down" onClick={save}>{tx('save_file')}</Button></>}>
      <p>{tx('codes_text')}</p>
      <ol className="num">{codes.map((c) => <li key={c}>{c}</li>)}</ol>
      <Checkbox checked={kept} onChange={setKept}>{tx('codes_kept')}</Checkbox>
    </Modal>
  );
}

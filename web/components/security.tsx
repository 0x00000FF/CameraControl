'use client';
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
  const { data: s, error, reload } = useQuery<Security>('security');
  const [d, setD] = useState<Dialog>(null), [busy, setBusy] = useState(false);
  const close = () => setD(null);
  if (!s) return <p className="line dim">{error ?? '불러오는 중'}</p>;
  const begin = async () => {
    setBusy(true);
    try { const r = await api<{ secret: string; otpauth_uri: string }>('POST', 'security/totp/begin'); setD({ kind: 'totp', secret: r.secret, uri: r.otpauth_uri }); } catch (e) { toastError(e); } finally { setBusy(false); }
  };
  const blocked = !s.passkeys_available ? (s.passkeys_unavailable_reason ?? '서버에서 패스키를 쓸 수 없습니다.') : !passkeysSupported() ? '이 브라우저나 접속 주소에서는 패스키를 만들 수 없습니다. HTTPS와 호스트 이름으로 접속하세요.' : null;
  return <>
    <div className="line"><span className="grow">2단계 인증 <span className={s.totp_enabled ? 'registered' : 'warn'}>{s.totp_enabled ? '켜짐' : '꺼짐'}</span></span>{s.totp_enabled ? <Button onClick={() => setD({ kind: 'totp-off' })}>끄기</Button> : <Button kind="primary" busy={busy} onClick={() => void begin()}>설정</Button>}</div>
    {s.totp_enabled && <div className="line"><span className="grow">복구 코드 <span className={s.recovery_codes_left < 3 ? 'warn num' : 'num'}>{s.recovery_codes_left}개 남음</span></span><Button onClick={() => setD({ kind: 'renew' })}>다시 만들기</Button></div>}
    <div className="line"><span className="grow">패스키 <span className="num">{s.passkeys.length}</span></span><Button icon="plus" disabled={!!blocked} onClick={() => setD({ kind: 'add' })}>추가</Button></div>
    {blocked && <p className="line dim">{blocked}</p>}
    <ul className="keys">{s.passkeys.map((k) => <li key={k.id}><span className="grow cut">{k.name}</span><span className="dim num" title={k.last_used_at ? `마지막 사용 ${fDateTime(ms(k.last_used_at))}` : undefined}>{fDate(ms(k.created_at))} 추가{k.last_used_at ? '' : ', 미사용'}</span><Button kind="ghost" icon="edit" aria-label={`${k.name} 이름 변경`} onClick={() => setD({ kind: 'rename', key: k })} /><Button kind="ghost" icon="trash" aria-label={`${k.name} 삭제`} onClick={() => setD({ kind: 'drop', key: k })} /></li>)}</ul>

    {d?.kind === 'totp' && <TotpSetup secret={d.secret} uri={d.uri} onClose={close} onDone={(codes) => { setD({ kind: 'codes', codes }); reload(); }} />}
    {d?.kind === 'codes' && <RecoveryCodes codes={d.codes} onClose={close} />}
    {d?.kind === 'totp-off' && <Modal title="2단계 인증 끄기" danger submit="끄기" onClose={close} onSubmit={async () => { await api('DELETE', 'security/totp'); close(); reload(); toast('2단계 인증을 껐습니다'); }}><p>비밀번호만으로 로그인할 수 있게 되고 남은 복구 코드는 무효가 됩니다.</p></Modal>}
    {d?.kind === 'renew' && <Modal title="복구 코드 다시 만들기" submit="다시 만들기" onClose={close} onSubmit={async () => { const r = await api<{ recovery_codes: string[] }>('POST', 'security/recovery-codes'); setD({ kind: 'codes', codes: r.recovery_codes }); reload(); }}><p>지금까지의 복구 코드는 모두 무효가 됩니다.</p></Modal>}
    {d?.kind === 'add' && <NamePasskey title="패스키 추가" submit="만들기" initial="" hint="기기나 보안 키를 알아볼 이름입니다." onClose={close} onSave={async (name) => {
      const c = await api<Challenge>('POST', 'security/passkeys/options');
      let credential;
      try { credential = await createPasskey(c.options); } catch (e) { throw new Error(passkeyError(e)); }
      await api('POST', 'security/passkeys', { body: { challenge_id: c.challenge_id, name, credential } });
      close(); reload(); toast('패스키를 추가했습니다');
    }} />}
    {d?.kind === 'rename' && <NamePasskey title="패스키 이름 변경" submit="저장" initial={d.key.name} onClose={close} onSave={async (name) => { await api('PATCH', `security/passkeys/${d.key.id}`, { body: { name } }); close(); reload(); }} />}
    {d?.kind === 'drop' && <Modal title="패스키 삭제" danger submit="삭제" onClose={close} onSubmit={async () => { await api('DELETE', `security/passkeys/${d.key.id}`); close(); reload(); }}><p>{d.key.name} 패스키로 더는 로그인할 수 없습니다. 기기에 저장된 패스키는 따로 지우세요.</p></Modal>}
  </>;
}

function NamePasskey({ title, submit, initial, hint, onClose, onSave }: { title: string; submit: string; initial: string; hint?: string; onClose: () => void; onSave: (n: string) => Promise<void> }) {
  const [name, setName] = useState(initial);
  return <Modal title={title} submit={submit} invalid={!name.trim()} onClose={onClose} onSubmit={() => onSave(name.trim())}><Field label="이름" autoFocus maxLength={60} placeholder="예: 내 휴대폰" value={name} hint={hint} onChange={(e) => setName(e.target.value)} /></Modal>;
}

/** Drawn here: the secret must not reach any QR service. */
function Qr({ text }: { text: string }) {
  const { path, size } = useMemo(() => {
    const q = encode(text, { ecc: 'M', border: 3 });
    return { size: q.size, path: q.data.flatMap((row, y) => row.map((on, x) => (on ? `M${x} ${y}h1v1h-1z` : ''))).join('') };
  }, [text]);
  return <svg className="qr" viewBox={`0 0 ${size} ${size}`} role="img" aria-label="인증 앱에 등록할 QR 코드" shapeRendering="crispEdges"><rect width={size} height={size} fill="#fff" /><path d={path} fill="#000" /></svg>;
}
function TotpSetup({ secret, uri, onClose, onDone }: { secret: string; uri: string; onClose: () => void; onDone: (codes: string[]) => void }) {
  const [code, setCode] = useState('');
  return (
    <Modal title="2단계 인증 설정" className="totp" submit="켜기" invalid={!/^\s*(\d\s*){6}$/.test(code)} onClose={onClose} onSubmit={async () => onDone((await api<{ recovery_codes: string[] }>('POST', 'security/totp/confirm', { body: { code: code.replace(/\s/g, '') } })).recovery_codes)}>
      <div className="totp-body"><Qr text={uri} /><div>
        <p>인증 앱으로 QR 코드를 읽거나 아래 비밀 키를 직접 넣으세요.</p>
        <div className="secret"><code className="num">{secret.match(/.{1,4}/g)?.join(' ')}</code><Button icon="copy" aria-label="비밀 키 복사" onClick={() => void copy(secret)} /></div>
        <Field label="앱에 나온 6자리 코드" className="code" inputMode="numeric" autoComplete="one-time-code" autoFocus maxLength={9} value={code} onChange={(e) => setCode(e.target.value)} />
      </div></div>
    </Modal>
  );
}
export async function copy(text: string) {
  try { await navigator.clipboard.writeText(text); toast('복사했습니다'); } catch { toast('이 접속 주소에서는 복사할 수 없습니다. 직접 선택해 복사하세요.', true); }
}
function RecoveryCodes({ codes, onClose }: { codes: string[]; onClose: () => void }) {
  const { session } = useSession(), [kept, setKept] = useState(false);
  const save = () => {
    const url = URL.createObjectURL(new Blob([`CCTV 복구 코드 (${session?.username ?? ''}, ${fDateTime(now())})\n코드마다 한 번만 쓸 수 있습니다.\n\n${codes.join('\n')}\n`], { type: 'text/plain' }));
    saveUrl(url, 'cctv-recovery-codes.txt');
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
  };
  // No way out but the button: these are never shown again.
  return (
    <Modal title="복구 코드" className="codes" submit="닫기" invalid={!kept} onSubmit={onClose} extra={<><Button icon="copy" onClick={() => void copy(codes.join('\n'))}>복사</Button><Button icon="down" onClick={save}>파일로 저장</Button></>}>
      <p>인증 앱을 쓸 수 없을 때 로그인하는 코드입니다. 지금 한 번만 보여 드립니다.</p>
      <ol className="num">{codes.map((c) => <li key={c}>{c}</li>)}</ol>
      <Checkbox checked={kept} onChange={setKept}>안전한 곳에 보관했습니다.</Checkbox>
    </Modal>
  );
}

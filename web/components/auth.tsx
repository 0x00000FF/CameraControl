'use client';
import { useEffect, useRef, useState } from 'react';
import { api, ApiError, Cancelled, setApiHooks } from '@/lib/api';
import { checkSession, sessionLost, sessionStore } from '@/lib/session';
import { Store, useStore } from '@/lib/store';
import type { Security, SignInResult } from '@/lib/types';
import { getPasskey, passkeyError, passkeysSupported, type Challenge } from '@/lib/webauthn';
import { Button, Field, RadioGroup } from './ui/controls';
import { Modal } from './ui/modal';

const reauthStore = new Store<{ resolve: () => void; reject: (e: unknown) => void } | null>(null);
let asking: Promise<void> | null = null;
setApiHooks({
  unauthorized: sessionLost,
  reauth: () => (asking ??= new Promise<void>((resolve, reject) => reauthStore.set({ resolve, reject })).finally(() => { asking = null; reauthStore.set(null); })),
});

/** Seconds until a throttled request may be repeated. */
function useThrottle() {
  const [until, setUntil] = useState(0), [left, setLeft] = useState(0);
  useEffect(() => {
    if (!until) return;
    const tick = () => { const n = Math.ceil((until - Date.now()) / 1000); setLeft(Math.max(0, n)); if (n <= 0) setUntil(0); };
    const t = setInterval(tick, 250);
    return () => clearInterval(t);
  }, [until]);
  return { left, note: (e: unknown) => { if (e instanceof ApiError && e.status === 429) { const s = e.retryAfter ?? 30; setLeft(s); setUntil(Date.now() + s * 1000); } } };
}

function PasskeyButton({ label, run }: { label: string; run: () => Promise<void> }) {
  const [busy, setBusy] = useState(false), [error, setError] = useState<string | null>(null);
  return <>
    <Button kind="primary" icon="key" className="wide" busy={busy} onClick={() => { setBusy(true); setError(null); run().catch((e: unknown) => setError(passkeyError(e))).finally(() => setBusy(false)); }}>{label}</Button>
    {error && <p role="alert" className="notice bad">{error}</p>}
  </>;
}

type Step = 'password' | 'totp' | 'recovery';
function SignIn() {
  const { session, owner } = useStore(sessionStore);
  const [username, setUsername] = useState(owner ?? ''), [password, setPassword] = useState(''), [code, setCode] = useState('');
  const [step, setStep] = useState<Step>('password'), [methods, setMethods] = useState<string[]>([]);
  const [passkey, setPasskey] = useState(false);
  const probe = useRef<{ at: number; challenge: Challenge } | null>(null);
  const throttle = useThrottle();
  useEffect(() => {
    if (!passkeysSupported()) return;
    // The server has no other way to say whether it takes passkeys before sign-in.
    api<Challenge>('POST', 'session/passkey/options', { keepSession: true }).then((challenge) => { probe.current = { at: Date.now(), challenge }; setPasskey(true); }, () => {});
  }, []);
  const byPasskey = async () => {
    const ready = probe.current && Date.now() - probe.current.at < 45_000 ? probe.current.challenge : await api<Challenge>('POST', 'session/passkey/options', { keepSession: true });
    probe.current = null;
    await api('POST', 'session/passkey', { body: { challenge_id: ready.challenge_id, credential: await getPasskey(ready.options) }, keepSession: true });
    await checkSession();
  };
  const submit = async () => {
    try {
      if (step === 'password') {
        const r = await api<SignInResult | undefined>('POST', 'session', { body: { username: username.trim(), password }, keepSession: true });
        if (r?.status === 'second_factor') { setMethods(r.methods); setCode(''); setStep(r.methods[0] ?? 'totp'); return; }
      } else await api('POST', `session/${step}`, { body: { code: step === 'totp' ? code.replace(/\s/g, '') : code.trim() }, keepSession: true });
    } catch (e) {
      throttle.note(e);
      if (step !== 'password' && e instanceof ApiError && e.code.includes('pending')) { setStep('password'); setPassword(''); }
      throw e;
    }
    setPassword('');
    await checkSession();
    if (sessionStore.get().phase !== 'ready') throw new Error('로그인했지만 세션이 유지되지 않았습니다. 브라우저의 쿠키 설정과 접속 주소(HTTPS)를 확인하세요.');
  };
  const wait = throttle.left > 0;
  return (
    <Modal title={owner ? '세션이 만료되었습니다' : `${session?.camera_name ?? 'CCTV'} 로그인`} className="auth" submit={wait ? `${throttle.left}초 뒤 다시` : step === 'password' ? '로그인' : '확인'} onSubmit={submit}
      invalid={wait || (step === 'password' ? !username.trim() || !password : step === 'totp' ? !/^\s*(\d\s*){6}$/.test(code) : code.trim().length < 6)}
      extra={step !== 'password' && <Button onClick={() => setStep('password')}>처음으로</Button>}>
      {step === 'password' ? <>
        {owner && <p className="dim">다시 로그인하면 보던 화면에서 이어집니다.</p>}
        {passkey && <><PasskeyButton label="패스키로 로그인" run={byPasskey} /><div className="or">또는 비밀번호</div></>}
        <Field label="사용자 이름" name="username" autoComplete="username" autoCapitalize="none" autoFocus={!owner} value={username} onChange={(e) => setUsername(e.target.value)} />
        <Field label="비밀번호" name="password" type="password" autoComplete="current-password" autoFocus={!!owner} value={password} onChange={(e) => setPassword(e.target.value)} />
      </> : <>
        {methods.length > 1 && <RadioGroup<Step> label="인증 방법" value={step} onChange={(s) => { setStep(s); setCode(''); }} options={[{ value: 'totp', label: '인증 앱' }, { value: 'recovery', label: '복구 코드' }]} />}
        {step === 'totp'
          ? <Field key="t" label="인증 앱의 6자리 코드" className="code" inputMode="numeric" autoComplete="one-time-code" autoFocus maxLength={9} value={code} onChange={(e) => setCode(e.target.value)} />
          : <Field key="r" label="복구 코드" className="code" autoComplete="off" autoCapitalize="none" autoFocus maxLength={40} value={code} hint="쓴 코드는 다시 쓸 수 없습니다." onChange={(e) => setCode(e.target.value)} />}
      </>}
    </Modal>
  );
}

function Setup() {
  const [token, setToken] = useState(''), [username, setUsername] = useState('admin'), [password, setPassword] = useState(''), [again, setAgain] = useState('');
  return (
    <Modal title="처음 설정" className="auth" submit="관리자 만들기" invalid={!token.trim() || !username.trim() || password.length < 10 || password !== again} onSubmit={async () => {
      await api('POST', 'setup', { body: { setup_token: token.trim(), username: username.trim(), password }, keepSession: true });
      await api('POST', 'session', { body: { username: username.trim(), password }, keepSession: true }).catch(() => {});
      await checkSession();
    }}>
      <Field label="설정 토큰" hint="API 서버 로그에 출력된 토큰입니다." autoComplete="off" autoFocus value={token} onChange={(e) => setToken(e.target.value)} />
      <Field label="관리자 이름" name="username" autoComplete="username" autoCapitalize="none" value={username} onChange={(e) => setUsername(e.target.value)} />
      <NewPassword {...{ password, again, setPassword, setAgain }} />
    </Modal>
  );
}
function NewPassword({ password, again, setPassword, setAgain }: { password: string; again: string; setPassword: (s: string) => void; setAgain: (s: string) => void }) {
  return <>
    <Field label="새 비밀번호" type="password" name="new-password" autoComplete="new-password" value={password} hint={`10자 이상 (현재 ${password.length}자)`} error={password && password.length < 10 ? `10자 이상이어야 합니다 (현재 ${password.length}자)` : null} onChange={(e) => setPassword(e.target.value)} />
    <Field label="새 비밀번호 확인" type="password" name="new-password-again" autoComplete="new-password" value={again} error={again && again !== password ? '비밀번호가 서로 다릅니다' : null} onChange={(e) => setAgain(e.target.value)} />
  </>;
}
export function PasswordModal({ onClose, onDone }: { onClose: () => void; onDone: () => void }) {
  const [current, setCurrent] = useState(''), [password, setPassword] = useState(''), [again, setAgain] = useState('');
  return (
    <Modal title="비밀번호 변경" className="auth" submit="변경" onClose={onClose} invalid={!current || password.length < 10 || password !== again} onSubmit={async () => {
      try { await api('PUT', 'password', { body: { current_password: current, new_password: password }, keepSession: true }); } catch (e) { if (e instanceof ApiError && e.status === 401) void checkSession(); throw e; }
      onDone();
    }}>
      <Field label="현재 비밀번호" type="password" name="current-password" autoComplete="current-password" autoFocus value={current} onChange={(e) => setCurrent(e.target.value)} />
      <NewPassword {...{ password, again, setPassword, setAgain }} />
      <p className="dim">다른 기기의 로그인은 모두 끊깁니다.</p>
    </Modal>
  );
}

function Reauth({ resolve, reject }: { resolve: () => void; reject: (e: unknown) => void }) {
  const [password, setPassword] = useState(''), [code, setCode] = useState('');
  const [sec, setSec] = useState<Security | null>(null);
  const throttle = useThrottle();
  useEffect(() => { api<Security>('GET', 'security').then(setSec, () => {}); }, []);
  const byPasskey = async () => {
    const c = await api<Challenge>('POST', 'security/reauth/options');
    await api('POST', 'security/reauth', { body: { challenge_id: c.challenge_id, credential: await getPasskey(c.options) }, keepSession: true });
    resolve();
  };
  return (
    <Modal title="다시 인증" className="auth" onClose={() => reject(new Cancelled())} submit={throttle.left ? `${throttle.left}초 뒤 다시` : '확인'} invalid={!password || throttle.left > 0 || (!!sec?.totp_enabled && !/^\s*(\d\s*){6}$/.test(code))} onSubmit={async () => {
      try { await api('POST', 'security/reauth', { body: { password, ...(sec?.totp_enabled && { code: code.replace(/\s/g, '') }) }, keepSession: true }); } catch (e) { throttle.note(e); if (e instanceof ApiError && e.status === 401) void checkSession(); throw e; }
      resolve();
    }}>
      <p className="dim">계정 보안을 바꾸려면 본인 확인이 필요합니다.</p>
      {sec && sec.passkeys_available && sec.passkeys.length > 0 && passkeysSupported() && <><PasskeyButton label="패스키로 확인" run={byPasskey} /><div className="or">또는 비밀번호</div></>}
      <Field label="비밀번호" type="password" name="password" autoComplete="current-password" autoFocus value={password} onChange={(e) => setPassword(e.target.value)} />
      {sec?.totp_enabled && <Field label="인증 앱의 6자리 코드" className="code" inputMode="numeric" autoComplete="one-time-code" maxLength={9} value={code} onChange={(e) => setCode(e.target.value)} />}
    </Modal>
  );
}

function Unreachable() {
  useEffect(() => { const t = setInterval(() => void checkSession(), 3000); return () => clearInterval(t); }, []);
  return <Modal title="서버에 연결할 수 없습니다" className="auth"><p>API 서버가 응답하지 않습니다. 서버와 네트워크를 확인하세요.</p><p className="dim">3초마다 다시 시도합니다.</p></Modal>;
}

/** Sign-in, first-run and re-authentication windows, above whatever page is open. */
export function AuthWindows() {
  const { phase } = useStore(sessionStore), reauth = useStore(reauthStore);
  useEffect(() => {
    void checkSession();
    // Another tab may have signed out or changed the timezone meanwhile.
    const f = () => { if (!document.hidden) void checkSession(); };
    document.addEventListener('visibilitychange', f);
    return () => document.removeEventListener('visibilitychange', f);
  }, []);
  return <>
    {reauth && phase === 'ready' && <Reauth {...reauth} />}
    {phase === 'signed-out' && <SignIn />}
    {phase === 'setup' && <Setup />}
    {phase === 'unreachable' && <Unreachable />}
  </>;
}

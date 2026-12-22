'use client';
import { useT } from '@/lib/i18n';
import { useEffect, useRef, useState } from 'react';
import { api, ApiError, Cancelled, setApiHooks } from '@/lib/api';
import { checkSession, sessionLost, sessionStore } from '@/lib/session';
import { Store, useStore } from '@/lib/store';
import type { Security, SignInResult } from '@/lib/types';
import { getPasskey, passkeyError, passkeysSupported, type Challenge } from '@/lib/webauthn';
import { LanguageMenu } from './language';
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
  const tx = useT();
  const { session, owner } = useStore(sessionStore);
  const [username, setUsername] = useState(owner ?? ''), [password, setPassword] = useState(''), [code, setCode] = useState('');
  const [step, setStep] = useState<Step>('password'), [methods, setMethods] = useState<string[]>([]);
  const [passkey, setPasskey] = useState(false), offered = session?.passkeys_available;
  const probe = useRef<{ at: number; challenge: Challenge } | null>(null);
  const throttle = useThrottle();
  useEffect(() => {
    if (!passkeysSupported() || !offered) return;
    // Refused while nobody has registered one.
    api<Challenge>('POST', 'session/passkey/options', { keepSession: true }).then((challenge) => { probe.current = { at: Date.now(), challenge }; setPasskey(true); }, () => {});
  }, [offered]);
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
    if (sessionStore.get().phase !== 'ready') throw new Error(tx('session_not_kept'));
  };
  const wait = throttle.left > 0;
  return (
    <Modal title={owner ? tx('session_expired') : tx('sign_in_to', { name: session?.camera_name ?? 'CCTV' })} className="auth" submit={wait ? tx('retry_in', { n: throttle.left }) : step === 'password' ? tx('sign_in') : tx('ok')} onSubmit={submit}
      invalid={wait || (step === 'password' ? !username.trim() || !password : step === 'totp' ? !/^\s*(\d\s*){6}$/.test(code) : code.trim().length < 6)}
      extra={step === 'password' ? <LanguageMenu /> : <Button onClick={() => setStep('password')}>{tx('start_over')}</Button>}>
      {step === 'password' ? <>
        {owner && <p className="dim">{tx('sign_in_resumes')}</p>}
        {passkey && <><PasskeyButton label={tx('passkey_sign_in')} run={byPasskey} /><div className="or">{tx('or_password')}</div></>}
        <Field label={tx('username')} name="username" autoComplete="username" autoCapitalize="none" autoFocus={!owner} value={username} onChange={(e) => setUsername(e.target.value)} />
        <Field label={tx('password')} name="password" type="password" autoComplete="current-password" autoFocus={!!owner} value={password} onChange={(e) => setPassword(e.target.value)} />
      </> : <>
        {methods.length > 1 && <RadioGroup<Step> label={tx('auth_method')} value={step} onChange={(s) => { setStep(s); setCode(''); }} options={[{ value: 'totp', label: tx('auth_app') }, { value: 'recovery', label: tx('recovery_code') }]} />}
        {step === 'totp'
          ? <Field key="t" label={tx('totp_code')} className="code" inputMode="numeric" autoComplete="one-time-code" autoFocus maxLength={9} value={code} onChange={(e) => setCode(e.target.value)} />
          : <Field key="r" label={tx('recovery_code')} className="code" autoComplete="off" autoCapitalize="none" autoFocus maxLength={40} value={code} hint={tx('code_once')} onChange={(e) => setCode(e.target.value)} />}
      </>}
    </Modal>
  );
}

function Setup() {
  const tx = useT();
  const [token, setToken] = useState(''), [username, setUsername] = useState('admin'), [password, setPassword] = useState(''), [again, setAgain] = useState('');
  return (
    <Modal title={tx('first_setup')} className="auth" extra={<LanguageMenu />} submit={tx('create_admin')} invalid={!token.trim() || !username.trim() || password.length < 10 || password !== again} onSubmit={async () => {
      await api('POST', 'setup', { body: { setup_token: token.trim(), username: username.trim(), password }, keepSession: true });
      await api('POST', 'session', { body: { username: username.trim(), password }, keepSession: true }).catch(() => {});
      await checkSession();
    }}>
      <Field label={tx('setup_token')} hint={tx('setup_token_hint')} autoComplete="off" autoFocus value={token} onChange={(e) => setToken(e.target.value)} />
      <Field label={tx('admin_name')} name="username" autoComplete="username" autoCapitalize="none" value={username} onChange={(e) => setUsername(e.target.value)} />
      <NewPassword {...{ password, again, setPassword, setAgain }} />
    </Modal>
  );
}
function NewPassword({ password, again, setPassword, setAgain }: { password: string; again: string; setPassword: (s: string) => void; setAgain: (s: string) => void }) {
  const tx = useT();
  return <>
    <Field label={tx('new_password')} type="password" name="new-password" autoComplete="new-password" value={password} hint={tx('password_length', { n: password.length })} error={password && password.length < 10 ? tx('password_short', { n: password.length }) : null} onChange={(e) => setPassword(e.target.value)} />
    <Field label={tx('new_password_again')} type="password" name="new-password-again" autoComplete="new-password" value={again} error={again && again !== password ? tx('password_mismatch') : null} onChange={(e) => setAgain(e.target.value)} />
  </>;
}
export function PasswordModal({ onClose, onDone }: { onClose: () => void; onDone: () => void }) {
  const tx = useT();
  const [current, setCurrent] = useState(''), [password, setPassword] = useState(''), [again, setAgain] = useState('');
  return (
    <Modal title={tx('change_password')} className="auth" submit={tx('change')} onClose={onClose} invalid={!current || password.length < 10 || password !== again} onSubmit={async () => {
      try { await api('PUT', 'password', { body: { current_password: current, new_password: password }, keepSession: true }); } catch (e) { if (e instanceof ApiError && e.status === 401) void checkSession(); throw e; }
      onDone();
    }}>
      <Field label={tx('current_password')} type="password" name="current-password" autoComplete="current-password" autoFocus value={current} onChange={(e) => setCurrent(e.target.value)} />
      <NewPassword {...{ password, again, setPassword, setAgain }} />
      <p className="dim">{tx('password_signs_out')}</p>
    </Modal>
  );
}

function Reauth({ resolve, reject }: { resolve: () => void; reject: (e: unknown) => void }) {
  const tx = useT();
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
    <Modal title={tx('reauth')} className="auth" onClose={() => reject(new Cancelled())} submit={throttle.left ? tx('retry_in', { n: throttle.left }) : tx('ok')} invalid={!password || throttle.left > 0 || (!!sec?.totp_enabled && !/^\s*(\d\s*){6}$/.test(code))} onSubmit={async () => {
      try { await api('POST', 'security/reauth', { body: { password, ...(sec?.totp_enabled && { code: code.replace(/\s/g, '') }) }, keepSession: true }); } catch (e) { throttle.note(e); if (e instanceof ApiError && e.status === 401) void checkSession(); throw e; }
      resolve();
    }}>
      <p className="dim">{tx('reauth_text')}</p>
      {sec && sec.passkeys_available && sec.passkeys.length > 0 && passkeysSupported() && <><PasskeyButton label={tx('passkey_confirm')} run={byPasskey} /><div className="or">{tx('or_password')}</div></>}
      <Field label={tx('password')} type="password" name="password" autoComplete="current-password" autoFocus value={password} onChange={(e) => setPassword(e.target.value)} />
      {sec?.totp_enabled && <Field label={tx('totp_code')} className="code" inputMode="numeric" autoComplete="one-time-code" maxLength={9} value={code} onChange={(e) => setCode(e.target.value)} />}
    </Modal>
  );
}

function Unreachable() {
  const tx = useT();
  useEffect(() => { const t = setInterval(() => void checkSession(), 3000); return () => clearInterval(t); }, []);
  return <Modal title={tx('server_unreachable')} className="auth" extra={<LanguageMenu />}><p>{tx('server_unreachable_text')}</p><p className="dim">{tx('retry_every_3')}</p></Modal>;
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

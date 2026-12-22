'use client';
import { useContext, useEffect, useState } from 'react';
import { call, problemText, toProblem, useGet, useT, Wizard, type Check, type Problem, type State } from '@/lib/install/wizard';
import { Button, Field } from '../ui/controls';
import { Icon } from '../ui/icon';
import { Copyable, Pane, Row } from './bits';

export function Landing({ state, onSignIn }: { state?: State; onSignIn: () => Promise<void> }) {
  const t = useT(), wizard = useContext(Wizard);
  const [again, setAgain] = useState(0);
  // Null until touched: signing in again must not undo what was chosen before.
  const [wish, setWish] = useState<boolean | null>(null), [failed, setFailed] = useState<Problem | null>(null);
  const existing = wish ?? state?.choices.existing ?? false;
  const choose = async (v: boolean) => {
    setWish(v);
    setFailed(null);
    if (wizard) try { wizard.setState(await call<State>('PUT', 'choices', { existing: v })); } catch (e) { setFailed(toProblem(e)); } finally { setWish(null); }
  };
  const checks = useGet<{ checks: Check[] }>(state ? 'checks' : null, again);
  const list = checks.data?.checks, blocked = !!list?.some((c) => c.level === 'blocking');
  return <>
    <div className="cols">
      <Pane title={t('product')}>
        <p className="lead">{t('product_about')}</p>
        <h3>{t('mode')}</h3>
        <Mode existing={existing} onChange={(v) => void choose(v)} />
        {failed && <p className="notice" role="alert">{problemText(t, failed)}</p>}
        {state ? <dl>
          <Row name={t('host')}>{state.host.name}</Row>
          <Row name={t('kind')}>{t(`kind_${state.kind}`)}</Row>
          <Row name={t('address')}><span className="num">{state.address}</span></Row>
          <Row name={t('timezone')}>{state.host.timezone}</Row>
        </dl> : <TokenForm onSignIn={async () => { if (wish !== null) await call('PUT', 'choices', { existing: wish }).catch(() => {}); await onSignIn(); }} />}
        <Parts />
      </Pane>
      {state && <Pane title={t('host_checks')} extra={<Button icon="refresh" busy={checks.loading} onClick={() => setAgain((n) => n + 1)}>{t('recheck')}</Button>}>
        {checks.error && <p className="notice" role="alert">{problemText(t, checks.error)}</p>}
        {!list && !checks.error && <p className="empty"><span className="spin" />{t('checking')}</p>}
        <ul className="checks">{list?.map((c) => <li key={c.id} className={c.level}>
          <Icon name={c.level === 'ok' ? 'check' : c.level === 'warning' ? 'minus' : 'close'} />
          <b>{(t as unknown as (k: string) => string)(`check_${c.id}`)}</b>
          <div><p>{problemText(t, c.result)}</p>{c.fix && <><span className="dim">{t('fix')}</span><Copyable text={c.fix} /></>}</div>
        </li>)}</ul>
        {blocked && <p className="notice" role="status">{t('blocked')}</p>}
      </Pane>}
    </div>
    <footer><span className="grow" />{state && <Button kind="primary" disabled={!list || blocked} onClick={() => wizard!.go('license')}>{t('next')}<Icon name="right" /></Button>}</footer>
  </>;
}

function Mode({ existing, onChange }: { existing: boolean; onChange: (existing: boolean) => void }) {
  const t = useT();
  const modes = [[false, t('mode_new'), t('mode_new_about')], [true, t('mode_existing'), t('mode_existing_about')]] as const;
  return <div role="radiogroup" aria-label={t('mode')} className="choices">{modes.map(([v, name, about]) => (
    <button key={name} type="button" role="radio" aria-checked={existing === v} onClick={() => { if (existing !== v) onChange(v); }}><span className="radio" aria-hidden="true" /><span className="grow"><b>{name}</b><span className="dim">{about}</span></span></button>
  ))}</div>;
}

function Parts() {
  const t = useT();
  const parts = [['HAProxy', t('part_haproxy'), true], ['Next.js', t('part_web'), true], ['cctv-server', t('part_api'), false], ['PostgreSQL 18', t('part_db'), false]] as const;
  return <>
    <h3>{t('parts')}</h3>
    <ul className="parts">{parts.map(([name, about, on]) => <li key={name}><b>{name}</b><span className="grow cut" title={about}>{about}</span><span className={on ? 'registered' : 'dim'}>{on ? t('running') : t('at_install')}</span></li>)}</ul>
  </>;
}

function TokenForm({ onSignIn }: { onSignIn: () => Promise<void> }) {
  const t = useT();
  const [token, setToken] = useState(''), [busy, setBusy] = useState(false), [error, setError] = useState<Problem | null>(null), [left, setLeft] = useState(0);
  useEffect(() => { if (!left) return; const timer = setTimeout(() => setLeft(left - 1), 1000); return () => clearTimeout(timer); }, [left]);
  const send = async () => {
    if (busy || left || !token.trim()) return;
    setBusy(true);
    setError(null);
    try { await call('POST', 'session', { token }); await onSignIn(); } catch (e) {
      const p = toProblem(e);
      if (p.code === 'throttled') setLeft(Number(p.params?.seconds ?? 5));
      setError(p);
    } finally { setBusy(false); }
  };
  const text = error && (error.code === 'throttled' ? (left ? problemText(t, { ...error, params: { seconds: left } }) : null) : problemText(t, error));
  return (
    <form className="token" noValidate onSubmit={(e) => { e.preventDefault(); void send(); }}>
      <Field label={t('token')} className="code" autoFocus autoComplete="off" autoCapitalize="none" maxLength={100} value={token} error={text} placeholder="0000-0000-0000-0000-0000-0000-0000-0000" onChange={(e) => { setToken(e.target.value); if (error?.code !== 'throttled') setError(null); }} />
      <Button type="submit" kind="primary" busy={busy} disabled={!token.trim() || left > 0}>{t('start')}</Button>
      <div className="where"><p className="dim">{t('token_where')}</p><Copyable text="docker compose logs installer" /><Copyable text="journalctl -u cctv-installer" /></div>
    </form>
  );
}

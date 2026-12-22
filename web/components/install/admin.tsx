'use client';
import { useState } from 'react';
import { Cancelled } from '@/lib/api';
import { call, problemText, toProblem, useT, useWizard, type Problem, type State } from '@/lib/install/wizard';
import { Button, Field } from '../ui/controls';
import { Icon } from '../ui/icon';
import { Modal } from '../ui/modal';
import { Notice, Pane, Row } from './bits';

export const MIN_PASSWORD = 10;
export const actionsOf = (kind: State['kind']) => (kind === 'compose' ? ['directories', 'config', 'images', 'database', 'admin', 'server', 'health'] as const : ['directories', 'database', 'config', 'admin', 'server', 'health'] as const);

export function PasswordModal({ onClose, onPassword }: { onClose: () => void; onPassword: (p: string) => Promise<void> | void }) {
  const t = useT();
  const [password, setPassword] = useState(''), [again, setAgain] = useState(''), [error, setError] = useState<Problem | null>(null);
  const length = [...password].length, short = length < MIN_PASSWORD, hint = t('password_length', { min: MIN_PASSWORD, n: length });
  const submit = async () => { try { await onPassword(password); } catch (e) { setError(toProblem(e)); throw new Cancelled(); } };
  return (
    <Modal title={t('password_set')} className="auth" submit={t('apply')} invalid={short || password !== again} onClose={onClose} onSubmit={submit}>
      <Field label={t('password_new')} type="password" name="new-password" autoComplete="new-password" autoFocus maxLength={256} value={password} hint={hint} error={password && short ? hint : null} onChange={(e) => setPassword(e.target.value)} />
      <Field label={t('password_again')} type="password" name="new-password-again" autoComplete="new-password" maxLength={256} value={again} error={again && again !== password ? t('password_differs') : null} onChange={(e) => setAgain(e.target.value)} />
      {error && <Notice problem={error} />}
    </Modal>
  );
}

export function AdminStep() {
  const t = useT(), { state, setState, go } = useWizard();
  const [username, setUsername] = useState(state.choices.username || 'admin'), [password, setPassword] = useState(''), [asking, setAsking] = useState(false), [confirming, setConfirming] = useState(false), [error, setError] = useState<Problem | null>(null);
  const c = state.choices, name = username.trim(), invalid = !name || [...name].length > 64;
  const confirm = async () => {
    setError(null);
    try { setState(await call<State>('PUT', 'choices', { username: name })); setConfirming(true); } catch (e) { setError(toProblem(e)); }
  };
  const start = async () => {
    try { await call('POST', 'run', { password }); setPassword(''); go('done'); setState(await call<State>('GET', 'state')); } catch (e) { setError(toProblem(e)); setConfirming(false); throw new Cancelled(); }
  };
  const summary = <dl className="summary">
    <Row name={t('step_data')}><span className="num path">{c.data_dir}</span></Row>
    <Row name={t('step_database')}><span className="num path">{c.database_dir}</span></Row>
    <Row name={t('step_admin')}>{name || '-'}</Row>
    <Row name={t('address')}><span className="num">{state.address}</span></Row>
    <Row name={t('kind')}>{t(`kind_${state.kind}`)}</Row>
    {state.host.user && <Row name={t('runs_as')}>{state.host.user}</Row>}
    <Row name={t('timezone')}>{state.host.timezone}</Row>
  </dl>;
  return <>
    <div className="cols">
      <Pane title={t('step_admin')}>
        <p className="lead">{t('admin_about')}</p>
        {error && <Notice problem={error} />}
        <div className="account">
          <Field label={t('username')} name="username" autoComplete="username" autoCapitalize="none" maxLength={64} value={username} error={invalid ? problemText(t, { code: 'invalid_name', message: '' }) : null} onChange={(e) => setUsername(e.target.value)} />
          <div className="field"><span>{t('password')}</span><div className="with"><Button icon="key" kind={password ? undefined : 'primary'} onClick={() => setAsking(true)}>{password ? t('password_change') : t('password_set')}</Button><span className={password ? 'registered' : 'warn'}>{password ? t('password_ready') : t('password_missing')}</span></div></div>
        </div>
        <h3>{t('install')}</h3>{summary}
      </Pane>
      <Pane title={t('plan')}>
        <ol className="tasks">{actionsOf(state.kind).map((a, i) => <li key={a}><i className="num">{i + 1}</i><div><b>{t(`act_${a}`)}</b><p className="dim">{t(`about_${a}`)}</p></div></li>)}</ol>
      </Pane>
    </div>
    <footer>
      <Button icon="left" onClick={() => go('database')}>{t('back')}</Button><span className="grow" />
      <Button kind="primary" disabled={!password || invalid} onClick={() => void confirm()}>{t('install')}<Icon name="right" /></Button>
    </footer>
    {asking && <PasswordModal onClose={() => setAsking(false)} onPassword={(p) => { setPassword(p); setAsking(false); }} />}
    {confirming && <Modal title={t('confirm')} className="confirm" submit={t('install_start')} onClose={() => setConfirming(false)} onSubmit={start}><p>{t('confirm_about')}</p>{summary}</Modal>}
  </>;
}

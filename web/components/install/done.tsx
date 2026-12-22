'use client';
import { useEffect, useRef, useState } from 'react';
import { Cancelled, saveUrl } from '@/lib/api';
import { adopts, call, toProblem, useGet, useT, useWizard, type Progress, type Problem, type State } from '@/lib/install/wizard';
import { Button, Checkbox, cx, Field } from '../ui/controls';
import { Icon } from '../ui/icon';
import { Modal } from '../ui/modal';
import { OldPasswordModal, PasswordModal } from './admin';
import { Copyable, Notice, Pane, Row } from './bits';

interface Line { seq: number; action: string; text: string }
interface Update { progress: Progress; log: Line[]; now: number }

const clock = (ms: number) => { const s = Math.max(0, Math.round(ms / 1000)); return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`; };

export function DoneStep() {
  const t = useT(), { state, setState, go, signOut } = useWizard();
  const [progress, setProgress] = useState(state.progress), [log, setLog] = useState<Line[]>([]), [now, setNow] = useState(0);
  const [error, setError] = useState<Problem | null>(null), [asking, setAsking] = useState(false), [stored, setStored] = useState(state.recovery_key === 'stored'), [closing, setClosing] = useState(false);
  const [askingKey, setAskingKey] = useState(false);
  const old = adopts(state.choices), label = (id: string) => (id === 'admin' && old ? 'adopt' : id);
  const skew = useRef(0);
  useEffect(() => {
    const events = new EventSource('/api/install/events');
    let last = '';
    events.onmessage = (e: MessageEvent<string>) => {
      const u = JSON.parse(e.data) as Update;
      skew.current = u.now - Date.now();
      setProgress(u.progress);
      // A new connection brings the whole log again.
      setLog((l) => { const seen = l.at(-1)?.seq ?? 0, first = u.log[0]?.seq ?? Infinity; return first <= seen ? u.log : u.log.length ? [...l, ...u.log].slice(-2000) : l; });
      if (last !== u.progress.state) { last = u.progress.state; void call<State>('GET', 'state').then(setState, (x: unknown) => { if (toProblem(x).code === 'token_needed') signOut(); }); }
    };
    const timer = setInterval(() => setNow(Date.now() + skew.current), 500);
    return () => { events.close(); clearInterval(timer); };
  }, [setState, signOut]);

  const retry = async (secret: { password?: string; recovery_key?: string } = {}) => { setError(null); await call('POST', 'run', { again: true, ...secret }); setAsking(false); setAskingKey(false); };
  const again = () => { retry().catch((e: unknown) => { const p = toProblem(e); if (p.code === 'password_needed') setAsking(true); else if (p.code === 'key_needed') setAskingKey(true); else setError(p); }); };
  // Each secret is kept by the server, so one missing after the other is asked for in turn.
  const giveKey = async (recovery_key: string) => { try { await retry({ recovery_key }); } catch (e) { if (toProblem(e).code !== 'password_needed') throw e; setAskingKey(false); setAsking(true); } };
  const finish = async () => {
    setClosing(true);
    try { await call('POST', 'finish', {}); } catch (e) { const p = toProblem(e); if (p.code === 'not_finished') { setClosing(false); setError(p); return; } }
    // The front leads to the console as soon as the installer is gone.
    for (let i = 0; i < 60; i++) {
      await new Promise((r) => setTimeout(r, 700));
      if (await fetch('/api/install', { cache: 'no-store' }).then((r) => r.status === 404, () => false)) break;
    }
    location.replace('/');
  };
  const done = progress.state === 'done', failed = progress.state === 'failed', needsKey = done && state.recovery_key === 'ready' && !stored;
  const states = { waiting: 'minus', running: 'refresh', failed: 'close', done: 'check' } as const;
  return <>
    <div className="cols">
      <Pane title={t('progress')} className="run">
        <p className={cx('lead', failed && 'bad', done && 'registered')} role="status">{done ? t('done') : failed ? t('failed') : t('installing')}</p>
        {error && <Notice problem={error} />}
        <ol className="tasks">{progress.actions.map((a) => <li key={a.id} className={a.state}>
          <i>{a.state === 'running' ? <span className="spin" /> : <Icon name={states[a.state]} />}</i>
          <div><b>{(t as unknown as (k: string) => string)(`act_${label(a.id)}`)}</b>
            {a.state === 'running' && <p className="dim">{(t as unknown as (k: string) => string)(`about_${label(a.id)}`)}</p>}
            {a.error && <Notice problem={a.error}>{a.error.code !== 'interrupted' && <p className="num detail">{a.error.message}</p>}</Notice>}
            {a.notes.map((n) => <Notice key={n.code} problem={n} warning />)}
          </div>
          <span className="dim num">{a.started ? clock((a.ended ?? Math.max(now, a.started)) - a.started) : t(`state_${a.state}`)}</span>
        </li>)}</ol>
      </Pane>
      {done ? <Result state={state} stored={stored} onStored={(v) => { setStored(v); if (v) void call('POST', 'recovery-key/stored', {}).catch(() => {}); }} /> : <Log lines={log} />}
    </div>
    <footer>
      {failed && !state.settled && <Button icon="left" onClick={() => go('landing')}>{t('change_choices')}</Button>}<span className="grow" />
      {needsKey && <span className="warn">{t('key_first')}</span>}{closing && <span className="dim">{t('closing')}</span>}
      {failed && <Button kind="primary" icon="reset" onClick={again}>{t('retry')}</Button>}
      {done && <Button kind="primary" busy={closing} disabled={needsKey} onClick={() => void finish()}>{t('open_console')}<Icon name="right" /></Button>}
    </footer>
    {asking && (old && !state.choices.reset_password ? <OldPasswordModal onClose={() => setAsking(false)} onPassword={(password) => retry({ password })} /> : <PasswordModal onClose={() => setAsking(false)} onPassword={(password) => retry({ password })} />)}
    {askingKey && <KeyModal onClose={() => setAskingKey(false)} onKey={giveKey} />}
  </>;
}

function KeyModal({ onClose, onKey }: { onClose: () => void; onKey: (key: string) => Promise<void> }) {
  const t = useT(), [key, setKey] = useState(''), [error, setError] = useState<Problem | null>(null);
  return <Modal title={t('old_key')} className="auth" submit={t('apply')} invalid={!key.trim()} onClose={onClose} onSubmit={async () => { try { await onKey(key.trim()); } catch (e) { setError(toProblem(e)); throw new Cancelled(); } }}>
    <Field label={t('old_key')} className="num" autoFocus autoComplete="off" autoCapitalize="characters" maxLength={200} value={key} hint={t('old_key_about')} onChange={(e) => setKey(e.target.value)} />
    {error && <Notice problem={error} />}
  </Modal>;
}

function Log({ lines }: { lines: Line[] }) {
  const t = useT(), ref = useRef<HTMLDivElement>(null), stick = useRef(true);
  useEffect(() => { const e = ref.current; if (e && stick.current) e.scrollTop = e.scrollHeight; }, [lines]);
  return <Pane title={t('log')} className="logpane"><div ref={ref} className="log num" role="log" aria-label={t('log')} tabIndex={0} onScroll={(e) => { const x = e.currentTarget; stick.current = x.scrollHeight - x.scrollTop - x.clientHeight < 40; }}>
    {lines.length ? lines.map((l) => <p key={l.seq}>{l.text}</p>) : <p className="dim">{t('log_empty')}</p>}
  </div></Pane>;
}

function Result({ state, stored, onStored }: { state: State; stored: boolean; onStored: (v: boolean) => void }) {
  const t = useT(), c = state.choices, compose = state.kind === 'compose';
  const answer = useGet<{ recovery_key: string | null }>(state.recovery_key === 'ready' ? 'recovery-key' : null);
  // Stays on screen after ticking, until the page is left.
  const key = answer.data?.recovery_key ?? null;
  const save = () => { const url = URL.createObjectURL(new Blob([`${key}\n`], { type: 'text/plain' })); saveUrl(url, t('key_file')); setTimeout(() => URL.revokeObjectURL(url), 1000); };
  const commands = compose
    ? [['c_start', 'docker compose up -d'], ['c_stop', 'docker compose down'], ['c_update', 'git pull && docker compose up -d --build'], ['c_logs', 'docker compose logs -f api']] as const
    : [['c_start', 'sudo systemctl start cctv cctv-web cctv-haproxy'], ['c_stop', 'sudo systemctl stop cctv-haproxy cctv-web cctv'], ['c_update', 'git pull && scripts/build.sh && sudo deploy/systemd/install.sh'], ['c_logs', 'journalctl -u cctv -f']] as const;
  return (
    <Pane title={t('done')}>
      {key && <div className="keybox"><h3><Icon name="key" />{t('key')}</h3><p>{t('key_about')}</p><Copyable text={key} wrap /><div className="with"><Button icon="down" onClick={save}>{t('key_download')}</Button><Checkbox checked={stored} disabled={stored} onChange={onStored}>{t('key_stored')}</Checkbox></div></div>}
      {state.recovery_key === 'lost' && <p className="notice warning">{t('key_lost')}</p>}
      <dl><Row name={t('address')}><Copyable text={state.address} /></Row></dl>
      <h3>{t('files')}</h3>
      <dl>
        <Row name={t('f_data')}><span className="num path">{c.data_dir}</span></Row>
        <Row name={t('f_database')}><span className="num path">{c.database_dir}</span></Row>
        <Row name={t('f_config')}><span className="num path">{compose ? `${state.host.repo}/deploy/local/config.toml` : '/etc/cctv/config.toml'}</span></Row>
        <Row name={t('f_secrets')}>{compose ? t('f_secrets_docker', { name: `${state.host.project}_secrets` }) : <span className="num path">/var/lib/cctv/face.key</span>}</Row>
      </dl>
      <h3>{t('commands')} <span className="dim">{t('commands_in', { path: state.host.repo })}</span></h3>
      <dl>{commands.map(([name, text]) => <Row key={name} name={t(name)}><Copyable text={text} /></Row>)}</dl>
      <h3>{t('next_steps')}</h3>
      <ul className="hints">{c.existing && <li>{t('n_retention')}</li>}<li>{t('n_camera')}</li><li>{t('n_totp')}</li>{state.address.startsWith('https://localhost') && <li>{t('n_remote')}</li>}</ul>
    </Pane>
  );
}

'use client';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { call, furthest, STEPS, toProblem, useT, useWizard, Wizard, type State, type Step } from '@/lib/install/wizard';
import { LanguageMenu } from '../language';
import { cx } from '../ui/controls';
import { Icon } from '../ui/icon';
import { AdminStep } from './admin';
import { DirectoryStep } from './directory';
import { DoneStep } from './done';
import { Landing } from './landing';
import { LicenseStep } from './license';
import { SourceStep } from './source';

const at = (): Step | null => STEPS.find((s) => `#${s}` === location.hash) ?? null;

/** The step is in the address, so the browser's own back button works too. */
export function InstallWizard() {
  const t = useT();
  const [state, setState] = useState<State | 'signed-out' | 'silent' | null>(null), [step, setStep] = useState<Step | null>(null);
  const load = useCallback(() => call<State>('GET', 'state').then(setState, (e: unknown) => setState(toProblem(e).code === 'token_needed' ? 'signed-out' : 'silent')), []);
  useEffect(() => { void load(); }, [load]);
  useEffect(() => {
    if (state !== 'silent') return;
    // The front decides where this address leads once the installer is gone.
    const timer = setInterval(() => { fetch('/install', { redirect: 'manual', cache: 'no-store' }).then((r) => { if (r.type === 'opaqueredirect') location.replace('/'); else void load(); }, () => {}); }, 2000);
    return () => clearInterval(timer);
  }, [state, load]);
  useEffect(() => {
    const read = () => setStep(at());
    read();
    addEventListener('hashchange', read);
    return () => removeEventListener('hashchange', read);
  }, []);
  const go = useCallback((s: Step) => { location.hash = s; setStep(s); }, []);
  // Stable: the last page's event stream hangs on it.
  const signOut = useCallback(() => setState('signed-out'), []);
  const ready = state !== null && typeof state === 'object';
  const limit = ready ? STEPS.indexOf(furthest(state)) : 0;
  const run = ready ? state.progress.state : 'waiting';
  // Without a step in the address, an interrupted run is what matters.
  const wanted = step ?? (run === 'failed' ? 'done' : 'landing');
  // A run in progress and a finished one leave nothing to choose.
  const now: Step = !ready ? 'landing' : run === 'running' || run === 'done' ? 'done' : STEPS[Math.min(limit, STEPS.indexOf(wanted))]!;
  const context = useMemo(() => ready ? { state, setState, go, signOut } : null, [ready, state, go, signOut]);
  const index = STEPS.indexOf(now);
  return (
    <div className="install">
      <title>{t('title')}</title>
      <header className="top">
        <Icon name="shield" /><b>{t('title')}</b>{ready && <span className="dim cut">{state.host.name}</span>}
        <span className="grow" /><span className="dim">{t('step_n', { n: index + 1, total: STEPS.length })}</span><LanguageMenu />
      </header>
      <nav aria-label={t('steps')}>
        <ol>{STEPS.map((s, i) => (
          <li key={s}><button type="button" aria-current={s === now ? 'step' : undefined} disabled={!ready || i > limit || (index === 5 && run !== 'failed' && i < 5)} onClick={() => go(s)} className={cx(i < index && 'past')}>
            <i className="num">{i < index ? <Icon name="check" /> : i + 1}</i><span>{t(`step_${s}`)}</span>
          </button></li>))}
        </ol>
      </nav>
      <main>
        {state === null ? <p className="empty">{t('loading')}</p>
          : state === 'silent' ? <p className="empty" role="status"><span className="spin" />{t('waiting_service')}</p>
          : !context ? <Landing onSignIn={load} />
          : <Wizard value={context}><Steps now={now} onSignIn={load} /></Wizard>}
      </main>
    </div>
  );
}

function Steps({ now, onSignIn }: { now: Step; onSignIn: () => Promise<void> }) {
  const { state } = useWizard();
  if (now === 'landing') return <Landing state={state} onSignIn={onSignIn} />;
  if (now === 'license') return <LicenseStep />;
  if (now === 'database' && state.choices.existing) return <SourceStep />;
  if (now === 'data' || now === 'database') return <DirectoryStep key={now} use={now} />;
  return now === 'admin' ? <AdminStep /> : <DoneStep />;
}

'use client';
import { useEffect, useState } from 'react';
import { request } from '@/lib/api';
import { call, toProblem, useT, useWizard, type Problem, type State } from '@/lib/install/wizard';
import { Button, Checkbox } from '../ui/controls';
import { Icon } from '../ui/icon';
import { Notice, Pane } from './bits';

export function LicenseStep() {
  const t = useT(), { state, setState, go } = useWizard();
  const [text, setText] = useState(''), [error, setError] = useState<Problem | null>(null);
  useEffect(() => { request('GET', 'install/license', { keepSession: true }).then((r) => r.text()).then(setText, (e: unknown) => setError(toProblem(e))); }, []);
  const agree = (licensed: boolean) => { call<State>('PUT', 'choices', { licensed }).then(setState, (e: unknown) => setError(toProblem(e))); };
  return <>
    <Pane title={t('license_text')}>
      <p className="lead">{t('license_about')}</p>
      {error && <Notice problem={error} />}
      <pre className="license" lang="en" tabIndex={0} aria-label={t('license_text')}>{text}</pre>
    </Pane>
    <footer>
      <Button icon="left" onClick={() => go('landing')}>{t('back')}</Button><span className="grow" />
      <Checkbox checked={state.choices.licensed} disabled={!text} onChange={agree}>{t('license_agree')}</Checkbox>
      <Button kind="primary" disabled={!state.choices.licensed} onClick={() => go('data')}>{t('next')}<Icon name="right" /></Button>
    </footer>
  </>;
}

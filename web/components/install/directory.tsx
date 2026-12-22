'use client';
import { useEffect, useState } from 'react';
import { call, problemText, toProblem, useGet, useT, useWizard, type Listing, type Problem, type Report, type State, type Use, type Volume } from '@/lib/install/wizard';
import { fBytes } from '@/lib/time';
import { Button, cx, Field } from '../ui/controls';
import { Icon } from '../ui/icon';
import { Modal } from '../ui/modal';
import { Notice, Pane, Row } from './bits';

const inside = (root: string, p: string) => p === root || p.startsWith(root.endsWith('/') ? root : `${root}/`);
const parentOf = (p: string) => p.slice(0, p.lastIndexOf('/')) || '/';
const join = (dir: string, name: string) => `${dir === '/' ? '' : dir}/${name}`;
/** 4000 kbit/s, the bitrate of a new installation, around the clock. */
const PER_DAY = 43.2e9;

/** What the server says about a directory; the last answer stays while the next is on its way. */
function useReport(use: Use, path: string) {
  const [s, set] = useState<{ of: string; report?: Report; error?: Problem }>({ of: '' });
  useEffect(() => {
    let alive = true;
    const timer = setTimeout(() => { call<Report>('POST', 'directory', { use, path }).then((report) => { if (alive) set({ of: path, report }); }, (e: unknown) => { if (alive) set({ of: path, error: toProblem(e) }); }); }, 120);
    return () => { alive = false; clearTimeout(timer); };
  }, [use, path]);
  return { ...s, current: s.of === path };
}

export function DirectoryStep({ use }: { use: Use }) {
  const t = useT(), { state, setState, go } = useWizard();
  const field = use === 'data' ? 'data_dir' : 'database_dir';
  const first = state.choices[field] ?? state.suggested[field] ?? '/';
  // `typed` is the text in the field; `at` the directory looked at.
  const [at, setAt] = useState(first), [typed, setTyped] = useState(first), [made, setMade] = useState<string[]>([]);
  const [naming, setNaming] = useState(false), [name, setName] = useState(''), [busy, setBusy] = useState(false), [error, setError] = useState<Problem | null>(null);
  const volumes = useGet<Volume[]>('volumes'), check = useReport(use, at);
  const missing = check.current && check.report?.exists === false;
  const list = useGet<Listing>(!check.current || missing || check.error ? null : `directories?path=${encodeURIComponent(at)}`);
  const open = (p: string) => { setAt(p); setTyped(p); setError(null); };
  const volume = volumes.data?.filter((v) => inside(v.path, at)).sort((a, b) => b.path.length - a.path.length)[0];
  const parts = at.split('/').filter(Boolean);
  // Folders named here do not exist before the installation.
  const planned = [...new Set([...made, first])].filter((p) => parentOf(p) === at && !list.data?.directories.some((d) => d.path === p) && p !== '/');
  const folders = missing || !list.data ? [] : list.data.directories;
  const report = check.report, good = check.current && !!report && !report.problems.length;
  const next = async () => {
    setBusy(true);
    setError(null);
    try { setState(await call<State>('PUT', 'choices', { [field]: at })); go(use === 'data' ? 'database' : 'admin'); } catch (e) { setError(toProblem(e)); } finally { setBusy(false); }
  };
  const bad = !name.trim() || name.includes('/') || ['.', '..'].includes(name.trim());
  return <>
    <Pane className="directory" title={t(`step_${use}`)} extra={<span className="dim cut">{t(`${use}_about`)}</span>}>
      <form className="pathbar" onSubmit={(e) => { e.preventDefault(); if (typed.trim()) open(typed.trim().replace(/(.)\/+$/, '$1')); }}>
        <Field label={t('path')} bare className="num grow" autoComplete="off" value={typed} onChange={(e) => setTyped(e.target.value)} />
        <Button type="submit" disabled={typed === at}>{t('path_go')}</Button>
        <Button icon="plus" disabled={!check.current || !!check.error || (missing && !!report?.problems.length)} onClick={() => { setName(''); setNaming(true); }}>{t('new_folder')}</Button>
      </form>
      <div className="browser">
        <ul className="vols" aria-label={t('disks')}>
          {volumes.data?.map((v) => <li key={v.path}><button type="button" aria-current={v === volume} onClick={() => open(v.path)}>
            <b className="num cut">{v.path}</b><span className="dim cut">{t(`kind_${v.kind}`)}{v.model && ` · ${v.model}`}</span>
            <svg width="100%" height="4" aria-hidden="true"><rect width={`${(1 - v.free / v.total) * 100}%`} height="4" /></svg>
            <span className="dim num">{t('free_of', { free: fBytes(v.free), total: fBytes(v.total) })}</span>
          </button></li>)}
          {!volumes.data && <li className="dim">{volumes.error ? problemText(t, volumes.error) : t('loading')}</li>}
        </ul>
        <div className="dirs">
          <nav aria-label={t('location')} className="num"><button type="button" onClick={() => open('/')}>/</button>{parts.map((p, i) => <span key={i}>{i > 0 && '/'}<button type="button" onClick={() => open(`/${parts.slice(0, i + 1).join('/')}`)}>{p}</button></span>)}</nav>
          <ul aria-label={t('folders')}>
            {at !== '/' && <li><button type="button" onClick={() => open(parentOf(at))}><Icon name="left" />{t('parent')}</button></li>}
            {planned.map((p) => <li key={p}><button type="button" onClick={() => open(p)}><Icon name="plus" /><span className="grow cut">{p.slice(p.lastIndexOf('/') + 1)}</span><span className="warn">{t('will_create')}</span></button></li>)}
            {folders.map((d) => <li key={d.path}><button type="button" className={cx(d.system && 'dim')} onClick={() => open(d.path)}><Icon name="folder" /><span className="grow cut">{d.name}</span>{d.system && <span className="dim">{t('system_folder')}</span>}</button></li>)}
            {missing ? <li className="dim none">{t('planned')}</li> : list.error ? <li className="bad none">{problemText(t, list.error)}</li> : list.data && !folders.length && !planned.length && <li className="dim none">{t('no_folders')}</li>}
          </ul>
        </div>
        <div className={cx('verdict', !check.current && 'stale')} aria-live="polite">
          <h3>{t('chosen')}</h3>
          <p className="num path">{report?.path ?? at}</p>
          {report && <dl>
            <Row name={t('folders')}>{report.exists ? t('exists') : t('will_create')}</Row>
            {report.volume && <><Row name={t('disk')}>{t(`kind_${report.volume.kind}`)} <span className="dim num">{report.volume.fs}</span></Row><Row name={t('space')}><span className="num">{t('free', { size: fBytes(report.volume.free) })}</span> <span className="dim num">{report.volume.path}</span></Row></>}
            {use === 'data' && report.volume && <Row name={t('fits')}>{t('fits_days', { n: Math.floor(report.volume.free / PER_DAY) })}</Row>}
            <Row name={t('write_test')}><span className={report.writable ? 'registered' : 'bad'}>{report.writable ? t('write_ok') : t('write_bad')}</span></Row>
          </dl>}
          {check.error && <Notice problem={check.error} />}
          {error && error.code !== report?.problems[0]?.code && <Notice problem={error} />}
          {report?.problems.map((p) => <Notice key={p.code} problem={p} />)}
          {report?.warnings.map((p) => <Notice key={p.code} problem={p} warning />)}
          {good && !report.warnings.length && <p className="notice good"><Icon name="check" />{t('folder_ok')}</p>}
        </div>
      </div>
    </Pane>
    <footer>
      <Button icon="left" onClick={() => go(use === 'data' ? 'license' : 'data')}>{t('back')}</Button><span className="grow" /><span className="num cut picked">{at}</span>
      <Button kind="primary" busy={busy} disabled={!good} onClick={() => void next()}>{t('next')}<Icon name="right" /></Button>
    </footer>
    {naming && <Modal title={t('new_folder')} submit={t('create')} invalid={bad} onClose={() => setNaming(false)} onSubmit={() => { const p = join(at, name.trim()); setMade((m) => [...m, p]); setNaming(false); open(p); }}>
      <Field label={t('new_folder_in', { path: at })} hint={t('planned')} autoFocus autoComplete="off" maxLength={100} value={name} onChange={(e) => setName(e.target.value)} />
    </Modal>}
  </>;
}

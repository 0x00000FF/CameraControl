'use client';
import { useEffect, useState } from 'react';
import { createPortal } from 'react-dom';
import { call, problemText, toProblem, useGet, useT, useWizard, type Listing, type Problem, type Report, type State, type Use, type Volume } from '@/lib/install/wizard';
import { fBytes } from '@/lib/time';
import { Button, Checkbox, cx, Field } from '../ui/controls';
import { Icon } from '../ui/icon';
import { Modal } from '../ui/modal';
import { Notice, Pane, Row } from './bits';

const inside = (root: string, p: string) => p === root || p.startsWith(root.endsWith('/') ? root : `${root}/`);
const parentOf = (p: string) => p.slice(0, p.lastIndexOf('/')) || '/';
const join = (dir: string, name: string) => `${dir === '/' ? '' : dir}/${name}`;
/** 4000 kbit/s, the bitrate of a new installation, around the clock. */
const PER_DAY = 43.2e9;

/** What the server says about a directory; the last answer stays while the next is on its way. */
function useReport(use: Use, path: string, mode: string) {
  const [s, set] = useState<{ of: string; report?: Report; error?: Problem }>({ of: '' });
  // The verdict also depends on the kind of installation and the source.
  const of = `${mode} ${path}`;
  useEffect(() => {
    let alive = true;
    const timer = setTimeout(() => { call<Report>('POST', 'directory', { use, path }).then((report) => { if (alive) set({ of, report }); }, (e: unknown) => { if (alive) set({ of, error: toProblem(e) }); }); }, 120);
    return () => { alive = false; clearTimeout(timer); };
  }, [use, path, of]);
  return { ...s, current: s.of === of };
}

/** Disks, folders and a verdict on the folder looked at. `onPick` gets the path once it may be used, else null. */
export function FolderBrowser({ use, first, error, onPick }: { use: Use; first: string; error?: Problem | null; onPick: (path: string | null, report?: Report) => void }) {
  const t = useT(), { state, setState } = useWizard(), c = state.choices;
  // `typed` is the text in the field; `at` the directory looked at.
  const [at, setAt] = useState(first), [typed, setTyped] = useState(first), [made, setMade] = useState<string[]>([]), [naming, setNaming] = useState(false), [name, setName] = useState('');
  const volumes = useGet<Volume[]>('volumes'), check = useReport(use, at, `${c.existing} ${c.source}`), report = check.report;
  const missing = check.current && report?.exists === false;
  const list = useGet<Listing>(!check.current || missing || check.error ? null : `directories?path=${encodeURIComponent(at)}`);
  const open = (p: string) => { setAt(p); setTyped(p); };
  const visit = () => { if (typed.trim()) open(typed.trim().replace(/(.)\/+$/, '$1')); };
  const volume = volumes.data?.filter((v) => inside(v.path, at)).sort((a, b) => b.path.length - a.path.length)[0];
  const parts = at.split('/').filter(Boolean);
  // Folders named here do not exist before the installation.
  const planned = [...new Set([...made, first])].filter((p) => p !== '/' && parentOf(p) === at && !list.data?.directories.some((d) => d.path === p));
  const folders = missing || !list.data ? [] : list.data.directories;
  const consent = report?.warnings.some((p) => p.code === 'change_owner') && !c.change_owner;
  const good = check.current && !!report && !report.problems.length && !consent;
  useEffect(() => { onPick(good ? at : null, report); }, [good, at, report, onPick]);
  const bad = !name.trim() || name.includes('/') || ['.', '..'].includes(name.trim());
  const change = (body: object) => { void call<State>('PUT', 'choices', body).then(setState, () => {}); };
  return <>
    <div className="pathbar">
      <Field label={t('path')} bare className="num grow" autoComplete="off" value={typed} onChange={(e) => setTyped(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter' && !e.nativeEvent.isComposing) { e.preventDefault(); visit(); } }} />
      <Button disabled={typed === at} onClick={visit}>{t('path_go')}</Button>
      <Button icon="plus" disabled={!check.current || !!check.error || (missing && !!report?.problems.length)} onClick={() => { setName(''); setNaming(true); }}>{t('new_folder')}</Button>
    </div>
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
          {report.found && <><Row name={t('period')}>{report.found.first && report.found.last ? <span className="num">{t('period_days', { first: report.found.first, last: report.found.last })}</span> : t('no_recordings')}</Row><Row name={t('backups')}><span className="num">{t('backups_n', { n: report.found.backups })}</span></Row></>}
        </dl>}
        {check.error && <Notice problem={check.error} />}
        {error && error.code !== report?.problems[0]?.code && <Notice problem={error} />}
        {report?.problems.map((p) => <Notice key={p.code} problem={p}>{p.code === 'footage_found' && <Button onClick={() => { void call<State>('PUT', 'choices', { existing: true }).then(() => call<State>('PUT', 'choices', { data_dir: at })).then(setState, () => {}); }}>{t('switch_existing')}</Button>}</Notice>)}
        {report?.warnings.map((p) => <Notice key={p.code} problem={p} warning>{p.code === 'change_owner' && <Checkbox checked={c.change_owner} onChange={(v) => change({ change_owner: v })}>{t('change_owner', { user: state.host.user ?? '' })}</Checkbox>}</Notice>)}
        {report?.owner && report.owner !== state.host.user && <p className="notice warning">{t('owner_as', { user: report.owner })}</p>}
        {good && !report.warnings.length && <p className="notice good"><Icon name="check" />{t('folder_ok')}</p>}
      </div>
    </div>
    {naming && createPortal(<Modal title={t('new_folder')} submit={t('create')} invalid={bad} onClose={() => setNaming(false)} onSubmit={() => { const p = join(at, name.trim()); setMade((m) => [...m, p]); setNaming(false); open(p); }}>
      <Field label={t('new_folder_in', { path: at })} hint={t('planned')} autoFocus autoComplete="off" maxLength={100} value={name} onChange={(e) => setName(e.target.value)} />
    </Modal>, document.body)}
  </>;
}

export function DirectoryStep({ use }: { use: Use }) {
  const t = useT(), { state, setState, go } = useWizard();
  const field = use === 'data' ? 'data_dir' : 'database_dir';
  const [at, setAt] = useState<string | null>(null), [busy, setBusy] = useState(false), [error, setError] = useState<Problem | null>(null);
  const next = async () => {
    setBusy(true);
    setError(null);
    try { setState(await call<State>('PUT', 'choices', { [field]: at })); go(use === 'data' ? 'database' : 'admin'); } catch (e) { setError(toProblem(e)); } finally { setBusy(false); }
  };
  return <>
    <Pane className="directory" title={t(`step_${use}`)} extra={<span className="dim cut">{use === 'data' && state.choices.existing ? t('data_existing_about') : t(`${use}_about`)}</span>}>
      <FolderBrowser use={use} first={state.choices[field] ?? state.suggested[field] ?? '/'} error={error} onPick={setAt} />
    </Pane>
    <footer>
      <Button icon="left" onClick={() => go(use === 'data' ? 'license' : 'data')}>{t('back')}</Button><span className="grow" /><span className="num cut picked">{at}</span>
      <Button kind="primary" busy={busy} disabled={!at} onClick={() => void next()}>{t('next')}<Icon name="right" /></Button>
    </footer>
  </>;
}

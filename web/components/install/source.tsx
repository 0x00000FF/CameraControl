'use client';
import { useCallback, useEffect, useRef, useState } from 'react';
import { Cancelled } from '@/lib/api';
import { currentLocale } from '@/lib/i18n';
import { call, problemText, toProblem, useT, useWizard, type Contents, type Inspection, type Problem, type Source, type State } from '@/lib/install/wizard';
import { fBytes } from '@/lib/time';
import { Button, Checkbox, cx, Field } from '../ui/controls';
import { Icon } from '../ui/icon';
import { Modal } from '../ui/modal';
import { Select } from '../ui/select';
import { Notice, Pane, Row } from './bits';
import { FolderBrowser } from './directory';

/** Keeps an answer for the chosen source coming; `wanted` names that source, null if it is incomplete. */
function useInspection(wanted: string | null) {
  const [seen, setSeen] = useState<{ of: string; got: Inspection } | null>(null), [error, setError] = useState<Problem | null>(null), [turn, setTurn] = useState(0);
  const start = useCallback(async (recovery_key?: string) => {
    setError(null);
    try { await call('POST', 'inspection', { recovery_key }); } catch (e) { const p = toProblem(e); if (p.code !== 'running') setError(p); }
    setTurn((n) => n + 1);
  }, []);
  useEffect(() => {
    if (!wanted) return;
    let alive = true, timer = 0;
    const step = async () => {
      try {
        const got = await call<Inspection>('GET', 'inspection');
        if (!alive) return;
        const running = got.progress.state === 'running';
        // One about something else may still be at work; it has to end first.
        if (!got.current && !running) await call('POST', 'inspection', {});
        else setSeen({ of: wanted, got });
        if (alive && (running || !got.current)) timer = window.setTimeout(() => void step(), 1000);
      } catch (e) { if (alive) setError(toProblem(e)); }
    };
    void step();
    return () => { alive = false; clearTimeout(timer); };
  }, [wanted, turn]);
  return { got: seen?.of === wanted ? seen.got : null, error, start };
}

/** The database step when existing data is taken over. */
export function SourceStep() {
  const t = useT(), { state, setState, go } = useWizard(), c = state.choices;
  const [picking, setPicking] = useState(false), [error, setError] = useState<Problem | null>(null), [folder, setFolder] = useState<string | null>(null), [key, setKey] = useState('');
  const [backups, setBackups] = useState<Contents['backups']>([]), tried = useRef(false), [passed, setPassed] = useState<Problem | null>(null);
  const put = useCallback(async (body: object) => {
    try { setState(await call<State>('PUT', 'choices', body)); setError(null); return null; } catch (e) { const p = toProblem(e); setError(p); return p; }
  }, [setState]);
  const olds = state.suggested.old_databases, source = c.source;
  const wanted = source === 'database' ? c.database_dir && `d ${c.database_dir}` : source === 'backup' ? c.backup && `b ${c.backup}` : 'f';
  const { got, error: failure, start } = useInspection(wanted);
  const found = got?.found ?? null, db = found?.database ?? null, running = !!wanted && !failure && (!got || got.progress.state === 'running');
  const broken = failure ?? (got?.current && !running ? got.progress.actions.find((a) => a.error)?.error : null) ?? null;
  // Stays known while another source is looked at.
  if (found && backups !== found.backups) setBackups(found.backups);
  const pick = useCallback(async (to: Source, list: Contents['backups']) => {
    if (to === 'footage') return put({ source: to });
    if (to === 'backup') { const best = list.find((b) => b.ok) ?? list[0]; return best ? put({ source: to, backup: best.name }) : null; }
    let problem: Problem | null = null;
    for (const database_dir of olds) { problem = await put({ source: to, database_dir }); if (!problem) return null; }
    return problem;
  }, [put, olds]);
  useEffect(() => {
    if (!found) return;
    // The best source there is; recordings alone are never chosen silently.
    if (source || tried.current) return;
    tried.current = true;
    void (async () => {
      const problem = olds.length ? await pick('database', []) : null;
      if (olds.length && !problem) return;
      setPassed(problem);
      if (found.backups.some((b) => b.ok)) await pick('backup', found.backups);
    })();
  }, [found, source, olds, pick]);
  const choose = async (id: Source) => {
    if (id === source) return;
    setPassed(null);
    if (id !== 'database') { await pick(id, backups); return; }
    // Without a usable one found, the picker asks for it.
    const problem = await pick(id, backups);
    if (problem || !olds.length) { await put({ source: id }); setPassed(problem); }
  };
  const when = (at: string) => new Intl.DateTimeFormat(currentLocale(), { dateStyle: 'medium', timeStyle: 'short', timeZone: state.host.timezone }).format(new Date(at));
  const usable = !source ? false : source === 'footage' ? !!found : !!db && !db.newer && (!db.encrypted || c.drop_encrypted || !!got?.key_ok);
  const sources = [
    ['database', t('source_database'), t('source_database_about'), olds[0] ?? t('none_found')],
    ['backup', t('source_backup'), t('source_backup_about'), backups.length ? t('backups_n', { n: backups.length }) : t('none_found')],
    ['footage', t('source_footage'), t('source_footage_about'), found ? t('recordings_n', { n: found.recordings.count, size: fBytes(found.recordings.bytes) }) : ''],
  ] as const;
  const purpose = c.source === 'database' ? t('old_database') : t('new_database');
  return <>
    <div className="cols">
      <Pane title={t('source')}>
        {error && <Notice problem={error} />}
        {passed && !error && <div className="notice warning"><span className="num path">{olds[0]}</span><br />{problemText(t, passed)}</div>}
        <div role="radiogroup" aria-label={t('source')} className="choices">{sources.map(([id, name, about, detail]) => (
          <button key={id} type="button" role="radio" aria-checked={c.source === id} disabled={running || (id === 'backup' && !backups.length)} onClick={() => void choose(id)}><span className="radio" aria-hidden="true" /><span className="grow"><b>{name}</b><span className="dim">{about}</span></span><span className="num dim cut">{detail}</span></button>
        ))}</div>
        {c.source && <dl>
          {c.source === 'backup' && backups.length > 0 && <Row name={t('backup')}><Select label={t('backup')} value={c.backup} options={backups.map((b) => ({ value: b.name, label: when(b.at), hint: b.ok ? fBytes(b.bytes) : t('backup_bad') }))} disabled={running} onChange={(backup) => void put({ backup })} /></Row>}
          <Row name={purpose}><div className="with"><span className={cx('num path grow', !c.database_dir && 'warn')}>{c.database_dir ?? t('not_chosen')}</span><Button icon="folder" disabled={running} onClick={() => { setFolder(null); setPicking(true); }}>{t('choose_folder')}</Button></div></Row>
        </dl>}
        {c.source === 'footage' && <p className="notice warning">{t('source_loss')}</p>}
        <p className="notice warning">{t('retention_paused')}</p>
      </Pane>
      <Pane title={t('found')} extra={!running && broken && <Button icon="refresh" onClick={() => void start()}>{t('recheck')}</Button>}>
        {running && <><p className="lead">{t('inspecting')}</p><ol className="tasks">{got?.progress.actions.map((a) => <li key={a.id} className={a.state}><i>{a.state === 'running' ? <span className="spin" /> : <Icon name={a.state === 'done' ? 'check' : 'minus'} />}</i><div><b>{a.id === 'images' ? t('inspect_images') : t('inspect_inspect')}</b></div></li>)}</ol><p className="num dim last cut">{got?.last}</p></>}
        {!running && broken && <><p className="lead bad">{t('inspect_failed')}</p><Notice problem={broken} /></>}
        {found && !running && <dl>
          <Row name={t('recordings')}><span className="num">{t('recordings_n', { n: found.recordings.count, size: fBytes(found.recordings.bytes) })}</span></Row>
          {db && c.source !== 'footage' && <>
            <Row name={t('people')}><span className="num">{t('count_people', { n: db.people })}</span></Row><Row name={t('passages')}><span className="num">{t('count', { n: db.passages })}</span></Row>
            <Row name={t('administrators')}>{db.administrators.join(', ') || '-'}</Row><Row name={t('schema')}><span className="num">{String(db.schema)}</span></Row>
          </>}
        </dl>}
        {found && !db && !running && source && source !== 'footage' && <Notice problem={{ code: source === 'database' ? 'database_empty' : 'database_damaged', message: '' }} />}
        {db?.newer && <Notice problem={{ code: 'database_newer', message: '' }} />}
        {db && !db.newer && !running && c.source !== 'footage' && <>
          <h3><Icon name="key" />{t('old_key')}</h3>
          {!db.encrypted ? <p className="lead">{t('not_encrypted')}</p> : <>
            <p className="lead">{t('old_key_about')}</p>
            <form className="oldkey" onSubmit={(e) => { e.preventDefault(); if (key.trim()) void start(key.trim()); }}>
              <Field label={t('old_key')} bare className="num" autoComplete="off" autoCapitalize="characters" maxLength={200} disabled={c.drop_encrypted} value={key} error={db.recovery_key_ok === false ? t('key_wrong') : null} onChange={(e) => setKey(e.target.value)} />
              <Button type="submit" disabled={!key.trim() || c.drop_encrypted}>{t('key_check')}</Button>
            </form>
            {got?.key_ok && <p className="notice good"><Icon name="check" />{t('key_right')}</p>}
            {!got?.key_ok && <div className="nokey"><Checkbox checked={c.drop_encrypted} onChange={(v) => void put({ drop_encrypted: v })}>{t('drop')}</Checkbox><p className={c.drop_encrypted ? 'notice' : 'dim'}>{t('drop_about')}</p></div>}
          </>}
        </>}
      </Pane>
    </div>
    <footer>
      <Button icon="left" onClick={() => go('data')}>{t('back')}</Button><span className="grow" />
      <Button kind="primary" disabled={running || !usable || !c.database_dir} onClick={() => { const first = db?.administrators[0]; if (first && source !== 'footage' && !db.administrators.includes(c.username ?? '')) void put({ username: first }).then((p) => { if (!p) go('admin'); }); else go('admin'); }}>{t('next')}<Icon name="right" /></Button>
    </footer>
    {picking && <Modal title={purpose} className="folder" submit={t('use_folder')} invalid={!folder} onClose={() => setPicking(false)} onSubmit={async () => {
      try { setState(await call<State>('PUT', 'choices', { database_dir: folder })); setError(null); setPicking(false); } catch (e) { setError(toProblem(e)); throw new Cancelled(); }
    }}><FolderBrowser use="database" first={c.database_dir ?? (c.source === 'database' ? olds[0] : state.suggested.database_dir) ?? '/'} error={error} onPick={setFolder} /></Modal>}
    <span className="sr" role="status">{error ? problemText(t, error) : ''}</span>
  </>;
}

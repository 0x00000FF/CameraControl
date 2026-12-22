'use client';
import { useT } from '@/lib/i18n';
import { useState } from 'react';
import { api } from '@/lib/api';
import { useQuery } from '@/lib/query';
import { fBytes } from '@/lib/time';
import type { Directory, Volume } from '@/lib/types';
import { Button, cx, Field } from './ui/controls';
import { Icon } from './ui/icon';
import { Modal } from './ui/modal';

const inside = (root: string, p: string) => p === root || p.startsWith(root.endsWith('/') ? root : `${root}/`);
/** The most deeply mounted disk holding `path`. */
export const volumeOf = (l: Volume[] | undefined, path: string | null) => (path ? l?.filter((v) => inside(v.path, path)).sort((a, b) => b.path.length - a.path.length)[0] : undefined);

export function DirectoryPicker({ value, onPick, onClose }: { value: string | null; onPick: (path: string) => void; onClose: () => void }) {
  const tx = useT();
  const volumes = useQuery<Volume[]>('settings/storage/volumes');
  const [at, setAt] = useState<string | null>(value), [naming, setNaming] = useState(false), [name, setName] = useState(''), [ok, setOk] = useState<Record<string, boolean>>({});
  const path = at ?? volumes.data?.[0]?.path ?? null, dirs = useQuery<Directory[]>(path ? 'settings/storage/directories' : null, { path });
  const vol = volumeOf(volumes.data, path), top = volumes.data?.filter((v) => path && inside(v.path, path)).sort((a, b) => a.path.length - b.path.length)[0]?.path;
  const parts = path && top ? path.slice(top.length).split('/').filter(Boolean) : [];
  const writable = path !== null && (ok[path] ?? (path === vol?.path ? vol.writable : true));
  const go = (d: Directory) => { setOk((o) => ({ ...o, [d.path]: d.writable })); setAt(d.path); };
  const bad = !name.trim() || /[/\0]/.test(name) || name.trim() === '.' || name.trim() === '..';
  return (
    <>
    <Modal title={tx('pick_folder_title')} className="picker" submit={tx('use_folder')} invalid={!path || !writable} onClose={onClose} onSubmit={() => onPick(path!)} extra={<Button icon="plus" disabled={!writable} onClick={() => { setName(''); setNaming(true); }}>{tx('new_folder')}</Button>}>
      <ul className="vols" aria-label={tx('disk')}>{volumes.data?.map((v) => <li key={v.path}><button type="button" aria-current={v === vol} onClick={() => setAt(v.path)}><b className="num cut">{v.path}</b><span className="dim num">{tx('free_left', { size: fBytes(v.free_bytes) })}</span><svg width="100%" height="4" aria-hidden="true"><rect width={`${(1 - v.free_bytes / v.total_bytes) * 100}%`} height="4" /></svg>{!v.writable && <span className="bad">{tx('not_writable')}</span>}</button></li>)}{!volumes.data && <li className="dim">{volumes.error ?? tx('loading')}</li>}</ul>
      <div className="dirs">
        <nav aria-label={tx('current_folder')} className="num">{top && <button type="button" onClick={() => setAt(top)}>{top}</button>}{parts.map((p, i) => <span key={i}>/<button type="button" onClick={() => setAt(`${top}/${parts.slice(0, i + 1).join('/')}`)}>{p}</button></span>)}</nav>
        <ul aria-label={tx('folder')}>
          {path !== top && path && <li><button type="button" onClick={() => setAt(path.slice(0, path.lastIndexOf('/')) || '/')}><Icon name="left" />{tx('parent_folder')}</button></li>}
          {dirs.data?.map((d) => <li key={d.path}><button type="button" className={cx(!d.writable && 'dim')} onClick={() => go(d)}><Icon name="right" /><span className="grow cut">{d.name}</span>{!d.writable && <span className="bad">{tx('not_writable')}</span>}</button></li>)}
          {dirs.data?.length === 0 && <li className="dim none">{tx('no_subfolders')}</li>}{dirs.error && <li className="bad none">{dirs.error}</li>}
        </ul>
      </div>
      <p className="chosen num">{path ?? '-'} {path && !writable && <span className="bad">{tx('folder_not_writable')}</span>}</p>
    </Modal>
    {naming && <Modal title={tx('new_folder')} submit={tx('create')} invalid={bad} onClose={() => setNaming(false)} onSubmit={async () => { const p = `${path === '/' ? '' : path}/${name.trim()}`; await api('POST', 'settings/storage/directories', { body: { path: p } }); setNaming(false); setAt(p); }}><Field label={tx('folder_name_in', { path: path ?? '' })} autoFocus value={name} maxLength={100} onChange={(e) => setName(e.target.value)} /></Modal>}
    </>
  );
}

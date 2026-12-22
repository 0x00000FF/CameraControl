'use client';
import { nameOf, useT } from '@/lib/i18n';
import { useMemo, useRef, useState } from 'react';
import { api } from '@/lib/api';
import { changed, useDirectory } from '@/lib/directory';
import { Store } from '@/lib/store';
import { LABEL_COLORS, type Label, type LabelColor } from '@/lib/types';
import { Button, cx } from './ui/controls';
import { Icon } from './ui/icon';
import { Popup } from './ui/popup';
import type { Option } from './ui/select';
import { toastError } from './ui/toast';

export type Window = { kind: 'person' | 'passage' | 'integrity'; id: number } | { kind: 'verify' } | { kind: 'labels' } | { kind: 'search' } | null;
export const windows = new Store<Window>(null);
export const openPerson = (id: number) => windows.set({ kind: 'person', id });

/** Face thumbnail; opens its person wherever it appears. */
export function Face({ url, person, kind, onOpen }: { url: string | null; person: { id: number; name: string | null; temp_no?: number | null } | null; kind?: string; onOpen?: (id: number) => void }) {
  const tx = useT();
  const [broken, setBroken] = useState<string | null>(null);
  const pic = url && broken !== url ? <img src={url} alt="" loading="lazy" decoding="async" onError={() => setBroken(url)} /> : <Icon name="user" />;
  if (!person) return <span className={cx('face', kind)} title={tx('no_face')}>{pic}</span>;
  return <button type="button" className={cx('face', kind)} aria-label={tx('open_person_full', { name: nameOf(person) })} title={tx('open_person', { name: nameOf(person) })} onClick={(e) => { e.stopPropagation(); (onOpen ?? openPerson)(person.id); }}>{pic}</button>;
}

export const Chip = ({ label }: { label: Label }) => <span className={cx('chip', `c-${label.color}`)}>{label.name}</span>;
export function ColorPick({ value, onChange }: { value: LabelColor; onChange: (c: LabelColor) => void }) {
  const tx = useT();
  return (
    <div role="radiogroup" aria-label={tx('color')} className="swatches" onKeyDown={(e) => {
      const d = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
      if (!d) return;
      e.preventDefault();
      const i = (LABEL_COLORS.indexOf(value) + d + LABEL_COLORS.length) % LABEL_COLORS.length;
      onChange(LABEL_COLORS[i]!);
      (e.currentTarget.children[i] as HTMLElement).focus();
    }}>
      {LABEL_COLORS.map((c) => <button key={c} type="button" role="radio" aria-checked={c === value} aria-label={tx(`color_${c}`)} title={tx(`color_${c}`)} tabIndex={c === value ? 0 : -1} className={`c-${c}`} onClick={() => onChange(c)} />)}
    </div>
  );
}

/** Chips of a person with a button that ticks labels on and off, or makes a new one. */
export function Labels({ personId, labels, compact }: { personId: number; labels: Label[]; compact?: boolean }) {
  const tx = useT();
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null);
  return (
    <span className={cx('labels', compact && 'compact')} onClick={(e) => e.stopPropagation()} onDoubleClick={(e) => e.stopPropagation()}>
      {labels.map((l) => <Chip key={l.id} label={l} />)}
      <Button ref={button} kind="ghost" icon={labels.length && !compact ? 'edit' : 'plus'} aria-label={tx('edit_labels')} aria-expanded={open} onClick={() => setOpen(!open)} />
      {open && <Popup anchor={button} wide onClose={() => setOpen(false)}><LabelPanel personId={personId} initial={labels} /></Popup>}
    </span>
  );
}
function LabelPanel({ personId, initial }: { personId: number; initial: Label[] }) {
  const tx = useT();
  const { labels } = useDirectory();
  const [ids, setIds] = useState(() => initial.map((l) => l.id));
  const [q, setQ] = useState('');
  const [color, setColor] = useState<LabelColor>('teal');
  const name = q.trim(), shown = labels.filter((l) => l.name.toLowerCase().includes(name.toLowerCase()));
  const save = async (next: number[]) => {
    const old = ids;
    setIds(next);
    try { await api('PUT', `people/${personId}/labels`, { body: { label_ids: next } }); await changed(); } catch (e) { setIds(old); toastError(e); }
  };
  const create = async () => {
    try { const l = await api<Label>('POST', 'labels', { body: { name, color } }); setQ(''); await save([...ids, l.id]); } catch (e) { toastError(e); }
  };
  const fresh = name && !labels.some((l) => l.name === name);
  return (
    <div className="label-panel">
      <input className="find" autoFocus placeholder={tx('find_label')} aria-label={tx('find_label')} value={q} maxLength={40} onChange={(e) => setQ(e.target.value)}
        onKeyDown={(e) => { if (e.key === 'Enter') { e.preventDefault(); if (fresh) void create(); else if (shown[0]) void save(ids.includes(shown[0].id) ? ids.filter((x) => x !== shown[0]!.id) : [...ids, shown[0].id]); } }} />
      <div role="group" aria-label={tx('label')}>
        {shown.map((l) => {
          const on = ids.includes(l.id);
          return <button key={l.id} type="button" role="checkbox" aria-checked={on} className="check" onClick={() => void save(on ? ids.filter((x) => x !== l.id) : [...ids, l.id])}><span className="box">{on && <Icon name="check" />}</span><Chip label={l} /><span className="grow" /><span className="dim num">{l.people_count}</span></button>;
        })}
      </div>
      {fresh && <div className="new"><ColorPick value={color} onChange={setColor} /><Button kind="primary" icon="plus" onClick={() => void create()}><span className="cut">{tx('create_named', { name })}</span></Button></div>}
      <Button kind="ghost" icon="tag" onClick={() => windows.set({ kind: 'labels' })}>{tx('manage_labels')}</Button>
    </div>
  );
}

export function useLabelOptions(): Option<number>[] {
  const { labels } = useDirectory();
  return useMemo(() => labels.map((l) => ({ value: l.id, label: l.name, mark: <i className={`dot c-${l.color}`} />, hint: String(l.people_count) })), [labels]);
}
export function usePersonOptions(): Option<number>[] {
  const tx = useT();
  const { people } = useDirectory();
  return useMemo(() => [...people].sort((a, b) => Number(b.registered) - Number(a.registered) || nameOf(a).localeCompare(nameOf(b), tx.locale, { numeric: true }))
    .map((p) => ({ value: p.id, label: nameOf(p), mark: <i className={`dot ${p.registered ? 'registered' : 'unregistered'}`} />, hint: String(p.passage_count) })), [people, tx]);
}

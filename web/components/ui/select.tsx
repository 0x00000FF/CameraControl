'use client';
import { useT } from '@/lib/i18n';
import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { cx } from './controls';
import { Icon } from './icon';
import { Popup } from './popup';

export interface Option<T> { value: T; label: string; mark?: ReactNode; hint?: string }
interface Common<T> { label: string; options: readonly Option<T>[]; search?: boolean; disabled?: boolean; className?: string }
type Props<T> = Common<T> & (
  | { multiple?: false; value: T; onChange: (v: T) => void; placeholder?: string }
  | { multiple: true; value: readonly T[]; onChange: (v: T[]) => void; placeholder: string }
);

/** Listbox behind a button; `multiple` ticks several, `search` adds a filter box. */
export function Select<T extends string | number | null>(p: Props<T>) {
  const tx = useT();
  const id = useId();
  const button = useRef<HTMLButtonElement>(null), list = useRef<HTMLDivElement>(null), input = useRef<HTMLInputElement>(null);
  const [open, setOpen] = useState(false);
  const [q, setQ] = useState('');
  const [active, setActive] = useState(0);
  const typed = useRef({ text: '', at: 0 });
  const picked = (v: T) => (p.multiple ? p.value.includes(v) : p.value === v);
  const shown = useMemo(() => { const s = q.trim().toLowerCase(); return s ? p.options.filter((o) => o.label.toLowerCase().includes(s)) : p.options; }, [q, p.options]);
  const chosen = p.options.filter((o) => picked(o.value));
  const text = !chosen.length ? (p.placeholder ?? tx('choose')) : chosen.length === 1 ? chosen[0]!.label : tx('and_more', { first: chosen[0]!.label, n: chosen.length - 1 });

  const show = () => { setQ(''); setActive(Math.max(0, p.options.findIndex((o) => picked(o.value)))); setOpen(true); };
  const close = () => setOpen(false);
  const pick = (o: Option<T> | undefined) => {
    if (!o) return;
    if (p.multiple) return p.onChange(picked(o.value) ? p.value.filter((v) => v !== o.value) : [...p.value, o.value]);
    p.onChange(o.value);
    close();
    button.current?.focus();
  };
  useEffect(() => { if (open && p.search) input.current?.focus(); }, [open, p.search]);
  useEffect(() => { if (open) list.current?.querySelector('[data-active]')?.scrollIntoView({ block: 'nearest' }); }, [open, active]);

  const key = (e: KeyboardEvent) => {
    if (!open) {
      if (['ArrowDown', 'ArrowUp', 'Enter', ' '].includes(e.key)) { e.preventDefault(); e.stopPropagation(); show(); }
      return;
    }
    const n = shown.length, go = (i: number) => setActive(Math.min(n - 1, Math.max(0, i)));
    if (e.key === 'ArrowDown') go(active + 1);
    else if (e.key === 'ArrowUp') go(active - 1);
    else if (e.key === 'Home' && !p.search) go(0);
    else if (e.key === 'End' && !p.search) go(n - 1);
    else if (e.key === 'Enter' || (e.key === ' ' && !p.search)) pick(shown[active]);
    else if (e.key === 'Escape') { close(); button.current?.focus(); }
    else if (e.key === 'Tab') return close();
    else if (!p.search && e.key.length === 1) {
      const t = typed.current;
      t.text = e.timeStamp - t.at < 700 ? t.text + e.key : e.key;
      t.at = e.timeStamp;
      const i = shown.findIndex((o) => o.label.toLowerCase().startsWith(t.text.toLowerCase()));
      if (i >= 0) setActive(i);
    } else return;
    e.preventDefault();
    e.stopPropagation();
  };
  const combo = { role: 'combobox', 'aria-expanded': open, 'aria-controls': `${id}l`, 'aria-haspopup': 'listbox', 'aria-activedescendant': open && shown[active] ? `${id}o${active}` : undefined } as const;
  return (
    <div className={cx('select', p.className)}>
      <button ref={button} type="button" className={cx('btn', p.multiple && chosen.length > 0 && 'on')} disabled={p.disabled} aria-label={`${p.label}: ${text}`} title={p.label} {...(p.search ? { 'aria-haspopup': 'listbox', 'aria-expanded': open } : combo)} onClick={() => (open ? close() : show())} onKeyDown={key}>
        {chosen.length === 1 && chosen[0]!.mark}<span className="grow cut">{text}</span><Icon name="chevron" />
      </button>
      {open && (
        <Popup anchor={button} onClose={close}>
          {p.search && <input ref={input} className="find" placeholder={tx('search')} aria-label={tx('search_in', { name: p.label })} value={q} {...combo} aria-autocomplete="list" onChange={(e) => { setQ(e.target.value); setActive(0); }} onKeyDown={key} />}
          <div ref={list} id={`${id}l`} role="listbox" aria-label={p.label} aria-multiselectable={p.multiple} className="options">
            {shown.map((o, i) => (
              <div key={String(o.value)} id={`${id}o${i}`} role="option" aria-selected={picked(o.value)} data-active={i === active || undefined} onPointerMove={() => setActive(i)} onClick={() => pick(o)}>
                {p.multiple ? <span className="box">{picked(o.value) && <Icon name="check" />}</span> : <span className="tick">{picked(o.value) && <Icon name="check" />}</span>}
                {o.mark}<span className="grow cut">{o.label}</span>{o.hint && <span className="dim num">{o.hint}</span>}
              </div>
            ))}
            {!shown.length && <p className="dim">{tx('no_results')}</p>}
          </div>
          {p.multiple && p.value.length > 0 && <button type="button" className="btn ghost" onClick={() => { p.onChange([]); close(); }}>{tx('clear_all')}</button>}
        </Popup>
      )}
    </div>
  );
}

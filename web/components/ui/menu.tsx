'use client';
import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { Button } from './controls';
import type { IconName } from './icon';
import { Popup } from './popup';

export interface MenuItem { label: string; icon?: IconName; danger?: boolean; run: () => void }
export function Menu({ label, icon, items, children }: { label: string; icon?: IconName; items: MenuItem[]; children?: ReactNode }) {
  const [open, setOpen] = useState(false);
  const button = useRef<HTMLButtonElement>(null), list = useRef<HTMLDivElement>(null);
  useEffect(() => { if (open) (list.current?.firstElementChild as HTMLElement | null)?.focus(); }, [open]);
  const key = (e: KeyboardEvent) => {
    const all = [...(list.current?.children ?? [])] as HTMLElement[], i = all.indexOf(document.activeElement as HTMLElement);
    const to = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: all.length - 1 }[e.key];
    if (e.key === 'Tab') setOpen(false);
    if (to === undefined) return;
    e.preventDefault();
    all[(to + all.length) % all.length]?.focus();
  };
  return <>
    <Button ref={button} icon={icon} kind="ghost" aria-label={label} aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}>{children}</Button>
    {open && <Popup anchor={button} onClose={() => setOpen(false)}>
      <div ref={list} role="menu" aria-label={label} className="menu" onKeyDown={key}>
        {items.map((m) => <Button key={m.label} role="menuitem" tabIndex={-1} kind={m.danger ? 'danger' : 'ghost'} icon={m.icon} onClick={() => { setOpen(false); m.run(); }}>{m.label}</Button>)}
      </div>
    </Popup>}
  </>;
}

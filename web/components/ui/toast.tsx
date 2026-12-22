'use client';
import { useEffect, useRef } from 'react';
import { Cancelled, errorText } from '@/lib/api';
import { Store, useStore } from '@/lib/store';

interface Toast { id: number; text: string; bad: boolean }
const store = new Store<Toast[]>([]);
let seq = 0;
export function toast(text: string, bad = false) {
  const id = ++seq;
  store.update((l) => [...l.filter((t) => t.text !== text).slice(-3), { id, text, bad }]);
  setTimeout(() => store.update((l) => l.filter((t) => t.id !== id)), bad ? 7000 : 3500);
}
export function toastError(e: unknown) { if (!(e instanceof Cancelled)) toast(errorText(e), true); }

export function Toasts() {
  const list = useStore(store), ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = ref.current!;
    // Shown again each time, to stay above modals opened since.
    if (el.matches(':popover-open')) el.hidePopover();
    if (list.length) el.showPopover();
  }, [list]);
  return <div ref={ref} popover="manual" className="toasts" role="status" aria-live="polite">{list.map((t) => <p key={t.id} className={t.bad ? 'bad' : undefined}>{t.text}</p>)}</div>;
}

'use client';
import { useT } from '@/lib/i18n';
import { useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { Cancelled, errorText } from '@/lib/api';
import { Button, cx } from './controls';

/**
 * Modal window on <dialog>, which gives focus trapping, inertness and the top layer.
 * With `onSubmit` the content is a form: errors thrown by it are shown inside.
 */
export function Modal({ title, onClose, onSubmit, submit, danger, invalid, extra, children, className }: {
  title: string; onClose?: () => void; onSubmit?: () => Promise<void> | void; submit?: string; danger?: boolean; invalid?: boolean; extra?: ReactNode; children: ReactNode; className?: string;
}) {
  const tx = useT();
  const ref = useRef<HTMLDialogElement>(null), id = useId();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const alive = useRef(true);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useLayoutEffect(() => { const d = ref.current!; if (!d.open) d.showModal(); return () => d.close(); }, []);
  const send = async () => {
    if (!onSubmit || busy || invalid) return;
    setBusy(true);
    setError(null);
    try { await onSubmit(); } catch (e) { if (alive.current && !(e instanceof Cancelled)) setError(errorText(e)); } finally { if (alive.current) setBusy(false); }
  };
  const body = <>
    <header><h2 id={id}>{title}</h2>{onClose && <Button kind="ghost" icon="close" aria-label={tx('close')} onClick={onClose} />}</header>
    <div className="body">{children}{error && <p role="alert" className="bad notice">{error}</p>}</div>
    {(onSubmit || extra) && <footer>{extra}<span className="grow" />{onClose && <Button onClick={onClose}>{onSubmit ? tx('cancel') : tx('close')}</Button>}{onSubmit && <Button type="submit" kind={danger ? 'danger' : 'primary'} busy={busy} disabled={invalid}>{submit ?? tx('ok')}</Button>}</footer>}
  </>;
  return (
    <dialog ref={ref} aria-labelledby={id} className={cx('modal', className)}
      onCancel={(e) => { e.preventDefault(); if (e.target === e.currentTarget) onClose?.(); }}
      onClose={(e) => { if (e.target === e.currentTarget && alive.current) { if (onClose) onClose(); else ref.current?.showModal(); } }}
      onKeyDown={(e) => { e.stopPropagation(); if (e.key === 'Escape') { e.preventDefault(); onClose?.(); } }}>
      {onSubmit ? <form noValidate onSubmit={(e) => { e.preventDefault(); e.stopPropagation(); void send(); }}>{body}</form> : <div className="form">{body}</div>}
    </dialog>
  );
}

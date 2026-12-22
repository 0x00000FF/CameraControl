'use client';
import { useT } from '@/lib/i18n';
import { useId, useRef, useState, type ButtonHTMLAttributes, type InputHTMLAttributes, type KeyboardEvent, type ReactNode, type Ref, type TextareaHTMLAttributes } from 'react';
import { Icon, type IconName } from './icon';

export const cx = (...c: (string | false | null | undefined)[]) => c.filter(Boolean).join(' ');

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  icon?: IconName;
  kind?: 'primary' | 'danger' | 'ghost';
  /** Toggle state; also sets aria-pressed. */
  on?: boolean;
  busy?: boolean;
  ref?: Ref<HTMLButtonElement>;
}
/** An icon-only button needs `aria-label`, which doubles as its tooltip. */
export function Button({ icon, kind, on, busy, className, children, disabled, title, ...rest }: ButtonProps) {
  return (
    <button type="button" className={cx('btn', kind, on && 'on', !children && 'square', className)} aria-pressed={on} aria-busy={busy || undefined}
      disabled={disabled || busy} title={title ?? (children ? undefined : rest['aria-label'])} {...rest}>
      {busy ? <span className="spin" aria-hidden="true" /> : icon && <Icon name={icon} />}{children}
    </button>
  );
}

export function Checkbox({ checked, onChange, children, disabled }: { checked: boolean; onChange: (v: boolean) => void; children: ReactNode; disabled?: boolean }) {
  return (
    <button type="button" role="checkbox" aria-checked={checked} disabled={disabled} className="check" onClick={() => onChange(!checked)}>
      <span className="box" aria-hidden="true">{checked && <Icon name="check" />}</span><span>{children}</span>
    </button>
  );
}

export function RadioGroup<T extends string>({ label, value, options, onChange, disabled, className }: {
  label: string; value: T; options: readonly { value: T; label: ReactNode; disabled?: boolean; title?: string }[]; onChange: (v: T) => void; disabled?: boolean; className?: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const key = (e: KeyboardEvent) => {
    const d = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[e.key];
    if (!d) return;
    e.preventDefault();
    e.stopPropagation();
    let i = options.findIndex((o) => o.value === value);
    do i = (i + d + options.length) % options.length; while (options[i]!.disabled && options[i]!.value !== value);
    onChange(options[i]!.value);
    (ref.current?.children[i] as HTMLElement | undefined)?.focus();
  };
  const none = !options.some((o) => o.value === value);
  return (
    <div ref={ref} role="radiogroup" aria-label={label} className={cx('seg', className)} onKeyDown={key}>
      {options.map((o, i) => (
        <button key={o.value} type="button" role="radio" aria-checked={o.value === value} title={o.title} disabled={disabled || o.disabled} tabIndex={o.value === value || (none && !i) ? 0 : -1} onClick={() => onChange(o.value)}>{o.label}</button>
      ))}
    </div>
  );
}

interface FieldProps extends InputHTMLAttributes<HTMLInputElement> { label: string; hint?: ReactNode; error?: string | null; bare?: boolean; ref?: Ref<HTMLInputElement> }
/** `bare` keeps the label for screen readers only. */
export function Field({ label, hint, error, type, bare, className, ...rest }: FieldProps) {
  const tx = useT();
  const id = useId();
  const [shown, setShown] = useState(false);
  const secret = type === 'password';
  return (
    <div className={cx('field', className)}>
      <label htmlFor={id} className={bare ? 'sr' : undefined}>{label}</label>
      <div className="input">
        <input id={id} type={secret && shown ? 'text' : type} spellCheck={false} aria-invalid={!!error} aria-describedby={hint || error ? `${id}h` : undefined} {...rest} />
        {secret && <Button kind="ghost" icon="eye" on={shown} aria-label={tx('show_password')} tabIndex={-1} onClick={() => setShown(!shown)} />}
      </div>
      {(error || hint) && <p id={`${id}h`} className={error ? 'bad' : 'dim'}>{error ?? hint}</p>}
    </div>
  );
}
export function TextArea({ label, ...rest }: TextareaHTMLAttributes<HTMLTextAreaElement> & { label: string }) {
  const id = useId();
  return <div className="field"><label htmlFor={id}>{label}</label><textarea id={id} rows={2} {...rest} /></div>;
}

export function Slider({ label, value, min, max, step, onChange, text }: { label: string; value: number; min: number; max: number; step: number; onChange: (v: number) => void; text: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const set = (v: number) => onChange(Math.min(max, Math.max(min, Math.round(v / step) * step)));
  const at = (x: number) => { const r = ref.current!.getBoundingClientRect(); set(min + ((x - r.left) / r.width) * (max - min)); };
  const key = (e: KeyboardEvent) => {
    const to = { ArrowRight: value + step, ArrowUp: value + step, ArrowLeft: value - step, ArrowDown: value - step, PageUp: value + step * 10, PageDown: value - step * 10, Home: min, End: max }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    e.stopPropagation();
    set(to);
  };
  return (
    <div ref={ref} role="slider" tabIndex={0} aria-label={label} aria-valuemin={min} aria-valuemax={max} aria-valuenow={value} aria-valuetext={text} className="slider" onKeyDown={key}
      onPointerDown={(e) => { e.currentTarget.setPointerCapture(e.pointerId); at(e.clientX); }} onPointerMove={(e) => { if (e.currentTarget.hasPointerCapture(e.pointerId)) at(e.clientX); }}>
      <svg width="100%" height="100%" aria-hidden="true">
        <rect x="0" y="45%" width="100%" height="2" /><rect className="fill" x="0" y="45%" width={`${((value - min) / (max - min)) * 100}%`} height="2" />
        <rect className="thumb" x={`${((value - min) / (max - min)) * 100}%`} y="20%" width="5" height="60%" transform="translate(-2.5 0)" />
      </svg>
    </div>
  );
}

/** Number with its unit and our own steppers. Holds what is typed until it is a number in range. */
export function NumberField({ label, value, min, max, step = 1, unit, onChange, disabled }: { label: string; value: number; min: number; max: number; step?: number; unit?: string; onChange: (v: number) => void; disabled?: boolean }) {
  const tx = useT();
  const [draft, setDraft] = useState<string | null>(null);
  const tidy = (v: number) => Number(Math.min(max, Math.max(min, v)).toFixed(4));
  const n = draft === null ? value : Number(draft), ok = draft === null || (draft.trim() !== '' && Number.isFinite(n) && n >= min && n <= max);
  const bump = (d: number) => { setDraft(null); onChange(tidy(value + d * step)); };
  return (
    <div className="number"><div className="input">
      <input className="num" aria-label={label} inputMode="decimal" disabled={disabled} value={draft ?? String(value)} aria-invalid={!ok} title={`${min}~${max}`}
        onChange={(e) => { setDraft(e.target.value); const v = Number(e.target.value); if (e.target.value.trim() && Number.isFinite(v) && v >= min && v <= max) onChange(v); }}
        onBlur={() => { if (!ok && draft?.trim() && Number.isFinite(n)) onChange(tidy(n)); setDraft(null); }}
        onKeyDown={(e) => { if (e.key === 'ArrowUp' || e.key === 'ArrowDown') { e.preventDefault(); bump(e.key === 'ArrowUp' ? 1 : -1); } }} />
      {unit && <span className="dim">{unit}</span>}
      <Button kind="ghost" icon="minus" aria-label={tx('decrease', { name: label })} tabIndex={-1} disabled={disabled || value <= min} onClick={() => bump(-1)} /><Button kind="ghost" icon="plus" aria-label={tx('increase', { name: label })} tabIndex={-1} disabled={disabled || value >= max} onClick={() => bump(1)} />
    </div>{!ok && <span className="bad">{min}~{max}</span>}</div>
  );
}

'use client';
import { useT } from '@/lib/i18n';
import { useRef, useState, type KeyboardEvent } from 'react';
import { dayStart, fDate, fDateTime, fromWall, now, parseWall, wall, weekdays } from '@/lib/time';
import { Button, cx } from './controls';
import { Popup } from './popup';

/** Typed `YYYY-MM-DD HH:MM:SS`, or picked from a calendar. All in the server's timezone. */
export function DateTimeField({ label, value, onChange, onValidity }: { label: string; value: number; onChange: (t: number) => void; onValidity?: (ok: boolean) => void }) {
  const tx = useT();
  const root = useRef<HTMLDivElement>(null);
  const [draft, setDraft] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const parsed = draft === null ? value : parseWall(draft, value);
  const type = (s: string) => { setDraft(s); onValidity?.(parseWall(s, value) !== null); };
  const commit = () => { if (parsed !== null && draft !== null) onChange(parsed); setDraft(null); onValidity?.(true); };
  const pickDay = (d: number) => { const a = wall(d), b = wall(value); setDraft(null); onValidity?.(true); onChange(fromWall(a.y, a.mo, a.d, b.h, b.mi, b.s)); };
  return (
    <div ref={root} className="input datetime">
      <input aria-label={label} title={label} className="num" inputMode="numeric" spellCheck={false} value={draft ?? fDateTime(value)} aria-invalid={parsed === null}
        onChange={(e) => type(e.target.value)} onBlur={commit} onFocus={(e) => e.target.select()} onKeyDown={(e) => { if (e.key === 'Enter') commit(); }} />
      <Button kind="ghost" icon="calendar" aria-label={tx('calendar_of', { name: label })} aria-expanded={open} onClick={() => setOpen(!open)} />
      {open && <Popup anchor={root} wide onClose={() => setOpen(false)}><Calendar value={value} onPick={(d) => { pickDay(d); setOpen(false); }} /></Popup>}
    </div>
  );
}

export function Calendar({ value, onPick }: { value: number; onPick: (day: number) => void }) {
  const tx = useT();
  const [focus, setFocus] = useState(() => dayStart(value));
  const f = wall(focus), first = fromWall(f.y, f.mo, 1), lead = wall(first).wd, today = fDate(now()), sel = fDate(value);
  const weeks = Array.from({ length: 6 }, (_, w) => Array.from({ length: 7 }, (_, d) => fromWall(f.y, f.mo, 1 - lead + w * 7 + d)));
  const move = (days: number, months = 0) => setFocus(fromWall(f.y, f.mo + months, months ? Math.min(f.d, 28) : f.d + days));
  const key = (e: KeyboardEvent) => {
    const d = { ArrowLeft: -1, ArrowRight: 1, ArrowUp: -7, ArrowDown: 7 }[e.key];
    if (d) move(d);
    else if (e.key === 'PageUp') move(0, -1);
    else if (e.key === 'PageDown') move(0, 1);
    else return;
    e.preventDefault();
  };
  return (
    <div className="calendar">
      <header><Button kind="ghost" icon="left" aria-label={tx('prev_month')} onClick={() => move(0, -1)} /><b className="num" aria-live="polite">{f.y}-{String(f.mo).padStart(2, '0')}</b><Button kind="ghost" icon="right" aria-label={tx('next_month')} onClick={() => move(0, 1)} /></header>
      <div role="grid" aria-label={tx('date')} onKeyDown={key}>
        <div role="row">{weekdays().map((w) => <span key={w} role="columnheader">{w}</span>)}</div>
        {weeks.map((w) => (
          <div role="row" key={w[0]}>
            {w.map((d) => {
              const day = fDate(d), here = d === focus;
              return <button key={d} type="button" role="gridcell" aria-label={day} aria-selected={day === sel} aria-current={day === today ? 'date' : undefined} tabIndex={here ? 0 : -1} autoFocus={here} ref={(el) => { if (here && el && el.parentElement?.parentElement?.contains(document.activeElement)) el.focus(); }}
                className={cx('num', wall(d).mo !== f.mo && 'out')} disabled={d > now()} onClick={() => onPick(d)}>{wall(d).d}</button>;
            })}
          </div>
        ))}
      </div>
    </div>
  );
}

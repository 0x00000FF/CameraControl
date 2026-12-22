'use client';
import { useT } from '@/lib/i18n';
import { useEffect, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from 'react';
import { LivePlayer, type LiveState } from '@/lib/live-player';
import type { NormRect } from '@/lib/types';
import { Button, cx } from './ui/controls';

/** Small live picture; children are laid over exactly the picture, letterboxing excluded. */
export function Preview({ width, height, children }: { width: number; height: number; children?: ReactNode }) {
  const tx = useT();
  const box = useRef<HTMLDivElement>(null), video = useRef<HTMLVideoElement>(null), still = useRef<HTMLImageElement>(null), fit = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<LiveState>({ mode: 'connecting' });
  useEffect(() => { const p = new LivePlayer(video.current!, still.current!, setState); p.start(); return () => p.stop(); }, []);
  useEffect(() => {
    const el = box.current!, place = () => {
      const v = video.current!, w = v.videoWidth || width, h = v.videoHeight || height, k = Math.min(el.clientWidth / w, el.clientHeight / h), s = fit.current!.style;
      s.width = `${w * k}px`; s.height = `${h * k}px`; s.left = `${(el.clientWidth - w * k) / 2}px`; s.top = `${(el.clientHeight - h * k) / 2}px`;
    };
    const o = new ResizeObserver(place), v = video.current!;
    o.observe(el);
    v.addEventListener('resize', place);
    return () => { o.disconnect(); v.removeEventListener('resize', place); };
  }, [width, height]);
  return (
    <div ref={box} className="stage live preview">
      <video ref={video} className="of-live" muted playsInline autoPlay aria-label={tx('live_video')} /><img ref={still} className="of-live" alt="" />
      <div ref={fit} className="fit">{children}</div>
      {state.mode !== 'live' && state.mode !== 'snapshot' && <div className="message"><p>{state.mode === 'retry' ? state.why() : tx('connecting')}</p></div>}
      {state.mode === 'snapshot' && <p className="note">{tx('snapshot_mode', { why: state.why() })}</p>}
    </div>
  );
}

const MIN = 0.02, clamp = (v: number, a: number, b: number) => Math.min(b, Math.max(a, v));
const HANDLES = ['nw', 'n', 'ne', 'e', 'se', 's', 'sw', 'w'] as const;
type Grip = (typeof HANDLES)[number] | 'move' | 'new';

function reshape(r: NormRect, g: Grip, dx: number, dy: number): NormRect {
  if (g === 'move') return { ...r, x: clamp(r.x + dx, 0, 1 - r.w), y: clamp(r.y + dy, 0, 1 - r.h) };
  let [a, b, c, d] = [r.x, r.y, r.x + r.w, r.y + r.h];
  if (g.includes('w')) a = clamp(a + dx, 0, c - MIN);
  if (g.includes('e')) c = clamp(c + dx, a + MIN, 1);
  if (g.includes('n')) b = clamp(b + dy, 0, d - MIN);
  if (g.includes('s')) d = clamp(d + dy, b + MIN, 1);
  return { x: a, y: b, w: c - a, h: d - b };
}
const round = (r: NormRect): NormRect => ({ x: +r.x.toFixed(4), y: +r.y.toFixed(4), w: +r.w.toFixed(4), h: +r.h.toFixed(4) });
const pct = (v: number) => `${(v * 100).toFixed(1)}%`;

const place = (r: NormRect) => ({ left: pct(r.x), top: pct(r.y), width: pct(r.w), height: pct(r.h) });
interface AreasProps {
  rects: NormRect[]; onChange: (r: NormRect[]) => void;
  /** Shows the grips; null when none is chosen. */
  selected: number | null; onSelect: (i: number | null) => void;
  /** With one, drawing anew replaces it; with more, drawing stops at the limit. */
  max: number; className: string; role: string; name: (i: number) => string; label: (r: NormRect, i: number) => string; hint?: string; wrong?: (i: number) => boolean;
}
/** Rectangles drawn by dragging over the picture, moved and resized by their grips; arrows move the focused one, Shift+arrows resize it, Delete removes it. */
function Areas({ rects, onChange, selected, onSelect, max, className, role, name, label, hint, wrong }: AreasProps) {
  const root = useRef<HTMLDivElement>(null), items = useRef<(HTMLDivElement | null)[]>([]);
  const drag = useRef<{ grip: Grip; i: number; x: number; y: number; from: NormRect } | null>(null);
  const at = (e: PointerEvent) => { const b = root.current!.getBoundingClientRect(); return { x: clamp((e.clientX - b.left) / b.width, 0, 1), y: clamp((e.clientY - b.top) / b.height, 0, 1) }; };
  const put = (i: number, r: NormRect) => onChange(rects.length > i ? rects.map((x, j) => (j === i ? r : x)) : [...rects, r]);
  const down = (e: PointerEvent, grip: Grip, i: number) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    root.current!.setPointerCapture(e.pointerId);
    const p = at(e);
    if (grip !== 'new') { onSelect(i); items.current[i]?.focus(); }
    else if (max > 1 && rects.length >= max) { onSelect(null); return; }
    drag.current = { grip, i, ...p, from: grip === 'new' ? { ...p, w: 0, h: 0 } : rects[i]! };
  };
  const move = (e: PointerEvent) => {
    const d = drag.current;
    if (!d) return;
    const p = at(e);
    if (d.grip !== 'new') return put(d.i, round(reshape(d.from, d.grip, p.x - d.x, p.y - d.y)));
    if (Math.abs(p.x - d.x) > MIN && Math.abs(p.y - d.y) > MIN) {
      if (selected !== d.i) onSelect(d.i);
      put(d.i, round({ x: Math.min(p.x, d.x), y: Math.min(p.y, d.y), w: Math.abs(p.x - d.x), h: Math.abs(p.y - d.y) }));
    }
  };
  const up = () => {
    const d = drag.current;
    drag.current = null;
    if (d?.grip === 'new') { if (rects.length > d.i) items.current[d.i]?.focus(); else onSelect(null); }
  };
  const key = (e: KeyboardEvent<HTMLElement>, i: number) => {
    const r = rects[i]!, k = e.ctrlKey ? 0.05 : 0.005, v = { ArrowLeft: [-k, 0], ArrowRight: [k, 0], ArrowUp: [0, -k], ArrowDown: [0, k] }[e.key];
    if (v) put(i, round(reshape(r, e.shiftKey ? 'se' : 'move', v[0]!, v[1]!)));
    else if (e.key === 'Delete' || e.key === 'Backspace') { onChange(rects.filter((_, j) => j !== i)); onSelect(null); }
    else if (e.key === 'Escape') { onSelect(null); e.currentTarget.blur(); }
    else return;
    e.preventDefault();
  };
  return (
    <div ref={root} className="area-editor" onPointerDown={(e) => down(e, 'new', max === 1 ? 0 : rects.length)} onPointerMove={move} onPointerUp={up} onPointerCancel={up}>
      {rects.map((r, i) => <div key={i} ref={(el) => { items.current[i] = el; }} className={cx(className, selected === i && 'sel', wrong?.(i) && 'wrong')} style={place(r)} tabIndex={0} role="application" aria-roledescription={role}
        aria-label={label(r, i)} onFocus={() => { if (selected !== i) onSelect(i); }} onPointerDown={(e) => down(e, 'move', i)} onKeyDown={(e) => key(e, i)}>
        <span>{name(i)}</span>{selected === i && HANDLES.map((h) => <i key={h} className={h} onPointerDown={(e) => down(e, h, i)} />)}
      </div>)}
      {hint && <p className="hint">{hint}</p>}
    </div>
  );
}
const at4 = (r: NormRect) => ({ x: pct(r.x), y: pct(r.y), w: pct(r.w), h: pct(r.h) });

/** Draws, moves and resizes the door area. */
export function DoorEditor({ value, onChange }: { value: NormRect | null; onChange: (r: NormRect | null) => void }) {
  const tx = useT();
  return <Areas rects={value ? [value] : []} onChange={(r) => onChange(r[0] ?? null)} selected={0} onSelect={() => {}} max={1} className="door" role={tx('edit_door')}
    name={() => tx('door')} label={(r) => tx('door_label', at4(r))} hint={value ? undefined : tx('draw_door')} />;
}
/** The door, for orientation where it is not edited. */
export function DoorMark({ value }: { value: NormRect | null }) {
  const tx = useT();
  return value && <div className="door mark" style={place(value)} aria-hidden="true"><span>{tx('door')}</span></div>;
}

export const MAX_IGNORE = 16;
/** Areas where nobody is followed or logged, such as glass that mirrors people. */
export function IgnoreEditor({ value, onChange, selected, onSelect, wrong }: { value: NormRect[]; onChange: (r: NormRect[]) => void; selected: number | null; onSelect: (i: number | null) => void; wrong: (i: number) => boolean }) {
  const tx = useT();
  return <Areas rects={value} onChange={onChange} selected={selected} onSelect={onSelect} max={MAX_IGNORE} className="ignored" role={tx('edit_door')} wrong={wrong}
    name={(i) => tx('ignored_n', { n: i + 1 })} label={(r, i) => tx('ignored_label', { n: i + 1, ...at4(r) })} hint={value.length ? undefined : tx('draw_ignore')} />;
}
export function IgnoreTools({ value, onChange, selected, onSelect }: { value: NormRect[]; onChange: (r: NormRect[]) => void; selected: number | null; onSelect: (i: number | null) => void }) {
  const tx = useT(), r = selected === null ? undefined : value[selected];
  const add = () => {
    const k = value.length % 5, n = round({ x: 0.1 + k * 0.05, y: 0.1 + k * 0.05, w: 0.25, h: 0.35 });
    onChange([...value, n]); onSelect(value.length);
  };
  return <>
    {r ? <span className="num cut">{tx('ignored_n', { n: selected! + 1 })}: {pct(r.x)}, {pct(r.y)} / {pct(r.w)} × {pct(r.h)}</span>
      : <span className={cx('num', !value.length && 'dim')}>{value.length || tx('none')}</span>}
    <span className="grow" />
    {r && <Button icon="trash" aria-label={tx('delete')} onClick={() => { onChange(value.filter((_, j) => j !== selected)); onSelect(null); }} />}
    <Button icon="plus" disabled={value.length >= MAX_IGNORE} onClick={add}>{tx('add_door')}</Button>
  </>;
}
export function DoorTools({ value, onChange }: { value: NormRect | null; onChange: (r: NormRect | null) => void }) {
  const tx = useT();
  return value
    ? <><span className="num">{pct(value.x)}, {pct(value.y)} / {pct(value.w)} × {pct(value.h)}</span><Button icon="trash" onClick={() => onChange(null)}>{tx('clear')}</Button></>
    : <><span className="warn">{tx('no_door')}</span><Button icon="plus" onClick={() => onChange({ x: 0.35, y: 0.2, w: 0.3, h: 0.6 })}>{tx('add_door')}</Button></>;
}

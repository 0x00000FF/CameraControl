'use client';
import { useT } from '@/lib/i18n';
import { useEffect, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from 'react';
import { LivePlayer, type LiveState } from '@/lib/live-player';
import type { NormRect } from '@/lib/types';
import { Button } from './ui/controls';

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

/** Draws, moves and resizes the door area; arrows move it, Shift+arrows resize it. */
export function DoorEditor({ value, onChange }: { value: NormRect | null; onChange: (r: NormRect | null) => void }) {
  const tx = useT();
  const root = useRef<HTMLDivElement>(null), rect = useRef<HTMLDivElement>(null);
  const drag = useRef<{ grip: Grip; x: number; y: number; from: NormRect } | null>(null);
  const at = (e: PointerEvent) => { const b = root.current!.getBoundingClientRect(); return { x: clamp((e.clientX - b.left) / b.width, 0, 1), y: clamp((e.clientY - b.top) / b.height, 0, 1) }; };
  const down = (e: PointerEvent, grip: Grip) => {
    e.stopPropagation();
    root.current!.setPointerCapture(e.pointerId);
    const p = at(e);
    drag.current = { grip, ...p, from: grip === 'new' || !value ? { ...p, w: 0, h: 0 } : value };
  };
  const move = (e: PointerEvent) => {
    const d = drag.current;
    if (!d) return;
    const p = at(e);
    if (d.grip !== 'new') return onChange(round(reshape(d.from, d.grip, p.x - d.x, p.y - d.y)));
    if (Math.abs(p.x - d.x) > MIN && Math.abs(p.y - d.y) > MIN) onChange(round({ x: Math.min(p.x, d.x), y: Math.min(p.y, d.y), w: Math.abs(p.x - d.x), h: Math.abs(p.y - d.y) }));
  };
  const key = (e: KeyboardEvent) => {
    if (!value) return;
    const k = e.ctrlKey ? 0.05 : 0.005, v = { ArrowLeft: [-k, 0], ArrowRight: [k, 0], ArrowUp: [0, -k], ArrowDown: [0, k] }[e.key];
    if (v) onChange(round(reshape(value, e.shiftKey ? 'se' : 'move', v[0]!, v[1]!)));
    else if (e.key === 'Delete' || e.key === 'Backspace') onChange(null);
    else return;
    e.preventDefault();
  };
  const place = (r: NormRect) => ({ left: pct(r.x), top: pct(r.y), width: pct(r.w), height: pct(r.h) });
  return (
    <div ref={root} className="door-editor" onPointerDown={(e) => down(e, 'new')} onPointerMove={move} onPointerUp={() => { drag.current = null; }} onPointerCancel={() => { drag.current = null; }}>
      {value && <div ref={rect} className="door" style={place(value)} tabIndex={0} role="application" aria-roledescription={tx('edit_door')} onPointerDown={(e) => { down(e, 'move'); rect.current?.focus(); }} onKeyDown={key}
        aria-label={tx('door_label', { x: pct(value.x), y: pct(value.y), w: pct(value.w), h: pct(value.h) })}>
        <span>{tx('door')}</span>{HANDLES.map((h) => <i key={h} className={h} onPointerDown={(e) => { down(e, h); rect.current?.focus(); }} />)}
      </div>}
      {!value && <p className="hint">{tx('draw_door')}</p>}
    </div>
  );
}
export function DoorTools({ value, onChange }: { value: NormRect | null; onChange: (r: NormRect | null) => void }) {
  const tx = useT();
  return value
    ? <><span className="num">{pct(value.x)}, {pct(value.y)} / {pct(value.w)} × {pct(value.h)}</span><Button icon="trash" onClick={() => onChange(null)}>{tx('clear')}</Button></>
    : <><span className="warn">{tx('no_door')}</span><Button icon="plus" onClick={() => onChange({ x: 0.35, y: 0.2, w: 0.3, h: 0.6 })}>{tx('add_door')}</Button></>;
}

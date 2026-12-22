'use client';
import { nameOf, tr, useT } from '@/lib/i18n';
import { useEffect, useImperativeHandle, useRef, useState, type KeyboardEvent, type Ref } from 'react';
import { statusStore, useEvent } from '@/lib/events';
import { useSession } from '@/lib/session';
import { changes } from '@/lib/directory';
import type { Stage } from '@/lib/stage';
import { useStore } from '@/lib/store';
import { fDate, fTime, fTimeMs, fWeekday, iso, now } from '@/lib/time';
import { TimelineSource, type Layer, type Mark, type Span, type TimelineFilter } from '@/lib/timeline-data';
import { TimelineView, type Hover } from '@/lib/timeline-view';
import { DIRECTION_KEY } from '@/lib/types';

export interface TimelineHandle {
  zoomTo: (span: number) => void;
  zoomBy: (k: number) => void;
  reveal: (t: number) => void;
  /** Starts of the passages around the playhead. */
  neighbour: (dir: 1 | -1) => Mark | null;
}
interface Props {
  ref?: Ref<TimelineHandle>;
  stage: Stage;
  filter: TimelineFilter;
  colorBy: 'state' | 'label';
  span: number;
  onSeek: (t: number) => void;
  onGoto: () => void;
  onData?: (all: Layer) => void;
  onView?: (v: Span) => void;
}

const since = { at: 0 };
/** Start of the recording being written: the server says only that there is one. */
function recordingSince(last: number) {
  const s = statusStore.get();
  if (!s?.capture.recording || !s.capture.online) { since.at = 0; return null; }
  if (!since.at) since.at = now() - 1000;
  if (s.recording.mode === 'continuous') return last || since.at;
  return Math.max(last, since.at - s.recording.pre_roll_seconds * 1000);
}

export function Timeline({ ref, stage, filter, colorBy, span, onSeek, onGoto, onData, onView }: Props) {
  const tx = useT();
  const canvas = useRef<HTMLCanvasElement>(null), box = useRef<HTMLDivElement>(null), tip = useRef<HTMLDivElement>(null);
  const engine = useRef<{ view: TimelineView; source: TimelineSource } | null>(null);
  const cb = useRef({ onSeek, onData, onView });
  useEffect(() => { cb.current = { onSeek, onData, onView }; });
  const [initialSpan] = useState(span);
  const mode = useStore(stage.mode), change = useStore(changes), { epoch } = useSession();

  useEffect(() => {
    const el = box.current!, tipEl = tip.current!;
    const [img, time, text] = [tipEl.querySelector('img')!, tipEl.querySelector('b')!, tipEl.querySelector('span')!];
    let shown: Layer | null = null, wait = 0, thumb = '';
    img.onerror = () => { img.hidden = true; };
    img.onload = () => { img.hidden = false; };
    const onHover = (h: Hover | null) => {
      if (!h) { tipEl.hidden = true; clearTimeout(wait); return; }
      tipEl.hidden = false;
      time.textContent = `${fDate(h.t)} ${fWeekday(h.t)} ${h.precise ? fTimeMs(h.t) : fTime(h.t)}`;
      text.textContent = h.mark ? `${h.mark.personId === null ? tr()('no_face') : nameOf(h.mark)} ${tr()(DIRECTION_KEY[h.mark.direction])}` : h.gap === 'offline' ? tr()('gap_offline') : h.gap === 'missing' ? tr()('gap_missing') : h.gap === 'idle' ? tr()('gap_idle') : '';
      text.className = h.gap === 'offline' || h.gap === 'missing' ? 'bad' : '';
      tipEl.classList.toggle('bare', h.gap !== null);
      const w = tipEl.offsetWidth;
      tipEl.style.left = `${Math.max(2, Math.min(h.x - w / 2, h.width - w - 2))}px`;
      const at = iso(Math.round((h.mark && h.mark.e - h.mark.s < 20_000 ? (h.mark.s + h.mark.e) / 2 : h.t) / 10_000) * 10_000);
      if (h.gap || at === thumb) return;
      clearTimeout(wait);
      // Wait for the pointer to slow down rather than fetch every preview it crosses.
      wait = window.setTimeout(() => { thumb = at; img.src = `/api/timeline/thumb.jpg?t=${encodeURIComponent(at)}`; }, 70);
    };
    const source = new TimelineSource(() => { const l = source.all(); if (l && l !== shown) { shown = l; cb.current.onData?.(l); } });
    const view = new TimelineView(canvas.current!, source, {
      playhead: stage.time,
      recordingSince: () => recordingSince(source.newest()),
      onSeek: (t) => cb.current.onSeek(t),
      onView: (v) => cb.current.onView?.(v),
      onHover,
    }, initialSpan);
    engine.current = { view, source };
    source.start();
    const aria = window.setInterval(() => {
      const t = stage.time() ?? now(), all = source.all();
      el.setAttribute('aria-valuemin', String(Math.round((all?.s ?? t) / 1000)));
      el.setAttribute('aria-valuemax', String(Math.round(now() / 1000)));
      el.setAttribute('aria-valuenow', String(Math.round(t / 1000)));
      el.setAttribute('aria-valuetext', stage.time() === null ? tr()('live_now') : view.describe(t));
    }, 500);
    return () => { clearInterval(aria); clearTimeout(wait); source.stop(); view.destroy(); engine.current = null; };
  }, [stage, initialSpan]);

  useEffect(() => { engine.current?.view.setLive(mode === 'live'); }, [mode]);
  useEffect(() => { engine.current?.view.setColor(colorBy); }, [colorBy]);
  useEffect(() => { engine.current?.source.setFilter(filter); }, [filter]);
  useEffect(() => { if (change || epoch > 1) engine.current?.source.refresh(true); }, [change, epoch]);
  const soon = useRef(0), wasRecording = useRef(false);
  const refresh = (wait: number) => { clearTimeout(soon.current); soon.current = window.setTimeout(() => engine.current?.source.refresh(true), wait); };
  useEvent('passage', () => refresh(500));
  useEvent('status', (s) => { if (wasRecording.current && !s.capture.recording) refresh(1500); wasRecording.current = s.capture.recording; });

  const neighbour = (dir: 1 | -1): Mark | null => {
    const s = engine.current?.source, t = stage.time() ?? now(), l = (s?.layer({ s: t - 3_600_000, e: t + 3_600_000 }) ?? null)?.passages ?? [], all = s?.all()?.passages ?? [];
    // Playback of a passage starts slightly before it, hence the slack.
    const pick = (x: Mark[]) => (dir > 0 ? x.find((m) => m.s > t + 2100) : x.findLast((m) => m.s < t - 500));
    return pick(l) ?? pick(all) ?? null;
  };
  useImperativeHandle(ref, () => ({
    zoomTo: (s) => engine.current?.view.zoomTo(s), zoomBy: (k) => engine.current?.view.zoomBy(k), reveal: (t) => engine.current?.view.reveal(t), neighbour,
  }));

  const key = (e: KeyboardEvent) => {
    const v = engine.current?.view;
    if (!v || e.ctrlKey || e.metaKey || e.altKey) return;
    const t = stage.time() ?? now(), step = [1000, 5000, 10_000, 60_000, 300_000, 900_000, 3_600_000, 6 * 3_600_000].find((s) => s >= v.span / 120) ?? 86_400_000;
    const go = (to: number) => { v.reveal(to); onSeek(to); };
    if (e.key === 'ArrowLeft') go(t - step * (e.shiftKey ? 10 : 1));
    else if (e.key === 'ArrowRight') go(Math.min(now(), t + step * (e.shiftKey ? 10 : 1)));
    else if (e.key === 'ArrowUp' || e.key === '+' || e.key === '=') v.zoomBy(0.6);
    else if (e.key === 'ArrowDown' || e.key === '-') v.zoomBy(1 / 0.6);
    else if (e.key === 'PageUp') v.pan(-0.8);
    else if (e.key === 'PageDown') v.pan(0.8);
    else if (e.key === 'Home') go(engine.current?.source.all()?.recordings[0]?.s ?? t);
    else if (e.key === 'End') go(now());
    else if (e.key === 'g' || e.key === 'G') onGoto();
    else return;
    e.preventDefault();
    e.stopPropagation();
  };
  return (
    <div ref={box} className="timeline" role="slider" tabIndex={0} aria-label={tx('timeline')} aria-valuenow={0} aria-describedby="timeline-help" onKeyDown={key}>
      <canvas ref={canvas} />
      <div ref={tip} className="tip" hidden><img alt="" hidden /><b className="num" /><span /></div>
      <p id="timeline-help" className="sr">{tx('timeline_keys')}</p>
    </div>
  );
}

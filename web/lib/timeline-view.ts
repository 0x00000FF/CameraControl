import { statusStore } from './events';
import { canvasFont, textVersion } from './font';
import { nameOf, tr } from './i18n';
import { COLOR } from './overlay';
import { DAY, lowerBound, MAX_SPAN, type Layer, type Mark, type Span, type TimelineSource } from './timeline-data';
import { dayStart, fDate, fMinute, fMonthDay, fTime, fTimeMs, fWeekday, ms, now, fSpan } from './time';
import type { LabelColor } from './types';

export const LABEL_HEX: Record<LabelColor, string> = {
  red: '#ff6b61', amber: '#e8a33d', green: '#4fc27b', teal: '#35b8ad', blue: '#5a9dfa', violet: '#a583f0', pink: '#e774b0', gray: '#9aa0a6',
};
const STILL = '#7fb2d9';
const MIN_SPAN = 60_000, GUTTER = 46, MAP = 12, AXIS = 20;
const STEPS = [1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200].map((s) => s * 1000);

/** Nothing is missing from before the camera was set up, nor of what retention has deleted. */
const firstFootage = () => { const t = statusStore.get()?.storage.oldest_at; return t ? ms(t) : Infinity; };

export interface Hover { x: number; width: number; t: number; mark: Mark | null; /** What to say about a time without a passage. */ gap: 'idle' | 'offline' | 'missing' | 'person' | null; precise: boolean }
export interface TimelineHooks {
  /** Instant to mark as current, or null when nothing plays. */
  playhead: () => number | null;
  /** Start of the recording being written now. */
  recordingSince: () => number | null;
  onSeek: (t: number) => void;
  onView: (v: Span) => void;
  onHover: (h: Hover | null) => void;
}

/** The timeline's canvas: view state, input and drawing. */
export class TimelineView {
  private colorBy: 'state' | 'label' = 'state';
  private live = true;
  private view: Span;
  private goal: Span;
  /** Keep the newest moment, or the playhead, in sight until the user moves the view. */
  private follow = true;
  private raf = 0;
  private drawn = '';
  private pointers = new Map<number, number>();
  private drag: { x: number; view: Span; moved: boolean; mode: 'pan' | 'scrub' | 'map' } | null = null;
  private pinch: { dist: number; mid: number; view: Span } | null = null;
  private hoverX: number | null = null;
  private scrubbed: number | null = null;
  private hatch: CanvasPattern | null = null;
  private g: CanvasRenderingContext2D;
  private calm = matchMedia('(prefers-reduced-motion: reduce)');

  constructor(private canvas: HTMLCanvasElement, private source: TimelineSource, private hooks: TimelineHooks, span: number) {
    this.g = canvas.getContext('2d')!;
    const t = now();
    this.view = this.goal = { s: t - span * 0.97, e: t + span * 0.03 };
    canvas.addEventListener('wheel', this.wheel, { passive: false });
    canvas.addEventListener('pointerdown', this.down);
    canvas.addEventListener('pointermove', this.move);
    canvas.addEventListener('pointerup', this.up);
    canvas.addEventListener('pointercancel', this.cancel);
    canvas.addEventListener('pointerleave', this.leave);
    this.raf = requestAnimationFrame(this.frame);
    source.want(this.goal);
  }
  destroy() {
    cancelAnimationFrame(this.raf);
    const c = this.canvas;
    c.removeEventListener('wheel', this.wheel);
    c.removeEventListener('pointerdown', this.down);
    c.removeEventListener('pointermove', this.move);
    c.removeEventListener('pointerup', this.up);
    c.removeEventListener('pointercancel', this.cancel);
    c.removeEventListener('pointerleave', this.leave);
  }

  get span() { return this.goal.e - this.goal.s; }
  get range() { return this.goal; }
  setLive(on: boolean) { this.live = on; this.follow = true; }
  setColor(by: 'state' | 'label') { this.colorBy = by; }
  /** Zooms to `span`, keeping the playhead (or the newest moment) where it can be seen. */
  zoomTo(span: number) {
    const p = this.hooks.playhead() ?? now(), v = this.goal;
    const at = p >= v.s && p <= v.e ? p : (v.s + v.e) / 2;
    const f = Math.min(0.9, Math.max(0.1, (at - v.s) / (v.e - v.s)));
    this.setView({ s: at - span * f, e: at + span * (1 - f) });
  }
  zoomBy(k: number, at?: number) {
    const v = this.goal, a = at ?? Math.min(v.e, Math.max(v.s, this.hooks.playhead() ?? (v.s + v.e) / 2));
    const span = Math.min(MAX_SPAN * 1.03, Math.max(MIN_SPAN, (v.e - v.s) * k)), f = (a - v.s) / (v.e - v.s);
    this.setView({ s: a - span * f, e: a + span * (1 - f) });
  }
  pan(fraction: number) { const d = this.span * fraction; this.follow = false; this.setView({ s: this.goal.s + d, e: this.goal.e + d }); }
  reveal(t: number) {
    const v = this.goal, span = v.e - v.s;
    if (t < v.s + span * 0.03 || t > v.e - span * 0.03) this.setView({ s: t - span / 2, e: t + span / 2 });
    this.follow = true;
  }
  private setView(v: Span, instant = false) {
    const t = now(), span = Math.min(MAX_SPAN * 1.03, Math.max(MIN_SPAN, v.e - v.s)), pad = span * 0.03;
    const s = Math.max(t - MAX_SPAN - pad, Math.min(v.s, t + pad - span));
    this.goal = { s, e: s + span };
    if (instant || this.calm.matches) this.view = this.goal;
    this.source.want(this.goal);
    this.hooks.onView(this.goal);
  }

  // Input ------------------------------------------------------------------
  private box() { return this.canvas.getBoundingClientRect(); }
  private width() { return Math.max(1, this.canvas.clientWidth - GUTTER); }
  private timeAt(x: number, v = this.view) { return v.s + ((x - GUTTER) / this.width()) * (v.e - v.s); }
  private xAt(t: number) { return GUTTER + ((t - this.view.s) / (this.view.e - this.view.s)) * this.width(); }

  private wheel = (e: WheelEvent) => {
    e.preventDefault();
    const unit = e.deltaMode === 1 ? 32 : e.deltaMode === 2 ? 400 : 1;
    const dx = (e.shiftKey && !e.deltaX ? e.deltaY : e.deltaX) * unit, dy = e.shiftKey ? 0 : e.deltaY * unit;
    if (Math.abs(dx) > Math.abs(dy)) return this.pan(dx / this.width());
    const x = Math.max(GUTTER, e.clientX - this.box().left);
    if (this.live) this.follow = now() < this.goal.e;
    // A mouse notch is about 100; pinching on a trackpad sends small deltas with ctrl held.
    this.zoomBy(Math.exp(Math.max(-300, Math.min(300, dy)) * (e.ctrlKey ? 0.01 : 0.0022)), this.timeAt(x, this.goal));
  };
  private down = (e: PointerEvent) => {
    if (e.button !== 0) return;
    const b = this.box(), x = e.clientX - b.left, y = e.clientY - b.top;
    this.canvas.setPointerCapture(e.pointerId);
    this.pointers.set(e.pointerId, x);
    if (this.pointers.size === 2) {
      const [p, q] = [...this.pointers.values()] as [number, number];
      this.pinch = { dist: Math.max(10, Math.abs(p - q)), mid: this.timeAt((p + q) / 2), view: this.goal };
      this.drag = null;
      return;
    }
    const head = this.hooks.playhead();
    const mode = y > b.height - MAP - 2 ? 'map' : head !== null && !this.live && Math.abs(x - this.xAt(head)) < 7 ? 'scrub' : 'pan';
    this.drag = { x, view: this.goal, moved: false, mode };
    if (mode === 'map') this.moveMap(x);
  };
  private moveMap(x: number) {
    const t = now() - MAX_SPAN * (1 - (x - GUTTER) / this.width()), half = this.span / 2;
    this.follow = false;
    this.setView({ s: t - half, e: t + half });
  }
  private move = (e: PointerEvent) => {
    const x = e.clientX - this.box().left;
    if (this.pointers.has(e.pointerId)) this.pointers.set(e.pointerId, x);
    this.hoverX = e.pointerType === 'touch' ? null : x;
    if (this.pinch && this.pointers.size === 2) {
      const [p, q] = [...this.pointers.values()] as [number, number], v = this.pinch.view;
      const span = Math.min(MAX_SPAN, Math.max(MIN_SPAN, ((v.e - v.s) * this.pinch.dist) / Math.max(10, Math.abs(p - q))));
      const s = this.pinch.mid - (((p + q) / 2 - GUTTER) / this.width()) * span;
      this.follow = false;
      return this.setView({ s, e: s + span }, true);
    }
    const d = this.drag;
    if (d) {
      if (!d.moved && Math.abs(x - d.x) < 4) return;
      d.moved = true;
      if (d.mode === 'map') this.moveMap(x);
      else if (d.mode === 'scrub') { this.scrubbed = Math.min(now(), this.timeAt(x)); this.hooks.onSeek(this.scrubbed); }
      else {
        const dt = ((d.x - x) / this.width()) * (d.view.e - d.view.s);
        this.follow = false;
        this.setView({ s: d.view.s + dt, e: d.view.e + dt }, true);
      }
    }
    this.emitHover();
  };
  private up = (e: PointerEvent) => {
    const d = this.drag, x = e.clientX - this.box().left;
    this.pointers.delete(e.pointerId);
    this.scrubbed = null;
    if (this.pinch) { if (!this.pointers.size) this.pinch = null; return; }
    this.drag = null;
    if (!d || d.moved || d.mode === 'map' || x < GUTTER) return;
    const mark = this.markAt(x);
    this.follow = true;
    this.hooks.onSeek(mark && this.pxPerMs() * (mark.e - mark.s) < 12 ? mark.s : Math.min(now(), this.timeAt(x)));
  };
  private cancel = (e: PointerEvent) => { this.pointers.delete(e.pointerId); this.drag = this.pinch = this.scrubbed = null; };
  private leave = () => { this.hoverX = null; this.emitHover(); };
  private pxPerMs() { return this.width() / (this.view.e - this.view.s); }

  private markAt(x: number): Mark | null {
    const l = this.source.layer(this.view)?.passages;
    if (!l) return null;
    const t = this.timeAt(x), slop = 4 / this.pxPerMs();
    let best: Mark | null = null, dist = slop;
    for (let i = Math.max(0, lowerBound(l, t - slop) - 1); i < l.length && l[i]!.s <= t + slop; i++) {
      const m = l[i]!, d = t < m.s ? m.s - t : t > m.e ? t - m.e : 0;
      if (d <= dist) { best = m; dist = d; }
    }
    return best;
  }
  private emitHover() {
    const x = this.hoverX;
    if (x === null || x < GUTTER || this.drag?.mode === 'map' || (this.drag?.moved && this.drag.mode === 'pan')) return this.hooks.onHover(null);
    const t = this.timeAt(x);
    if (t > now()) return this.hooks.onHover(null);
    const l = this.source.layer(this.view);
    let gap: Hover['gap'] = null;
    if (l) {
      const inside = (s: Span[]) => { const i = s[lowerBound(s, t)]; return !!i && i.s <= t; };
      const since = this.hooks.recordingSince();
      if (inside(l.offline)) gap = 'offline';
      else if (!inside(l.recordings) && !(since !== null && t >= since)) gap = l.mode === 'motion' ? 'idle' : t < firstFootage() ? null : 'missing';
      else if (l.motion[lowerBound(l.motion, t)]?.person && inside(l.motion)) gap = 'person';
    }
    this.hooks.onHover({ x, width: this.canvas.clientWidth, t, mark: this.markAt(x), gap, precise: this.pxPerMs() > 1 / 500 });
  }

  // Drawing ----------------------------------------------------------------
  private frame = () => {
    this.raf = requestAnimationFrame(this.frame);
    const c = this.canvas, W = c.clientWidth, H = c.clientHeight, dpr = devicePixelRatio || 1;
    if (W < 80 || H < 40) return;
    const head = this.scrubbed ?? this.hooks.playhead(), t = now();
    if (this.follow && !this.drag) {
      const span = this.span;
      if (this.live) { if (Math.abs(this.goal.e - (t + span * 0.03)) > span / W / 2) this.setView({ s: t - span * 0.97, e: t + span * 0.03 }, Math.abs(this.view.e - this.goal.e) < span / 50); }
      else if (head !== null && (head > this.goal.e - span * 0.02 || head < this.goal.s)) this.setView({ s: head - span * 0.1, e: head + span * 0.9 });
    }
    const a = this.view, b = this.goal, near = (b.e - b.s) / W / 4;
    if (a !== b) this.view = Math.abs(a.s - b.s) < near && Math.abs(a.e - b.e) < near ? b : { s: a.s + (b.s - a.s) * 0.3, e: a.e + (b.e - a.e) * 0.3 };
    const v = this.view, px = (v.e - v.s) / W;
    const since = this.hooks.recordingSince();
    const sig = [W, H, dpr, textVersion(), firstFootage(), v.s, v.e, this.source.version, this.colorBy, this.live, this.hoverX, head === null ? '' : Math.round((head - v.s) / px), Math.round((t - v.s) / px), since].join();
    if (sig === this.drawn) return;
    this.drawn = sig;
    if (c.width !== Math.round(W * dpr) || c.height !== Math.round(H * dpr)) { c.width = Math.round(W * dpr); c.height = Math.round(H * dpr); this.hatch = null; }
    this.g.setTransform(dpr, 0, 0, dpr, 0, 0);
    this.draw(W, H, t, head, since);
  };

  private draw(W: number, H: number, t: number, head: number | null, since: number | null) {
    const g = this.g, v = this.view, layer = this.source.layer(v);
    const lanes = H - AXIS - MAP - 4, foot = Math.max(10, Math.round(lanes * 0.18)), mot = Math.max(12, Math.round(lanes * 0.24)), pas = lanes - foot - mot - 2;
    const yP = AXIS, yM = yP + pas + 1, yF = yM + mot + 1, bottom = yF + foot;
    g.fillStyle = '#0b0c0d';
    g.fillRect(0, 0, W, H);
    g.font = `11px ${canvasFont()}`;
    g.textBaseline = 'middle';
    g.save();
    g.beginPath();
    g.rect(GUTTER, 0, W - GUTTER, H);
    g.clip();
    g.fillStyle = '#121415';
    g.fillRect(GUTTER, yP, W, pas);
    g.fillRect(GUTTER, yM, W, mot);
    g.fillRect(GUTTER, yF, W, foot);
    this.axis(W, bottom);
    if (layer) {
      this.footage(layer, W, yP, yF, foot, bottom);
      this.motion(layer, W, yM, mot);
      this.passages(layer, W, yP, pas);
    } else {
      g.fillStyle = this.source.error ? COLOR.alarm : '#8b9196';
      g.font = `12px ${canvasFont()}`;
      g.fillText(this.source.error ? tr()('timeline_failed', { why: this.source.error }) : tr()('timeline_loading'), GUTTER + 12, yP + pas / 2);
    }
    const xn = this.xAt(t);
    if (since !== null && xn > GUTTER) { const x = Math.max(GUTTER, this.xAt(since)); g.fillStyle = COLOR.alarm; g.fillRect(x, yF, Math.max(2, xn - x), foot); }
    if (xn < W) {
      g.fillStyle = '#0b0c0d';
      g.fillRect(xn, AXIS, W - xn, bottom - AXIS);
      g.fillStyle = this.live ? COLOR.alarm : '#6b7075';
      g.fillRect(Math.round(xn), 0, this.live ? 2 : 1, bottom);
    }
    if (this.hoverX !== null && this.hoverX > GUTTER) { g.fillStyle = 'rgba(255,255,255,.35)'; g.fillRect(Math.round(this.hoverX), AXIS, 1, bottom - AXIS); }
    if (head !== null && !this.live) {
      const x = Math.round(this.xAt(head));
      g.fillStyle = COLOR.select;
      g.fillRect(x - 1, 0, 2, bottom);
      g.font = `600 11px ${canvasFont()}`;
      const text = this.pxPerMs() > 1 / 500 ? fTimeMs(head) : fTime(head), w = g.measureText(text).width + 8;
      const fx = Math.min(W - w, Math.max(GUTTER, x - w / 2));
      g.fillRect(fx, 1, w, AXIS - 4);
      g.fillStyle = '#04101f';
      g.fillText(text, fx + 4, AXIS / 2 - 0.5);
    }
    this.map(W, H, t, head);
    g.restore();

    g.fillStyle = '#17191b';
    g.fillRect(0, 0, GUTTER, H);
    g.fillStyle = '#2a2d30';
    g.fillRect(GUTTER - 1, 0, 1, H);
    g.fillStyle = '#a4aab0';
    g.fillText(fMonthDay(Math.max(v.s, t - MAX_SPAN)), 5, AXIS / 2);
    g.font = `11px ${canvasFont()}`;
    g.fillText(tr()('dir_in'), 5, yP + pas * 0.27);
    g.fillText(tr()('dir_out'), 5, yP + pas * 0.75);
    g.fillText(tr()('motion_word'), 5, yM + mot / 2 + 0.5);
    g.fillText(tr()('recording'), 5, yF + foot / 2 + 0.5);
    g.fillText(fSpan(MAX_SPAN), 5, H - MAP / 2 - 0.5);
  }

  private axis(W: number, bottom: number) {
    const g = this.g, v = this.view, pms = this.pxPerMs();
    const step = STEPS.find((s) => s * pms >= 64), small = STEPS.find((s) => s * pms >= 7);
    const line = (t: number, strong: number) => { g.fillStyle = strong === 2 ? '#4a4f54' : strong ? '#2a2d30' : '#1c1f21'; g.fillRect(Math.round(this.xAt(t)), strong ? AXIS - 6 : AXIS - 3, 1, bottom); };
    const dayPx = DAY * pms, every = step ? 1 : dayPx >= 52 ? 1 : dayPx * 2 >= 52 ? 2 : dayPx * 5 >= 52 ? 5 : 7;
    for (let d = dayStart(v.s), i = 0; d < v.e && i < 40; i++) {
      const next = dayStart(d, 1);
      const each = (st: number, f: (t: number) => void) => { for (let t = d + Math.max(0, Math.ceil((v.s - d) / st)) * st; t < Math.min(next, v.e); t += st) f(t); };
      if (small && small !== step) each(small, (t) => line(t, 0));
      if (step) each(step, (t) => {
        if (t === d) return;
        line(t, 1);
        // The date label takes the space just after midnight.
        if ((t - d) * pms < 84) return;
        g.fillStyle = '#9aa0a6';
        g.fillText(step < 60_000 ? fTime(t) : fMinute(t), this.xAt(t) + 3, AXIS / 2);
      });
      line(d, 2);
      if (step || Math.round(d / DAY) % every === 0) {
        g.fillStyle = '#e4e6e8';
        g.fillText(step || dayPx >= 80 ? `${fMonthDay(d)} ` : fMonthDay(d), this.xAt(d) + 3, AXIS / 2);
        if (step || dayPx >= 80) { g.font = `11px ${canvasFont()}`; g.fillText(fWeekday(d), this.xAt(d) + 41, AXIS / 2); g.font = `11px ${canvasFont()}`; }
      }
      d = next;
    }
    void W;
  }

  private footage(l: Layer, W: number, yP: number, yF: number, foot: number, bottom: number) {
    const g = this.g, v = this.view;
    if (l.mode === 'continuous') { const x = Math.max(GUTTER, Math.min(W, this.xAt(firstFootage()))); g.fillStyle = this.stripes(); g.fillRect(x, yF, W - x, foot); } // whatever is not covered below is missing
    g.fillStyle = '#7d868e';
    let until = -1;
    for (let i = lowerBound(l.recordings, v.s); i < l.recordings.length && l.recordings[i]!.s < v.e; i++) {
      const r = l.recordings[i]!, x = Math.max(until, this.xAt(r.s)), e = Math.max(x + 1, this.xAt(r.e));
      if (e - x >= 0.5) g.fillRect(x, yF, e - x, foot);
      until = e;
    }
    for (let i = lowerBound(l.offline, v.s); i < l.offline.length && l.offline[i]!.s < v.e; i++) {
      const o = l.offline[i]!, x = this.xAt(o.s), w = Math.max(2, this.xAt(o.e) - x);
      g.fillStyle = '#0b0c0d';
      g.fillRect(x, yP, w, bottom - yP);
      g.fillStyle = this.stripes();
      g.fillRect(x, yP, w, bottom - yP);
      g.fillStyle = COLOR.alarm;
      g.fillRect(x, yP, 1, bottom - yP);
      g.fillRect(x + w - 1, yP, 1, bottom - yP);
      if (w > 60) {
        g.font = `600 11px ${canvasFont()}`;
        const tx = Math.max(GUTTER, x) + 6;
        g.fillStyle = '#0b0c0d';
        g.fillRect(tx - 3, yP + 4, 47, 15);
        g.fillStyle = '#ff8f88';
        g.fillText(tr()('outage'), tx, yP + 12);
        g.font = `11px ${canvasFont()}`;
      }
    }
  }
  private stripes(): CanvasPattern | string {
    if (this.hatch) return this.hatch;
    const c = document.createElement('canvas'), k = 8;
    c.width = c.height = k;
    const g = c.getContext('2d')!;
    g.strokeStyle = 'rgba(255,59,48,.42)';
    g.lineWidth = 1.6;
    for (const o of [-k, 0, k]) { g.beginPath(); g.moveTo(o - 1, k + 1); g.lineTo(o + k + 1, -1); g.stroke(); }
    return (this.hatch = this.g.createPattern(c, 'repeat')) ?? 'rgba(255,59,48,.25)';
  }

  private motion(l: Layer, W: number, y: number, h: number) {
    const g = this.g, v = this.view;
    // Kept only because somebody was in view, without motion.
    for (let i = lowerBound(l.motion, v.s); i < l.motion.length && l.motion[i]!.s < v.e; i++) {
      const m = l.motion[i]!, x = this.xAt(m.s);
      if (m.person) { g.fillStyle = STILL; g.fillRect(x, y + h - Math.max(3, h / 3), Math.max(1, this.xAt(m.e) - x), Math.max(3, h / 3)); }
    }
    g.fillStyle = '#b9c0c6';
    let col = -1, top = 0;
    const flush = () => { if (col >= 0) g.fillRect(col, y + h - top, 1, top); };
    for (let i = lowerBound(l.motion, v.s); i < l.motion.length && l.motion[i]!.s < v.e; i++) {
      const m = l.motion[i]!;
      if (m.person) continue;
      const x = this.xAt(m.s), w = this.xAt(m.e) - x, tall = Math.max(2, Math.sqrt(m.peak / l.peak) * (h - 1));
      if (w >= 1.5) { g.fillRect(x, y + h - tall, w, tall); continue; }
      const c = Math.floor(x);
      if (c !== col) { flush(); col = c; top = 0; }
      top = Math.max(top, tall);
    }
    flush();
    void W;
  }

  private tint(m: Mark) {
    if (this.colorBy === 'label' && m.color) return LABEL_HEX[m.color] ?? COLOR.noface;
    return m.personId === null ? COLOR.noface : m.registered ? COLOR.registered : COLOR.unregistered;
  }
  private passages(l: Layer, W: number, y: number, h: number) {
    const g = this.g, v = this.view, list = l.passages, mid = y + Math.round(h / 2);
    g.fillStyle = '#24272a';
    g.fillRect(GUTTER, mid, W, 1);
    const from = Math.max(0, lowerBound(list, v.s) - 2);
    if ((lowerBound(list, v.e) - from) * 9 > this.width()) {
      // Too many to tell apart: entries stack upwards and exits downwards.
      const cw = 4, cols = new Map<number, { up: Map<string, number>; dn: Map<string, number>; a: number; b: number }>();
      let max = 4;
      for (let i = from; i < list.length && list[i]!.s < v.e; i++) {
        const m = list[i]!, c = Math.floor((m.s / (v.e - v.s)) * this.width() / cw); // columns are fixed in time, so panning does not make them flicker
        let b = cols.get(c);
        if (!b) cols.set(c, (b = { up: new Map(), dn: new Map(), a: 0, b: 0 }));
        const side = m.direction === 'out' ? b.dn : b.up, k = this.tint(m);
        side.set(k, (side.get(k) ?? 0) + 1);
        max = Math.max(max, m.direction === 'out' ? ++b.b : ++b.a);
      }
      const unit = (h / 2 - 2) / max, x0 = ((v.s / (v.e - v.s)) * this.width()) / cw;
      for (const [c, b] of cols) {
        const x = GUTTER + (c - x0) * cw;
        let yy = mid;
        for (const [k, n] of b.up) { g.fillStyle = k; g.fillRect(x, yy - n * unit, cw - 1, n * unit); yy -= n * unit; }
        yy = mid + 1;
        for (const [k, n] of b.dn) { g.fillStyle = k; g.fillRect(x, yy, cw - 1, n * unit); yy += n * unit; }
      }
      return;
    }
    g.font = `11px ${canvasFont()}`;
    const half = Math.floor(h / 2) - 2, end = { up: -1, dn: -1 }, row = Math.min(half, 18);
    for (let i = from; i < list.length && list[i]!.s < v.e; i++) {
      const m = list[i]!, x = this.xAt(m.s), w = Math.max(3, this.xAt(m.e) - x), out = m.direction === 'out', key = out ? 'dn' : 'up';
      const top = m.direction === 'unknown' ? mid - row / 2 : out ? mid + 2 : mid - row - 1;
      g.fillStyle = this.tint(m);
      g.fillRect(x, top, w, row);
      const name = m.personId === null ? tr()('no_face') : nameOf(m), tw = g.measureText(name).width;
      const nextOne = list.slice(i + 1, i + 6).find((n) => (n.direction === 'out') === out);
      const left = Math.max(x, GUTTER), inside = x + w - left > tw + 6, room = nextOne ? this.xAt(nextOne.s) - x - w : Infinity;
      if (inside) { g.fillStyle = '#000'; g.fillText(name, left + 4, top + row / 2 + 0.5); }
      else if (x + w >= GUTTER && room > tw + 8 && end[key] < x) g.fillText(name, x + w + 3, top + row / 2 + 0.5);
      end[key] = x + w;
    }
    g.font = `11px ${canvasFont()}`;
  }

  /** All 31 days with the current view marked. */
  private map(W: number, H: number, t: number, head: number | null) {
    const g = this.g, y = H - MAP, h = MAP - 1, w = this.width(), at = (x: number) => GUTTER + ((x - (t - MAX_SPAN)) / MAX_SPAN) * w;
    g.fillStyle = '#0b0c0d';
    g.fillRect(GUTTER, y - 3, W, MAP + 3);
    g.fillStyle = '#121415';
    g.fillRect(GUTTER, y, W, h);
    const l = this.source.all();
    if (l) {
      g.fillStyle = '#4c5359';
      for (const r of l.recordings) g.fillRect(at(r.s), y + 3, Math.max(0.6, at(r.e) - at(r.s)), h - 6);
      g.fillStyle = COLOR.alarm;
      for (const o of l.offline) g.fillRect(at(o.s), y + 2, Math.max(1, at(o.e) - at(o.s)), h - 4);
    }
    const a = at(this.view.s), b = Math.max(a + 3, at(this.view.e));
    g.fillStyle = 'rgba(74,158,255,.25)';
    g.fillRect(a, y, b - a, h);
    g.strokeStyle = COLOR.select;
    g.lineWidth = 1;
    g.strokeRect(a + 0.5, y + 0.5, b - a - 1, h - 1);
    if (head !== null && !this.live) { g.fillStyle = '#fff'; g.fillRect(at(head), y, 1, h); }
  }

  describe(t: number) { return `${fDate(t)} ${this.pxPerMs() > 1 / 500 ? fTimeMs(t) : fTime(t)}`; }
}

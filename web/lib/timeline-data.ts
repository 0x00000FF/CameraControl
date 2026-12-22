import { api, errorText, isAbort } from './api';
import { iso, ms, now } from './time';
import type { Direction, LabelColor, TimelineData } from './types';

export const DAY = 86_400_000, MAX_SPAN = 31 * DAY;
export interface Span { s: number; e: number }
export interface MotionSpan extends Span { peak: number }
export interface Mark extends Span {
  id: number; direction: Direction; personId: number | null; name: string | null;
  temp_no: number | null; registered: boolean; color: LabelColor | null;
}
export interface Layer extends Span {
  mode: 'motion' | 'continuous';
  offline: Span[];
  recordings: Span[];
  motion: MotionSpan[];
  passages: Mark[];
  peak: number;
}
export interface TimelineFilter { people: number[]; labels: number[] }

/** Index of the first item ending after `t`; items are sorted and barely overlap. */
export function lowerBound(l: Span[], t: number) {
  let a = 0, b = l.length;
  while (a < b) { const m = (a + b) >> 1; if (l[m]!.e <= t) a = m + 1; else b = m; }
  return a;
}
const spans = (l: { started_at: string; ended_at: string }[]): Span[] => l.map((x) => ({ s: ms(x.started_at), e: ms(x.ended_at) }));

/** One coarse layer over all 31 days, and exact ones where the view has been zoomed in. */
export class TimelineSource {
  version = 0;
  error: string | null = null;
  private overview: Layer | null = null;
  private details: Layer[] = [];
  private filter: TimelineFilter = { people: [], labels: [] };
  private pending = new Map<string, AbortController>();
  private lastView: Span = { s: 0, e: 0 };
  private wait = 0;
  private timer = 0;
  private overviewAt = 0;

  constructor(private changed: () => void) {}

  start() {
    this.timer = window.setInterval(() => { if (!document.hidden) this.refresh(); }, 15_000);
    void this.loadOverview();
  }
  stop() { clearInterval(this.timer); clearTimeout(this.wait); this.pending.forEach((a) => a.abort()); this.pending.clear(); }

  setFilter(f: TimelineFilter) {
    if (JSON.stringify(f) === JSON.stringify(this.filter)) return;
    this.filter = f;
    this.details = [];
    void this.loadOverview();
    this.want(this.lastView);
  }
  /** Brings in what happened since the last load. */
  refresh(soon = false) {
    if (now() - this.overviewAt > (soon ? 8000 : 60_000)) void this.loadOverview();
    if (this.lastView.e > now() - 60_000 && this.lastView.e - this.lastView.s < 2 * DAY) void this.loadDetail(this.lastView);
  }
  /** End of the latest finished recording. */
  newest() { return Math.max(0, ...[this.overview, ...this.details].map((l) => l?.recordings.at(-1)?.e ?? 0)); }
  all(): Layer | null { return this.overview; }
  layer(v: Span): Layer | null {
    const end = Math.min(v.e, now() - 20_000);
    let best: Layer | null = null;
    for (const l of this.details) if (l.s <= v.s && l.e >= end && (!best || l.e >= best.e)) best = l;
    return best ?? this.overview;
  }
  /** Called with each new view; loads detail once it settles. */
  want(v: Span) {
    this.lastView = v;
    clearTimeout(this.wait);
    if (v.e - v.s >= 2 * DAY || !this.overview || this.layer(v) !== this.overview) return;
    this.wait = window.setTimeout(() => void this.loadDetail(v), 120);
  }

  private async loadOverview() {
    const to = now();
    this.overviewAt = to;
    const l = await this.fetch('overview', { s: to - MAX_SPAN, e: to });
    if (l) { this.overview = l; this.bump(); this.want(this.lastView); }
  }
  private async loadDetail(v: Span) {
    const pad = Math.max((v.e - v.s) * 1.5, 3_600_000), to = Math.min(v.e + pad, now());
    if (to <= v.s - pad) return;
    const l = await this.fetch('detail', { s: v.s - pad, e: to });
    if (!l) return;
    this.details = [...this.details.filter((d) => !(d.s >= l.s && d.e <= l.e)), l].slice(-8);
    this.bump();
  }
  private bump() { this.version++; this.changed(); }
  private async fetch(kind: string, r: Span): Promise<Layer | null> {
    this.pending.get(kind)?.abort();
    const abort = new AbortController();
    this.pending.set(kind, abort);
    try {
      const d = await api<TimelineData>('GET', 'timeline', { query: { from: iso(r.s), to: iso(r.e), person_id: this.filter.people, label_id: this.filter.labels }, signal: abort.signal });
      this.error = null;
      const motion = d.motion.map((m) => ({ s: ms(m.started_at), e: ms(m.ended_at), peak: m.peak }));
      return {
        ...r, mode: d.mode, offline: spans(d.offline), recordings: spans(d.recordings), motion,
        passages: d.passages.map((p) => ({ s: ms(p.started_at), e: ms(p.ended_at), id: p.id, direction: p.direction, personId: p.person_id, name: p.name, temp_no: p.temp_no, registered: p.registered, color: p.color })),
        peak: motion.reduce((a, m) => Math.max(a, m.peak), 0.001),
      };
    } catch (e) {
      if (!isAbort(e)) { this.error = errorText(e); this.bump(); }
      return null;
    } finally { if (this.pending.get(kind) === abort) this.pending.delete(kind); }
  }
}

import { tr } from './i18n';
import { api, errorText } from './api';
import { checkSession } from './session';
import { iso, ms, now } from './time';
import type { Recording } from './types';

export interface Segment { id: number; start: number; end: number; bytes: number }
export interface PlaybackState {
  playing: boolean;
  loading: boolean;
  segment: Segment | null;
  error: (() => string) | null;
  /** The newest finished recording has been played to its end. */
  ended: boolean;
}

const HOUR = 3_600_000;

/** Finished recordings by hour, fetched as playback reaches them. */
class Index {
  private bins = new Map<number, { at: number; list: Promise<Segment[]> }>();
  private fetch(from: number, to: number) {
    return api<Recording[]>('GET', 'recordings', { query: { from: iso(from), to: iso(to) } })
      .then((l) => l.map((r) => ({ id: r.id, start: ms(r.started_at), end: ms(r.ended_at), bytes: r.bytes })).filter((s) => s.end > from && s.start < to));
  }
  private bin(n: number) {
    const hit = this.bins.get(n);
    // Hours that may still gain recordings go stale quickly.
    if (hit && ((n + 1) * HOUR < hit.at - 120_000 || now() - hit.at < 5000)) return hit.list;
    const list = this.fetch(n * HOUR, (n + 1) * HOUR);
    this.bins.set(n, { at: now(), list });
    list.catch(() => this.bins.delete(n));
    if (this.bins.size > 200) this.bins.delete(this.bins.keys().next().value!);
    return list;
  }
  /** The segment containing `t`, or else the first one after it. */
  async from(t: number): Promise<Segment | null> {
    const n = Math.floor(t / HOUR), hit = first(await this.bin(n), t) ?? first(await this.bin(n + 1), t);
    if (hit) return hit;
    for (let a = (n + 2) * HOUR; a < now(); a += 24 * HOUR) {
      const s = first(await this.fetch(a, a + 24 * HOUR), t);
      if (s) return s;
    }
    return null;
  }
  async before(t: number): Promise<Segment | null> {
    const n = Math.floor(t / HOUR);
    const last = (l: Segment[]) => l.filter((s) => s.start < t).at(-1) ?? null;
    const hit = last(await this.bin(n)) ?? last(await this.bin(n - 1));
    if (hit) return hit;
    for (let b = (n - 1) * HOUR, i = 0; i < 31; i++, b -= 24 * HOUR) {
      const s = last(await this.fetch(b - 24 * HOUR, b));
      if (s) return s;
    }
    return null;
  }
}
const first = (l: Segment[], t: number) => l.find((s) => s.end > t) ?? null;
const same = (a: Segment | null, b: Segment | null) => a?.id === b?.id;

/** Plays recordings as one continuous stretch: two video elements, the idle one preloading what follows. */
export class SegmentPlayer {
  state: PlaybackState = { playing: false, loading: false, segment: null, error: null, ended: false };
  onJump: (from: number, to: number, idle: boolean) => void = () => {};
  private front: HTMLVideoElement;
  private back: HTMLVideoElement;
  private index = new Index();
  private next: Segment | null = null;
  private preparing = false;
  private target: number | null = null;
  private seq = 0;
  private rate = 1;
  private wantPlay = false;
  private timer = 0;
  /** Media time of the frame each element last put on screen. */
  private shown = new WeakMap<HTMLVideoElement, number>();
  private alive = true;

  constructor(a: HTMLVideoElement, b: HTMLVideoElement, private onState: (s: PlaybackState) => void) {
    this.front = a;
    this.back = b;
    for (const v of [a, b]) {
      v.muted = true;
      v.playsInline = true;
      v.addEventListener('ended', this.ended);
      v.addEventListener('error', this.failed);
      v.addEventListener('seeked', this.seeked);
      v.addEventListener('playing', this.settled);
      v.addEventListener('waiting', this.waiting);
    }
    for (const v of [a, b]) this.watchFrames(v);
    this.timer = window.setInterval(this.prepare, 500);
  }
  destroy() {
    this.alive = false;
    clearInterval(this.timer);
    this.seq++;
    for (const v of [this.front, this.back]) {
      v.removeEventListener('ended', this.ended);
      v.removeEventListener('error', this.failed);
      v.removeEventListener('seeked', this.seeked);
      v.removeEventListener('playing', this.settled);
      v.removeEventListener('waiting', this.waiting);
      unload(v);
    }
  }
  private set(p: Partial<PlaybackState>) { this.state = { ...this.state, ...p }; this.onState(this.state); }
  private get wall() { return this.state.segment ? this.state.segment.start + this.front.currentTime * 1000 : null; }

  private watchFrames(v: HTMLVideoElement) {
    if (!('requestVideoFrameCallback' in v)) return;
    const next = () => v.requestVideoFrameCallback((_, m) => { if (!this.alive) return; this.shown.set(v, m.mediaTime); next(); });
    next();
  }
  /** Instant of the very frame on screen, which lags `time()` while seeking; null while there is none. */
  frameTime() {
    const v = this.front, seg = this.state.segment;
    if (!seg || v.readyState < 2) return null;
    return seg.start + (this.shown.get(v) ?? v.currentTime) * 1000;
  }
  /** Start of the recording that playback will cross into. */
  nextStart() { return this.next?.start ?? null; }

  /** Instant of the frame on screen, or being sought. */
  time() { return this.target ?? this.wall; }

  async covers(t: number) { const s = await this.index.from(t).catch(() => null); return !!s && s.start <= t; }

  /** Goes to `t`; inside a gap, to the nearest recording. */
  async seek(t: number, play = this.wantPlay) {
    const seq = ++this.seq;
    this.wantPlay = play;
    this.target = t;
    const cur = this.state.segment;
    if (cur && t >= cur.start && t < cur.end && !this.state.error) return this.place(cur, t);
    this.set({ loading: true, error: null, ended: false });
    try {
      let seg = await this.index.from(t);
      if (seq !== this.seq) return;
      if (!seg || seg.start > t) {
        const prev = await this.index.before(t);
        if (seq !== this.seq) return;
        const back = prev && (!seg || t - prev.end < seg.start - t);
        if (back) seg = prev;
        if (!seg) { this.target = null; return this.set({ loading: false, playing: false, error: () => tr()('no_recordings') }); }
        const to = back ? Math.max(seg.start, seg.end - 1000) : seg.start;
        this.onJump(t, to, false);
        t = this.target = to;
      }
      this.place(seg, t);
    } catch (e) {
      if (seq === this.seq) { this.target = null; this.set({ loading: false, playing: false, error: () => errorText(e) }); }
    }
  }

  private place(seg: Segment, t: number) {
    if (!same(seg, this.state.segment)) {
      if (same(seg, this.next) && this.back.readyState >= 1) this.swap();
      else { this.shown.delete(this.front); this.front.src = `/api/recordings/${seg.id}.mp4`; this.front.preload = 'auto'; }
      this.next = null;
    }
    this.set({ segment: seg, loading: true, error: null, ended: false });
    this.target = t;
    this.apply();
  }
  /** One seek at a time: while scrubbing, only the latest target matters. */
  private apply(): void {
    const v = this.front, seg = this.state.segment;
    if (this.target === null || !seg) return;
    if (v.readyState < 1) { v.addEventListener('loadedmetadata', () => { if (v === this.front) this.apply(); }, { once: true }); return; }
    if (v.seeking) return;
    const limit = Number.isFinite(v.duration) ? Math.max(0, v.duration - 0.02) : Infinity;
    const at = Math.min(limit, Math.max(0, (this.target - seg.start) / 1000));
    if (Math.abs(v.currentTime - at) < 0.0005) return this.seeked({ target: v } as unknown as Event);
    this.sought = this.target;
    v.currentTime = at;
  }
  private sought: number | null = null;
  private seeked = (e: Event) => {
    if (e.target !== this.front) return;
    if (this.target !== null && this.sought !== null && this.sought !== this.target) { this.sought = null; return this.apply(); }
    this.target = this.sought = null;
    this.run();
    if (!this.wantPlay) this.set({ loading: false, playing: false });
  };
  private run() {
    this.front.playbackRate = this.rate;
    if (this.wantPlay) this.front.play().catch((e: unknown) => { if (e instanceof DOMException && e.name === 'NotAllowedError') { this.wantPlay = false; this.set({ playing: false, loading: false }); } });
    else this.front.pause();
  }
  private settled = (e: Event) => { if (e.target === this.front) this.set({ loading: false, playing: true }); };
  private waiting = (e: Event) => { if (e.target === this.front && !this.state.ended) this.set({ loading: true }); };

  private swap() {
    const old = this.front;
    this.front = this.back;
    this.back = old;
    old.pause();
    this.front.dataset.front = '1';
    delete old.dataset.front;
  }
  private prepare = async () => {
    const seg = this.state.segment, v = this.front;
    if (!seg || this.preparing || this.next || !this.state.playing) return;
    if ((seg.end - seg.start) / 1000 - v.currentTime > 12 * Math.max(1, this.rate)) return;
    this.preparing = true;
    try {
      const n = await this.index.from(seg.end + 1);
      if (same(this.state.segment, seg) && n && !same(n, seg)) {
        this.next = n;
        this.back.preload = 'auto';
        this.shown.delete(this.back);
        this.back.src = `/api/recordings/${n.id}.mp4`;
      }
    } catch { /* tried again at the end of the segment */ } finally { this.preparing = false; }
  };
  private ended = async (e: Event) => {
    const seg = this.state.segment;
    if (e.target !== this.front || !seg || this.target !== null) return;
    const seq = this.seq;
    try {
      const n = this.next ?? (await this.index.from(seg.end + 1));
      if (seq !== this.seq) return;
      if (!n || same(n, seg)) { this.wantPlay = false; return this.set({ playing: false, loading: false, ended: true }); }
      if (n.start - seg.end > 1500) this.onJump(seg.end, n.start, true);
      this.place(n, n.start);
    } catch (err) { this.set({ playing: false, loading: false, error: () => errorText(err) }); }
  };
  private failed = async (e: Event) => {
    const v = e.target as HTMLVideoElement;
    if (!v.getAttribute('src')) return;
    if (v !== this.front) { this.next = null; unload(v); return; }
    const seg = this.state.segment, seq = this.seq;
    let why = () => tr()('file_unplayable');
    try {
      const r = await fetch(`/api/recordings/${seg?.id}.mp4`, { headers: { range: 'bytes=0-0' } });
      if (r.status === 401) { void checkSession(); why = () => tr()('need_sign_in'); }
      else if (r.status === 404) why = () => tr()('recording_expired');
    } catch { why = () => tr()('err_network'); }
    if (seq !== this.seq) return;
    this.target = null;
    this.set({ playing: false, loading: false, error: why });
  };

  play() {
    this.wantPlay = true;
    const t = this.time();
    if (t === null) return;
    if (this.state.error || this.state.ended) void this.seek(this.state.ended ? this.state.segment!.start : t, true);
    else this.run();
  }
  pause() { this.wantPlay = false; this.front.pause(); this.set({ playing: false, loading: false }); }
  toggle() { if (this.wantPlay) this.pause(); else this.play(); }
  setRate(r: number) { this.rate = r; this.front.playbackRate = r; }
  /** Steps whole frames, crossing into the neighbouring recording at the edges. */
  step(frames: number, fps: number) {
    const t = this.time(), seg = this.state.segment;
    if (t === null || !seg) return;
    this.pause();
    const to = t + (frames * 1000) / fps;
    if (to >= seg.end) void this.index.from(seg.end + 1).then((n) => { if (n) this.place(n, n.start); }, () => {});
    else if (to < seg.start) void this.index.before(seg.start).then((p) => { if (p) this.place(p, p.end - 1000 / fps); }, () => {});
    else void this.seek(to, false);
  }
  video() { return this.front; }
}
function unload(v: HTMLVideoElement) { v.removeAttribute('src'); v.load(); }

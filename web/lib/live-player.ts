import { tr } from './i18n';
import { wsUrl } from './events';
import { checkSession } from './session';

export type LiveState =
  | { mode: 'connecting' }
  | { mode: 'live' }
  | { mode: 'retry'; at: number; why: () => string }
  | { mode: 'snapshot'; why: () => string };

type Source = typeof MediaSource;
const mediaSource = (): Source | undefined => {
  const w = window as unknown as { MediaSource?: Source; ManagedMediaSource?: Source };
  return w.MediaSource ?? w.ManagedMediaSource; // iPhone has only the managed one
};

const HIDDEN_GRACE = 15_000, SILENCE = 6000, KEEP_BEHIND = 12, MAX_QUEUE = 24 << 20;

/** Plays `WS /api/live` near the live edge and gets back there after any failure. */
export class LivePlayer {
  /** Seconds between the newest buffered frame and the one shown. */
  latency = 0;
  private ws: WebSocket | null = null;
  private media: MediaSource | null = null;
  private buffer: SourceBuffer | null = null;
  private url = '';
  private queue: ArrayBuffer[] = [];
  private queued = 0;
  private lastData = 0;
  private lastChunk = 0;
  private gap = 0.2;
  private lastTime = -1;
  private stuckSince = 0;
  private playing = false;
  private tries = 0;
  private decodeFailures = 0;
  private timers = { retry: 0, watch: 0, hidden: 0, snapshot: 0 };
  private stopped = true;
  private state: LiveState = { mode: 'connecting' };

  constructor(private video: HTMLVideoElement, private image: HTMLImageElement, private onState: (s: LiveState) => void) {}

  start() {
    if (!this.stopped) return;
    this.stopped = false;
    this.tries = this.decodeFailures = 0;
    document.addEventListener('visibilitychange', this.visibility);
    this.timers.watch = window.setInterval(this.watch, 250);
    this.connect();
  }
  stop() {
    this.stopped = true;
    document.removeEventListener('visibilitychange', this.visibility);
    Object.values(this.timers).forEach((t) => { clearTimeout(t); clearInterval(t); });
    this.close();
    this.showImage(null);
  }

  /** Tries again now, e.g. after signing in. */
  kick() { if (!this.stopped && this.state.mode === 'retry') { this.tries = 0; this.connect(); } }

  private set(s: LiveState) { this.state = s; if (!this.stopped) this.onState(s); }

  private close() {
    clearTimeout(this.timers.retry);
    const ws = this.ws;
    this.ws = null;
    ws?.close();
    this.media = this.buffer = null;
    this.queue = [];
    this.queued = 0;
    this.playing = false;
    if (this.url) { URL.revokeObjectURL(this.url); this.url = ''; this.video.removeAttribute('src'); this.video.load(); }
  }

  private connect = () => {
    this.close();
    if (!mediaSource()) return this.fallback(() => tr()('no_mse'));
    if (this.state.mode !== 'snapshot') this.set({ mode: 'connecting' });
    const ws = (this.ws = new WebSocket(wsUrl('live')));
    ws.binaryType = 'arraybuffer';
    this.lastData = performance.now();
    ws.onmessage = (m) => {
      this.lastData = performance.now();
      if (typeof m.data === 'string') this.open(m.data);
      else this.push(m.data as ArrayBuffer);
    };
    ws.onclose = (e) => {
      if (this.ws !== ws) return;
      const opened = this.playing;
      if (!opened) void checkSession();
      this.retry(() => (e.code === 1012 ? tr()('encoder_restarted') : e.code === 1013 ? tr()('video_not_ready') : tr()('video_lost')), e.code === 1012 ? 400 : undefined);
    };
  };

  private retry(why: () => string, wait = Math.min(8000, 500 * 2 ** this.tries)) {
    this.tries++;
    this.close();
    if (this.stopped) return;
    if (this.state.mode !== 'snapshot') this.set({ mode: 'retry', at: Date.now() + wait, why });
    this.timers.retry = window.setTimeout(this.connect, wait);
  }

  /** The stream arrived but could not be decoded. */
  private failed(why: () => string) {
    this.decodeFailures++;
    if (this.decodeFailures >= 3) this.fallback(why);
    else this.retry(why);
  }

  private fallback(why: () => string) {
    this.close();
    if (this.stopped) return;
    if (this.state.mode !== 'snapshot') { this.set({ mode: 'snapshot', why }); this.poll(); }
    // A new encoder configuration may well be playable.
    if (mediaSource()) this.timers.retry = window.setTimeout(this.connect, 30_000);
  }

  private poll = async () => {
    if (this.stopped || this.state.mode !== 'snapshot') return;
    const began = performance.now();
    if (!document.hidden) {
      try {
        const r = await fetch('/api/live/snapshot.jpg', { cache: 'no-store' });
        if (r.status === 401) void checkSession();
        if (r.ok && this.state.mode === 'snapshot' && !this.stopped) this.showImage(await r.blob());
      } catch { /* the next round tries again */ }
    }
    this.timers.snapshot = window.setTimeout(this.poll, Math.max(100, 500 - (performance.now() - began)));
  };
  private showImage(b: Blob | null) {
    const old = this.image.src;
    if (b) this.image.src = URL.createObjectURL(b); else this.image.removeAttribute('src');
    if (old.startsWith('blob:')) URL.revokeObjectURL(old);
  }

  private open(text: string) {
    const Source = mediaSource()!;
    let type: string;
    try { type = `video/mp4; codecs="${(JSON.parse(text) as { codec: string }).codec}"`; } catch { return this.failed(() => tr()('video_info_bad')); }
    if (!Source.isTypeSupported(type)) return this.fallback(() => tr()('codec_unsupported', { codec: type.slice(19, -1) }));
    const media = (this.media = new Source());
    this.video.disableRemotePlayback = true; // required by ManagedMediaSource
    this.video.src = this.url = URL.createObjectURL(media);
    media.addEventListener('sourceopen', () => {
      if (this.media !== media) return;
      try { this.buffer = media.addSourceBuffer(type); } catch { return this.failed(() => tr()('decoder_failed')); }
      this.buffer.addEventListener('updateend', this.drain);
      this.buffer.addEventListener('error', () => { if (this.media === media) this.failed(() => tr()('data_bad')); });
      this.drain();
    }, { once: true });
    this.video.onerror = () => { if (this.media === media) this.failed(() => tr()('decode_failed')); };
  }

  private push(data: ArrayBuffer) {
    const t = performance.now();
    if (this.lastChunk) this.gap = Math.max((t - this.lastChunk) / 1000, this.gap * 0.98);
    this.lastChunk = t;
    this.queue.push(data);
    this.queued += data.byteLength;
    if (this.queued > MAX_QUEUE) return this.retry(() => tr()('video_behind'), 0);
    this.drain();
  }

  private drain = () => {
    const b = this.buffer;
    if (!b || b.updating || this.media?.readyState !== 'open') return;
    const start = b.buffered.length ? b.buffered.start(0) : 0, at = this.video.currentTime;
    try {
      if (at - start > KEEP_BEHIND * 2) return b.remove(start, at - KEEP_BEHIND);
      const next = this.queue[0];
      if (!next) return;
      b.appendBuffer(next);
      this.queue.shift();
      this.queued -= next.byteLength;
    } catch (e) {
      if (e instanceof DOMException && e.name === 'QuotaExceededError' && at - start > 1) b.remove(start, at - 0.5);
      else this.failed(() => tr()('buffer_error'));
    }
  };

  private watch = () => {
    const v = this.video, t = performance.now();
    if (this.ws && t - this.lastData > SILENCE) return this.retry(() => tr()('no_video_data'));
    if (!this.buffer || !v.buffered.length) return;
    const end = v.buffered.end(v.buffered.length - 1), last = v.buffered.start(v.buffered.length - 1);
    // One late chunk must not stall playback, so stay a little more than one chunk behind.
    const target = Math.min(1.5, Math.max(0.12, Math.min(this.gap, 1) * 1.4));
    if (v.currentTime < last || end - v.currentTime > target + 1.5) v.currentTime = Math.max(last, end - target);
    this.latency = Math.max(0, end - v.currentTime);
    v.playbackRate = this.latency > target + 0.25 ? 1.08 : this.latency < target * 0.4 ? 0.97 : 1;
    if (v.paused && !document.hidden) v.play().catch(() => {});
    if (v.currentTime !== this.lastTime) {
      this.lastTime = v.currentTime;
      this.stuckSince = t;
      if (!this.playing && v.readyState >= 2) {
        this.playing = true;
        this.tries = this.decodeFailures = 0;
        clearTimeout(this.timers.snapshot);
        this.set({ mode: 'live' });
        this.showImage(null);
      }
    } else if (!document.hidden && t - this.stuckSince > 4000) {
      this.stuckSince = t;
      this.failed(() => tr()('video_stuck'));
    }
  };

  private visibility = () => {
    clearTimeout(this.timers.hidden);
    if (document.hidden) {
      this.timers.hidden = window.setTimeout(() => { this.close(); }, HIDDEN_GRACE);
      return;
    }
    this.stuckSince = performance.now();
    this.gap = 0.2;
    this.lastChunk = 0;
    if (!this.ws && !this.stopped) { this.tries = 0; this.connect(); } // otherwise watch() jumps to the edge
  };
}

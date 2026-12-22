import type { Person } from './types';
import { tr } from './i18n';
import { saveUrl, request } from './api';
import { statusStore } from './events';
import { LivePlayer, type LiveState } from './live-player';
import { Overlay, type Box } from './overlay';
import { SegmentPlayer, type PlaybackState } from './segment-player';
import { Store } from './store';
import { fStamp, now, p3 } from './time';
import { LiveTracks, RecordedTracks } from './tracks';

export interface StageElements { live: HTMLVideoElement; still: HTMLImageElement; a: HTMLVideoElement; b: HTMLVideoElement; canvas: HTMLCanvasElement }
export interface Notice { from: number; to: number; idle: boolean; at: number }
const IDLE: PlaybackState = { playing: false, loading: false, segment: null, error: null, ended: false };

/** Everything behind one picture: the live stream, recorded playback and the boxes over either. */
export class Stage {
  readonly mode: Store<'live' | 'playback'>;
  readonly live = new Store<LiveState>({ mode: 'connecting' });
  readonly playback = new Store<PlaybackState>(IDLE);
  readonly rate = new Store(1);
  /** Playback went somewhere other than asked, or skipped footage that does not exist. */
  readonly notice = new Store<Notice | null>(null);
  readonly liveTracks = new LiveTracks();
  readonly recorded = new RecordedTracks();
  private els: StageElements | null = null;
  private stream: LivePlayer | null = null;
  private player: SegmentPlayer | null = null;
  private overlay: Overlay | null = null;

  constructor(readonly hasLive: boolean) { this.mode = new Store<'live' | 'playback'>(hasLive ? 'live' : 'playback'); }

  attach(els: StageElements, onPick: (b: Box) => void, known: (id: number) => Person | undefined) {
    this.els = els;
    const stream = (this.stream = new LivePlayer(els.live, els.still, this.live.set));
    const player = (this.player = new SegmentPlayer(els.a, els.b, this.playback.set));
    const overlay = (this.overlay = new Overlay(els.canvas));
    player.onJump = (from, to, idle) => this.notice.set({ from, to, idle, at: Date.now() });
    player.setRate(this.rate.get());
    this.liveTracks.delay = () => (this.live.get().mode === 'live' ? stream.latency : 0);
    overlay.onPick = onPick;
    this.liveTracks.known = known;
    overlay.read = () => {
      const cam = statusStore.get()?.camera, v = this.mode.get() === 'live' ? els.live : player.video();
      overlay.door = this.mode.get() === 'live' || player.frameTime() !== null ? (cam?.door ?? null) : null;
      if (v.videoWidth) overlay.size = { w: v.videoWidth, h: v.videoHeight };
      else if (cam) overlay.size = { w: cam.width, h: cam.height };
      if (this.mode.get() === 'live') { const m = this.live.get().mode; return m === 'live' || m === 'snapshot' ? this.liveTracks.read() : []; }
      const t = player.frameTime();
      if (t === null) return [];
      const next = player.nextStart();
      this.recorded.want([t, t + 40_000 * Math.max(1, this.rate.get()), ...(next === null ? [] : [next])]);
      return this.recorded.at(t);
    };
    if (this.mode.get() === 'live') stream.start();
    return () => { stream.stop(); player.destroy(); overlay.destroy(); this.els = this.stream = this.player = this.overlay = null; };
  }

  /** Instant shown, or null while live. */
  time = () => (this.mode.get() === 'live' ? null : (this.player?.time() ?? null));

  /** Plays from `t`. False when that moment is still being written. */
  async seek(t: number, play?: boolean): Promise<boolean> {
    const p = this.player;
    if (!p) return false;
    if (now() - t < 150_000 && !(await p.covers(t))) {
      const c = statusStore.get()?.capture;
      if (now() - t < 90_000 || c?.recording) return false;
    }
    if (this.player !== p) return false;
    if (this.mode.get() === 'live') { this.stream?.stop(); this.mode.set('playback'); play ??= true; }
    this.notice.set(null);
    await p.seek(t, play);
    return true;
  }
  goLive() {
    if (!this.hasLive || this.mode.get() === 'live') return;
    this.player?.pause();
    this.notice.set(null);
    this.mode.set('live');
    this.stream?.start();
  }
  toggle() { if (this.mode.get() === 'playback') this.player?.toggle(); }
  pause() { this.player?.pause(); }
  step(n: number) { if (this.mode.get() === 'playback') this.player?.step(n, statusStore.get()?.camera.fps || 30); }
  setRate(r: number) { this.rate.set(r); this.player?.setRate(r); }
  resume() { this.stream?.kick(); this.recorded.invalidate(); }

  async snapshot() {
    const name = (t: number) => `cctv-${fStamp(t)}-${p3(new Date(t).getUTCMilliseconds())}.jpg`;
    let blob: Blob | null, t = now();
    if (this.mode.get() === 'live') blob = await (await request('GET', 'live/snapshot.jpg')).blob();
    else {
      const v = this.player?.video();
      if (!v?.videoWidth) throw new Error(tr()('nothing_to_save'));
      t = this.player!.frameTime() ?? t;
      const c = document.createElement('canvas');
      c.width = v.videoWidth;
      c.height = v.videoHeight;
      c.getContext('2d')!.drawImage(v, 0, 0);
      blob = await new Promise<Blob | null>((ok) => c.toBlob(ok, 'image/jpeg', 0.95));
    }
    if (!blob) throw new Error(tr()('snapshot_failed'));
    const url = URL.createObjectURL(blob);
    saveUrl(url, name(t));
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
    return name(t);
  }
  /** For tests: what is drawn, and for which frame. */
  probe() { return { frame: this.player?.frameTime() ?? null, segment: this.playback.get().segment, boxes: this.overlay?.boxes ?? [], video: this.player?.video().currentTime, latency: this.stream?.latency, els: !!this.els }; }
}

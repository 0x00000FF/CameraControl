import { api } from './api';
import { mix, type Box } from './overlay';
import { iso, now } from './time';
import type { NormRect, Person, RecordedTrack, Track } from './types';

/** Points further apart than this are a gap, not a movement. */
const GAP = 1000, BIN = 120_000, PAD = 2000;

/** Live tracks, held back by as much as the picture lags behind the events. */
export class LiveTracks {
  private samples: { at: number; tracks: Track[] }[] = [];
  /** Seconds of video buffered ahead of the frame on screen. */
  delay: () => number = () => 0;
  known: (id: number) => Person | undefined = () => undefined;

  push(tracks: Track[]) {
    this.samples.push({ at: performance.now(), tracks });
    if (this.samples.length > 60) this.samples.splice(0, 30);
  }
  read = (): Box[] => {
    const t = performance.now() - this.delay() * 1000;
    let i = this.samples.length - 1;
    while (i >= 0 && this.samples[i]!.at > t) i--;
    const a = this.samples[i], b = this.samples[i + 1];
    if (!a || t - a.at > GAP) return [];
    const k = b ? (t - a.at) / Math.max(1, b.at - a.at) : 0;
    return a.tracks.map((x) => {
      const who = x.person_id === null ? undefined : this.known(x.person_id), y = b?.tracks.find((o) => o.track_id === x.track_id) ?? x;
      return {
        body: mix(x.body, y.body, k), face: mix(x.face, y.face, k), personId: x.person_id, passageId: null, name: who ? who.name : x.label || null, temp_no: who?.temp_no ?? null, similarity: x.similarity,
        // The event does not say; the directory soon knows every id.
        registered: who?.registered ?? false,
      };
    });
  };
}

interface Path { box: Omit<Box, 'body' | 'face'>; points: { t: number; body: NormRect | null; face: NormRect | null }[] }
interface Bin { at: number; paths: Path[]; loading: boolean }

/** Boxes of recorded footage in two-minute pieces, fetched ahead of playback. */
export class RecordedTracks {
  private bins = new Map<number, Bin>();
  private stale = 0;

  /** Identities may have been corrected: load again, keeping what is shown until then. */
  invalidate() { this.stale = Date.now(); }

  /** Makes sure boxes around each instant are, or soon will be, here. */
  want(times: number[]) {
    for (const t of times) {
      const n = Math.floor(t / BIN), old = this.bins.get(n);
      const fresh = old && (old.loading || (old.at > this.stale && ((n + 1) * BIN + 30_000 < now() || Date.now() - old.at < 5000)));
      if (fresh || n * BIN > now()) continue;
      const bin: Bin = { at: Date.now(), paths: old?.paths ?? [], loading: true };
      this.bins.delete(n);
      this.bins.set(n, bin);
      if (this.bins.size > 40) this.bins.delete(this.bins.keys().next().value!);
      const from = n * BIN - PAD;
      api<{ tracks: RecordedTrack[] }>('GET', 'tracks', { query: { from: iso(from), to: iso((n + 1) * BIN + PAD) } }).then(({ tracks }) => {
        bin.paths = tracks.map((x) => ({
          box: { personId: x.person?.id ?? null, passageId: x.passage_id, name: x.person?.name ?? null, temp_no: x.person?.temp_no ?? null, registered: !!x.person?.registered, similarity: x.similarity },
          points: x.points.map((p) => ({ ...p, t: p.t + from })),
        }));
      }, () => { bin.at = Date.now(); }).finally(() => { bin.loading = false; });
    }
  }

  at(t: number): Box[] {
    const out: Box[] = [];
    for (const { box, points: p } of this.bins.get(Math.floor(t / BIN))?.paths ?? []) {
      let a = 0, b = p.length;
      while (a < b) { const m = (a + b) >> 1; if (p[m]!.t <= t) a = m + 1; else b = m; }
      const prev = p[a - 1], next = p[a];
      if (prev && next && next.t - prev.t <= GAP) { const k = (t - prev.t) / (next.t - prev.t); out.push({ ...box, body: mix(prev.body, next.body, k), face: mix(prev.face, next.face, k) }); }
      // The first and last point still cover the frames nearest to them.
      else if (prev && t - prev.t < 70) out.push({ ...box, body: prev.body, face: prev.face });
      else if (next && next.t - t < 70) out.push({ ...box, body: next.body, face: next.face });
    }
    return out;
  }
}

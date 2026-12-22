import { canvasFont, textVersion } from './font';
import { nameOf, tr } from './i18n';
import { Store } from './store';
import type { NormRect } from './types';

export const COLOR = { registered: '#35c46a', unregistered: '#f0a322', noface: '#9aa0a6', door: '#8fa3b5', select: '#4a9eff', alarm: '#ff3b30' };

export interface OverlayOptions { all: boolean; body: boolean; face: boolean; name: boolean; similarity: boolean; door: boolean }
const KEY = 'cctv.overlay', DEFAULTS: OverlayOptions = { all: true, body: true, face: true, name: true, similarity: true, door: true };
function saved(): OverlayOptions {
  try { return { ...DEFAULTS, ...(JSON.parse(localStorage.getItem(KEY) ?? '{}') as Partial<OverlayOptions>) }; } catch { return DEFAULTS; }
}
/** What to draw, remembered per browser. */
export const overlayOptions = new Store<OverlayOptions>(typeof window === 'undefined' ? DEFAULTS : saved());
overlayOptions.subscribe(() => { try { localStorage.setItem(KEY, JSON.stringify(overlayOptions.get())); } catch { /* private mode: lasts until reload */ } });

/** One tracked person at one instant, live or recorded. */
export interface Box {
  body: NormRect | null;
  face: NormRect | null;
  personId: number | null;
  passageId: number | null;
  name: string | null;
  temp_no: number | null;
  registered: boolean;
  similarity: number | null;
}
export const mix = (a: NormRect | null, b: NormRect | null, k: number): NormRect | null =>
  a && b ? { x: a.x + (b.x - a.x) * k, y: a.y + (b.y - a.y) * k, w: a.w + (b.w - a.w) * k, h: a.h + (b.h - a.h) * k } : k < 0.5 ? a : b;

/**
 * Draws boxes over the picture on animation frames; React is not involved.
 * `read` gives the boxes for the frame now on screen, whatever clock that follows.
 */
export class Overlay {
  door: NormRect | null = null;
  size = { w: 16, h: 9 };
  read: () => Box[] = () => [];
  onPick: (b: Box) => void = () => {};
  /** Last boxes drawn, for hit testing. */
  boxes: Box[] = [];
  private raf = 0;
  private drawn = '';

  constructor(private canvas: HTMLCanvasElement) {
    this.raf = requestAnimationFrame(this.frame);
    canvas.addEventListener('click', this.click);
    canvas.addEventListener('pointermove', this.hover);
  }
  destroy() {
    cancelAnimationFrame(this.raf);
    this.canvas.removeEventListener('click', this.click);
    this.canvas.removeEventListener('pointermove', this.hover);
  }

  /** The picture is letterboxed inside the stage. */
  private place(r: NormRect) {
    const W = this.canvas.clientWidth, H = this.canvas.clientHeight, k = Math.min(W / this.size.w, H / this.size.h), w = this.size.w * k, h = this.size.h * k;
    return [(W - w) / 2 + r.x * w, (H - h) / 2 + r.y * h, r.w * w, r.h * h] as const;
  }
  private hit(e: MouseEvent) {
    const o = this.canvas.getBoundingClientRect(), x = e.clientX - o.left, y = e.clientY - o.top;
    let best: Box | null = null, area = Infinity;
    for (const b of this.boxes) {
      const r = b.body ?? b.face;
      if (!r || (b.personId === null && b.passageId === null)) continue;
      const [bx, by, w, h] = this.place(r);
      if (x >= bx - 3 && x <= bx + w + 3 && y >= by - 18 && y <= by + h + 3 && w * h < area) { best = b; area = w * h; }
    }
    return best;
  }
  private click = (e: MouseEvent) => { const b = this.hit(e); if (b) { e.stopPropagation(); this.onPick(b); } };
  private hover = (e: PointerEvent) => { this.canvas.classList.toggle('over', !!this.hit(e)); };

  private frame = () => {
    this.raf = requestAnimationFrame(this.frame);
    const c = this.canvas, dpr = devicePixelRatio || 1, W = c.clientWidth, H = c.clientHeight, o = overlayOptions.get();
    if (!W || !H) return;
    this.boxes = o.all ? this.read() : [];
    const sig = JSON.stringify([W, H, dpr, textVersion(), o, this.size, this.door, this.boxes]);
    if (this.drawn === sig) return;
    this.drawn = sig;
    if (c.width !== Math.round(W * dpr) || c.height !== Math.round(H * dpr)) { c.width = Math.round(W * dpr); c.height = Math.round(H * dpr); }
    const g = c.getContext('2d')!;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, W, H);
    if (!o.all) return;
    g.save();
    g.beginPath();
    g.rect(...this.place({ x: 0, y: 0, w: 1, h: 1 }));
    g.clip();
    g.font = `600 ${W < 500 ? 11 : 12}px ${canvasFont()}`;
    g.textBaseline = 'middle';
    if (this.door && o.door) {
      const [x, y, w, h] = this.place(this.door);
      g.strokeStyle = COLOR.door;
      g.lineWidth = 1;
      g.setLineDash([6, 4]);
      g.strokeRect(x, y, w, h);
      g.setLineDash([]);
      tag(g, tr()('door'), x, y + h - 17, COLOR.door, false);
    }
    for (const b of this.boxes) {
      const color = b.personId === null ? COLOR.noface : b.registered ? COLOR.registered : COLOR.unregistered;
      if (b.body && o.body) brackets(g, ...this.place(b.body), color);
      if (b.face && o.face) { g.strokeStyle = color; g.lineWidth = 1.5; g.strokeRect(...this.place(b.face)); }
      const at = (o.body && b.body) || (o.face && b.face) || b.body || b.face;
      const text = [o.name && (b.personId === null ? tr()('not_identified') : nameOf(b)), o.similarity && b.similarity !== null && `${(b.similarity * 100).toFixed(0)}%`].filter(Boolean).join(' ');
      if (at && text) { const [x, y] = this.place(at); tag(g, text, x, y >= 18 ? y - 17 : y, color, true); }
    }
    g.restore();
  };
}

function tag(g: CanvasRenderingContext2D, text: string, x: number, y: number, color: string, solid: boolean) {
  g.fillStyle = solid ? color : 'rgba(0,0,0,.6)';
  g.fillRect(x - (solid ? 1 : 0), y, g.measureText(text).width + 9, 17);
  g.fillStyle = solid ? '#000' : color;
  g.fillText(text, x + 4, y + 9);
}
function brackets(g: CanvasRenderingContext2D, x: number, y: number, w: number, h: number, color: string) {
  const l = Math.min(18, w / 3, h / 3);
  g.strokeStyle = color;
  g.globalAlpha = 0.5;
  g.lineWidth = 1;
  g.strokeRect(x, y, w, h);
  g.globalAlpha = 1;
  g.lineWidth = 2.5;
  g.beginPath();
  for (const [cx, cy, dx, dy] of [[x, y, 1, 1], [x + w, y, -1, 1], [x, y + h, 1, -1], [x + w, y + h, -1, -1]] as const) {
    g.moveTo(cx + dx * l, cy);
    g.lineTo(cx, cy);
    g.lineTo(cx, cy + dy * l);
  }
  g.stroke();
}

import { currentLocale } from './i18n';

// Every time on screen is in the server's timezone, taken from /api/session.
let zone = 'UTC';
let fmt = make(zone);
let skew = 0;

function make(timeZone: string) {
  return new Intl.DateTimeFormat('en-US', {
    timeZone, hourCycle: 'h23', year: 'numeric', month: '2-digit', day: '2-digit',
    hour: '2-digit', minute: '2-digit', second: '2-digit', weekday: 'short',
  });
}
export function setZone(tz: string) {
  try { fmt = make(tz); zone = tz; } catch { fmt = make('UTC'); zone = 'UTC'; }
}
export const getZone = () => zone;

/** `Date` headers have one-second resolution, so only a clearly wrong browser clock is corrected. */
export function syncClock(dateHeader: string | null) {
  const d = dateHeader ? Date.parse(dateHeader) + 500 - Date.now() : NaN;
  skew = Number.isFinite(d) && Math.abs(d) > 2000 ? d : 0;
}
export const now = () => Date.now() + skew;
export const ms = (t: string) => Date.parse(t);
export const iso = (t: number) => new Date(t).toISOString();

export interface Wall { y: number; mo: number; d: number; h: number; mi: number; s: number; ms: number; wd: number }
const WD = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
const weekdayCache = new Map<string, string[]>();
/** Short names, Sunday first, in the chosen language. */
export function weekdays(): string[] {
  const l = currentLocale();
  let w = weekdayCache.get(l);
  if (!w) { const f = new Intl.DateTimeFormat(l, { weekday: 'short', timeZone: 'UTC' }); weekdayCache.set(l, (w = Array.from({ length: 7 }, (_, i) => f.format(Date.UTC(2023, 0, 1 + i))))); }
  return w;
}

export function wall(t: number): Wall {
  const w: Wall = { y: 0, mo: 0, d: 0, h: 0, mi: 0, s: 0, ms: ((Math.floor(t) % 1000) + 1000) % 1000, wd: 0 };
  for (const p of fmt.formatToParts(t)) {
    if (p.type === 'year') w.y = +p.value;
    else if (p.type === 'month') w.mo = +p.value;
    else if (p.type === 'day') w.d = +p.value;
    else if (p.type === 'hour') w.h = +p.value;
    else if (p.type === 'minute') w.mi = +p.value;
    else if (p.type === 'second') w.s = +p.value;
    else if (p.type === 'weekday') w.wd = WD.indexOf(p.value);
  }
  return w;
}
const offset = (t: number) => { const w = wall(t); return Date.UTC(w.y, w.mo - 1, w.d, w.h, w.mi, w.s, w.ms) - Math.floor(t); };

/** Instant of a wall-clock time in the server's zone; fields may overflow (day 0, hour 25). */
export function fromWall(y: number, mo: number, d: number, h = 0, mi = 0, s = 0, milli = 0) {
  const u = Date.UTC(y, mo - 1, d, h, mi, s, milli);
  const first = u - offset(u);
  return u - offset(first);
}
export const dayStart = (t: number, plus = 0) => { const w = wall(t); return fromWall(w.y, w.mo, w.d + plus); };

const p2 = (n: number) => String(n).padStart(2, '0');
export const p3 = (n: number) => String(n).padStart(3, '0');
export const fDate = (t: number) => { const w = wall(t); return `${w.y}-${p2(w.mo)}-${p2(w.d)}`; };
export const fMonthDay = (t: number) => { const w = wall(t); return `${p2(w.mo)}-${p2(w.d)}`; };
export const fMinute = (t: number) => { const w = wall(t); return `${p2(w.h)}:${p2(w.mi)}`; };
export const fTime = (t: number) => { const w = wall(t); return `${p2(w.h)}:${p2(w.mi)}:${p2(w.s)}`; };
export const fTimeMs = (t: number) => `${fTime(t)}.${p3(wall(t).ms)}`;
export const fDateTime = (t: number) => `${fDate(t)} ${fTime(t)}`;
export const fShort = (t: number) => `${fMonthDay(t)} ${fTime(t)}`;
export const fWeekday = (t: number) => weekdays()[wall(t).wd] ?? '';
export const fStamp = (t: number) => `${fDate(t).replaceAll('-', '')}-${fTime(t).replaceAll(':', '')}`;

/** Reads `YYYY-MM-DD HH:MM[:SS[.mmm]]`; the time may be left out, as may the date if `base` gives it. */
export function parseWall(text: string, base?: number): number | null {
  const m = /^\s*(?:(\d{4})[-./](\d{1,2})[-./](\d{1,2}))?[\sT]*(?:(\d{1,2}):(\d{2})(?::(\d{2})(?:\.(\d{1,3}))?)?)?\s*$/.exec(text);
  if (!m || (!m[1] && !m[4]) || (!m[1] && base === undefined)) return null;
  const b = m[1] ? { y: +m[1], mo: +m[2]!, d: +m[3]! } : wall(base!);
  const [h, mi, s, f] = [+(m[4] ?? 0), +(m[5] ?? 0), +(m[6] ?? 0), +(m[7] ?? '0').padEnd(3, '0')];
  if (h > 23 || mi > 59 || s > 59) return null;
  const t = fromWall(b.y, b.mo, b.d, h, mi, s, f), w = wall(t);
  return w.mo === b.mo && w.d === b.d ? t : null;
}

type Unit = 'second' | 'minute' | 'hour' | 'day';
const unitCache = new Map<string, Intl.NumberFormat>();
function unit(n: number, u: Unit) {
  // Narrow is `5s` in Japanese too, so it gets the short form; neither CJK language puts a space before the unit.
  const l = currentLocale(), key = `${l} ${u}`;
  let f = unitCache.get(key);
  if (!f) unitCache.set(key, (f = new Intl.NumberFormat(l, { style: 'unit', unit: u, unitDisplay: l === 'ja' ? 'short' : 'narrow' })));
  return l === 'en' ? f.format(n) : f.format(n).replace(/\s/g, '');
}
/** A duration in its two largest units. */
export function fSpan(milli: number) {
  const s = Math.max(0, Math.round(milli / 1000)), m = Math.floor(s / 60), h = Math.floor(m / 60);
  const [a, au, b, bu]: [number, Unit, number, Unit] = s < 60 ? [s, 'second', 0, 'second'] : s < 3600 ? [m, 'minute', s % 60, 'second'] : m < 1440 ? [h, 'hour', m % 60, 'minute'] : [Math.floor(h / 24), 'day', h % 24, 'hour'];
  return b ? `${unit(a, au)} ${unit(b, bu)}` : unit(a, au);
}
export function fBytes(n: number) {
  const u = ['B', 'KB', 'MB', 'GB', 'TB'];
  let i = 0;
  while (n >= 1000 && i < 4) { n /= 1000; i++; }
  return `${n < 10 && i ? n.toFixed(1) : Math.round(n)} ${u[i]}`;
}
export const fPct = (x: number | null, digits = 1) => (x === null ? '-' : (x * 100).toFixed(digits));

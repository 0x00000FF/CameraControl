import { currentLocale } from './i18n';

const KR = '"Noto Sans KR Variable"', JP = '"Noto Sans JP Variable"';
/** Font families for canvas text; the page gets the same through `--sans`. */
export const canvasFont = () => (currentLocale() === 'ja' ? `${JP}, ${KR}, sans-serif` : `${KR}, ${JP}, sans-serif`);

let loaded = 0;
/** Changes when canvas text has to be drawn again: a font slice arrived, or the language changed. */
export const textVersion = () => `${loaded}${currentLocale()}`;

// The fonts come in slices of some hundred characters. A browser never asks again
// for a slice that failed, so its characters would stay boxes until a reload.
const STUCK = 15_000, WAITS = [500, 2000, 5000, 15_000, 30_000];
const key = (f: { family: string; unicodeRange: string }) => `${f.family.replace(/["']/g, '')} ${f.unicodeRange.replace(/\s/g, '').toUpperCase()}`;
const waiting = new Map<string, () => void>();

/** Address of a slice, from the style sheet that declares it. */
function source(face: FontFace): string | null {
  for (const sheet of document.styleSheets) {
    let rules: CSSRuleList;
    try { rules = sheet.cssRules; } catch { continue; }
    for (const r of rules) {
      if (!(r instanceof CSSFontFaceRule) || key({ family: r.style.getPropertyValue('font-family'), unicodeRange: r.style.getPropertyValue('unicode-range') }) !== key(face)) continue;
      const url = /url\((['"]?)(.*?)\1\)/.exec(r.style.getPropertyValue('src'))?.[2];
      if (url) return new URL(url, sheet.href ?? location.href).href;
    }
  }
  return null;
}
/** Loads a slice again under the same description until it is there. */
function recover(face: FontFace) {
  const k = key(face), url = waiting.has(k) ? null : source(face);
  if (!url) return;
  let n = 0, timer: ReturnType<typeof setTimeout> | undefined;
  const attempt = async () => {
    clearTimeout(timer);
    timer = undefined;
    // `reload` passes by whatever broken answer the browser may have kept.
    try {
      const res = await fetch(url, { cache: 'reload', signal: AbortSignal.timeout(STUCK) });
      if (!res.ok) throw new Error(String(res.status));
      const again = new FontFace(face.family, await res.arrayBuffer(), { weight: face.weight, style: face.style, stretch: face.stretch, unicodeRange: face.unicodeRange });
      document.fonts.add(await again.load());
      waiting.delete(k);
      loaded++;
    } catch { timer = setTimeout(attempt, WAITS[Math.min(n++, WAITS.length - 1)]); }
  };
  waiting.set(k, () => { if (timer !== undefined) void attempt(); });
  timer = setTimeout(attempt, WAITS[0]);
}
if (typeof document !== 'undefined' && document.fonts) {
  const failed = () => document.fonts.forEach((f) => { if (f.status === 'error') recover(f); });
  document.fonts.addEventListener('loadingdone', () => { loaded++; });
  document.fonts.addEventListener('loadingerror', failed);
  document.fonts.addEventListener('loading', () => {
    const slow = [...document.fonts].filter((f) => f.status === 'loading');
    setTimeout(() => slow.forEach((f) => { if (f.status === 'loading') recover(f); }), STUCK);
  });
  addEventListener('online', () => waiting.forEach((retry) => retry()));
  // Some may have failed before this script ran.
  failed();
}

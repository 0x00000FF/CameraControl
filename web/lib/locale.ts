export const LOCALES = ['ko', 'en', 'ja'] as const;
export type Locale = (typeof LOCALES)[number];
export const LOCALE_NAMES: Record<Locale, string> = { ko: '\ud55c\uad6d\uc5b4', en: 'English', ja: '日本語' };
export const LOCALE_COOKIE = 'cctv_lang';

/** The cookie, else the browser's preference, else Korean. */
export function pickLocale(cookie: string | undefined, accept: string | null): Locale {
  const known = (x: string | undefined) => LOCALES.find((l) => l === x);
  const wanted = (accept ?? '').split(',').map((x) => { const [tag, ...p] = x.trim().split(';'); return { tag: tag!.slice(0, 2).toLowerCase(), q: Number(p.find((y) => y.trim().startsWith('q='))?.split('=')[1] ?? 1) }; }).sort((a, b) => b.q - a.q);
  return known(cookie) ?? wanted.map((w) => known(w.tag)).find(Boolean) ?? 'ko';
}

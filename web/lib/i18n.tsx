'use client';
import { fBytes, fDateTime, ms } from './time';
import { createContext, Fragment, useContext, useEffect, useState, type ReactNode } from 'react';
import { en } from '@/messages/en';
import { ja } from '@/messages/ja';
import { ko } from '@/messages/ko';
import { LOCALE_COOKIE, type Locale } from './locale';

export { LOCALE_NAMES, LOCALES, type Locale } from './locale';

type Names<S extends string> = S extends `${string}{${infer N}}${infer R}` ? (N extends `${infer A}|${string}` ? A : N) | Names<R> : never;
type Args<S extends string, V> = [Names<S>] extends [never] ? [] : [values: Record<Names<S>, V>];
export type Catalogue = Record<string, string>;
export interface Translator<M extends Catalogue> {
  <K extends keyof M>(key: K, ...values: Args<M[K], string | number>): string;
  /** The same with elements in place of values. */
  rich<K extends keyof M>(key: K, ...values: Args<M[K], ReactNode>): ReactNode;
  locale: Locale;
}

const PLACE = /\{(\w+)((?:\|[^|}]*)*)\}/g;
/** Text and values in turn. `{n}` is a value; `{n|day|days}` picks a word by the plural rules of the language. */
function pieces(locale: Locale, text: string, values: Record<string, ReactNode> = {}): ReactNode[] {
  const out: ReactNode[] = [];
  let at = 0;
  for (const m of text.matchAll(PLACE)) {
    const v = values[m[1]!], words = m[2]!.split('|').slice(1);
    out.push(text.slice(at, m.index), words.length ? words[new Intl.PluralRules(locale).select(Number(v)) === 'one' ? 0 : words.length - 1] : typeof v === 'number' ? v.toLocaleString(locale) : v);
    at = m.index + m[0].length;
  }
  out.push(text.slice(at));
  return out;
}

const Current = createContext<{ locale: Locale; change: (l: Locale) => void }>({ locale: 'ko', change: () => {} });
/** For code outside React, which only runs in the browser. */
let current: Locale = 'ko';

/** Hook and plain function for one set of catalogues. Components use the hook, so they follow a language change. */
export function createTranslator<const M extends Catalogue>(catalogues: { ko: M; en: { [K in keyof M]: string }; ja: { [K in keyof M]: string } }) {
  const make = (locale: Locale) => {
    const text = (key: keyof M) => (catalogues[locale] as M)[key] ?? String(key);
    const t = ((key: keyof M, values?: Record<string, ReactNode>) => pieces(locale, text(key), values).join('')) as unknown as Translator<M>;
    t.rich = ((key: keyof M, values?: Record<string, ReactNode>) => pieces(locale, text(key), values).map((p, i) => <Fragment key={i}>{p}</Fragment>)) as Translator<M>['rich'];
    t.locale = locale;
    return t;
  };
  const all = { ko: make('ko'), en: make('en'), ja: make('ja') };
  return { useT: () => all[useContext(Current).locale], now: () => all[current] };
}
const console_ = createTranslator({ ko, en, ja });
export type MessageKey = keyof typeof ko;
export const useT = console_.useT;
/** Translates now, for toasts, canvas and errors. */
export const tr = () => console_.now();
export const currentLocale = () => current;

export function useLocale() {
  const { locale, change } = useContext(Current);
  return [locale, change] as const;
}
const listeners = new Set<() => void>();
/** Runs after each language change; for canvases. */
export const onLocale = (f: () => void) => { listeners.add(f); return () => { listeners.delete(f); }; };

export function I18nProvider({ initial, children }: { initial: Locale; children: ReactNode }) {
  const [locale, setLocale] = useState(() => { current = initial; return initial; });
  const [change] = useState(() => (l: Locale) => {
    current = l;
    document.cookie = `${LOCALE_COOKIE}=${l}; path=/; max-age=31536000; samesite=lax`;
    setLocale(l);
  });
  useEffect(() => { document.documentElement.lang = locale; listeners.forEach((f) => f()); }, [locale]);
  return <Current value={{ locale, change }}>{children}</Current>;
}

// API codes -------------------------------------------------------------------
export interface Reason { code: string; params?: Record<string, string | number>; message: string }
/** Words an API code; a code that is not known here shows the server's English message. */
export function reasonText(r: Reason | string | null | undefined): string {
  if (!r || typeof r === 'string') return r ?? '';
  const t = tr(), key = `err_${r.code}`;
  if (!(key in ko)) return r.message || r.code;
  const need = [...ko[key as MessageKey].matchAll(PLACE)].map((m) => m[1]!);
  if (need.some((n) => r.params?.[n] == null)) return r.message || r.code;
  const params = Object.fromEntries(Object.entries(r.params ?? {}).map(([k, v]) => [k, typeof v === 'number' && k.endsWith('_bytes') ? fBytes(v) : k === 'time' && !Number.isNaN(ms(String(v))) ? fDateTime(ms(String(v))) : Array.isArray(v) ? (v as string[]).join(' ') : v]));
  return (t as unknown as (k: string, v?: object) => string)(key, params).replace(/ {2,}/g, ' ').replace(/ (?=[)）])/g, '');
}
/** Name of an entry of the audit log; one that is not known here stays as sent. */
export const actionText = (action: string) => (`act_${action}` in ko ? (tr() as unknown as (k: string) => string)(`act_${action}`) : action);
/** Display name; unregistered people have a number instead. */
export const nameOf = (p: { name: string | null; temp_no?: number | null }) => p.name ?? tr()('unregistered_n', { n: String(p.temp_no ?? '?') });

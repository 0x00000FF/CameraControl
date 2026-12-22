'use client';
import { createContext, useContext, useEffect, useState } from 'react';
import { api, ApiError, isAbort } from '@/lib/api';
import { createTranslator, reasonText, type Reason } from '@/lib/i18n';
import { fBytes } from '@/lib/time';
import { en } from './en';
import { ja } from './ja';
import { ko } from './ko';

const translator = createTranslator({ ko, en, ja });
export const useT = translator.useT;
export type T = ReturnType<typeof useT>;

export type Problem = Reason;
export type RunState = 'waiting' | 'running' | 'failed' | 'done';
export interface Action { id: string; state: RunState; started: number | null; ended: number | null; error: Problem | null; notes: Problem[] }
export interface Progress { state: RunState; actions: Action[] }
export type Source = 'database' | 'backup' | 'footage';
export interface Choices { existing: boolean; source: Source | null; backup: string | null; drop_encrypted: boolean; change_owner: boolean; reset_password: boolean; licensed: boolean; data_dir: string | null; database_dir: string | null; username: string | null }
export interface State {
  version: string; kind: 'compose' | 'systemd'; host: { name: string; user: string | null; timezone: string; repo: string; project: string }; address: string;
  choices: Choices; suggested: { data_dir: string | null; database_dir: string | null; old_databases: string[] }; progress: Progress; needs_password: boolean; needs_key: boolean; settled: boolean; recovery_key: 'none' | 'ready' | 'stored' | 'lost';
}
export interface Check { id: string; level: 'ok' | 'warning' | 'blocking'; result: Problem; fix: string | null }
export interface Volume { path: string; fs: string; kind: 'ssd' | 'hdd' | 'removable' | 'network' | 'memory' | 'unknown'; model: string | null; total: number; free: number; system: boolean }
export interface Report { path: string; exists: boolean; ours: boolean; found: { first: string | null; last: string | null; backups: number } | null; owner: string | null; volume: Volume | null; writable: boolean; problems: Problem[]; warnings: Problem[] }
export interface Listing { path: string; directories: { name: string; path: string; system: boolean }[] }
/** Answer of `cctv-server inspect`. */
export interface Contents {
  recordings: { count: number; bytes: number }; backups: { name: string; at: string; bytes: number; ok: boolean }[];
  database: { schema: number; newer: boolean; encrypted: boolean; recovery_key_ok: boolean | null; administrators: string[]; people: number; passages: number } | null;
}
export interface Inspection { progress: Progress; last: string | null; current: boolean; found: Contents | null; key_ok: boolean }
export type Use = 'data' | 'database';

/** 401 here means the installation token, not the console's sign-in. */
export const call = <R = void>(method: string, path: string, body?: unknown, signal?: AbortSignal) => api<R>(method, `install${path && `/${path}`}`, { body, signal, keepSession: true });

const SIZES = ['free', 'needed', 'total'];
const known = (key: string): key is keyof typeof ko => key in ko;
/** Words a code of the installer; others come from cctv-server and are the console's. */
export function problemText(t: T, p: Problem): string {
  const key = `p_${p.code}`, values: Record<string, string | number> = { message: p.message };
  for (const [k, v] of Object.entries(p.params ?? {})) values[k] = SIZES.includes(k) ? fBytes(Number(v)) : v;
  if (!known(key) || [...ko[key].matchAll(/\{(\w+)/g)].some((m) => values[m[1]!] === undefined)) return reasonText(p);
  return (t as unknown as (k: string, v: object) => string)(key, values);
}
export const toProblem = (e: unknown): Problem => e instanceof ApiError ? { code: e.code.startsWith('http_') ? 'no_answer' : e.code, message: e.message, params: { ...e.params } } : { code: '', message: String(e) };

/** GET, repeated when `key` changes. The last answer stays until the next one is there. */
export function useGet<R>(path: string | null, key: unknown = 0) {
  const [s, set] = useState<{ of: string; data?: R; error?: Problem }>({ of: '' });
  const of = path === null ? '' : `${path} ${String(key)}`;
  useEffect(() => {
    if (path === null) return;
    const abort = new AbortController();
    call<R>('GET', path, undefined, abort.signal).then((data) => set({ of, data }), (e: unknown) => { if (!isAbort(e)) set({ of, error: toProblem(e) }); });
    return () => abort.abort();
  }, [path, of]);
  return { data: s.data, error: s.error, loading: of !== '' && s.of !== of };
}

/** Whether an old administrator is taken over, not a new one created. */
export const adopts = (c: Choices) => c.existing && c.source !== null && c.source !== 'footage';

export const STEPS = ['landing', 'license', 'data', 'database', 'admin', 'done'] as const;
export type Step = (typeof STEPS)[number];
export interface Context { state: State; setState: (s: State) => void; go: (s: Step) => void; signOut: () => void }
export const Wizard = createContext<Context | null>(null);
export function useWizard() { const c = useContext(Wizard); if (!c) throw new Error('outside the wizard'); return c; }

/** The furthest step that the choices so far allow. */
export function furthest(s: State): Step {
  if (s.progress.state === 'running' || s.progress.state === 'done') return 'done';
  const c = s.choices;
  return !c.licensed ? 'license' : !c.data_dir ? 'data' : !c.database_dir || (c.existing && !c.source) ? 'database' : s.progress.state === 'failed' ? 'done' : 'admin';
}

'use client';
import { api } from './api';
import { Store } from './store';
import type { Settings, SettingsDoc } from './types';

export const settingsStore = new Store<SettingsDoc | null>(null);
/** Unsaved changes on the settings screen; leaving then asks first. */
export const unsaved = new Store(false);
export const wantedPage = new Store<string | null>(null);

export async function loadSettings() { const d = await api<SettingsDoc>('GET', 'settings'); settingsStore.set(d); return d; }

type Tree = Record<string, Record<string, unknown>>;
export const GROUPS = ['camera', 'storage', 'video', 'recording', 'motion', 'vision', 'timestamping'] as const;
/** Paths such as `camera.fps` whose values differ. */
export function changedPaths(a: Settings, b: Settings): string[] {
  const [x, y] = [a, b] as unknown as [Tree, Tree];
  return GROUPS.flatMap((g) => [...new Set([...Object.keys(x[g] ?? {}), ...Object.keys(y[g] ?? {})])].filter((k) => stable(x[g]?.[k]) !== stable(y[g]?.[k])).map((k) => `${g}.${k}`));
}
const stable = (v: unknown) => JSON.stringify(v && typeof v === 'object' ? Object.entries(v).sort() : v);
export function withPath(s: Settings, path: string, value: unknown): Settings {
  const [g, k] = path.split('.') as [string, string];
  return { ...s, [g]: { ...(s as unknown as Tree)[g], [k]: value } } as Settings;
}
export const atPath = (s: Settings, path: string) => { const [g, k] = path.split('.') as [string, string]; return (s as unknown as Tree)[g]?.[k]; };
/** Someone else's newer settings with this screen's edits on top. */
export const rebase = (mine: Settings, base: Settings, theirs: Settings) => changedPaths(base, mine).reduce((s, p) => withPath(s, p, atPath(mine, p)), theirs);

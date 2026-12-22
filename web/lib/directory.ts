'use client';
import { api } from './api';
import { Store, useStore } from './store';
import type { LabelCount, Person } from './types';

/** People and labels are needed on every screen, so they are loaded once and refreshed after changes. */
interface Directory { people: Person[]; byId: Map<number, Person>; labels: LabelCount[]; loaded: boolean }
export const directory = new Store<Directory>({ people: [], byId: new Map(), labels: [], loaded: false });

let running: Promise<void> | null = null, again = false, last = 0;
export function refreshDirectory(): Promise<void> {
  if (running) { again = true; return running; }
  last = Date.now();
  running = Promise.all([api<Person[]>('GET', 'people'), api<LabelCount[]>('GET', 'labels')])
    .then(([people, labels]) => directory.set({ people, labels, byId: new Map(people.map((p) => [p.id, p])), loaded: true }))
    .finally(() => { running = null; if (again) { again = false; void refreshDirectory().catch(() => {}); } });
  return running;
}
/** For ids seen in events that the directory does not know yet. */
export function refreshSoon() { if (Date.now() - last > 3000) void refreshDirectory().catch(() => {}); }
export const useDirectory = () => useStore(directory);

/** Bumped when passages or people change, so open lists reload. */
export const changes = new Store(0);
export async function changed() { changes.update((n) => n + 1); await refreshDirectory().catch(() => {}); }

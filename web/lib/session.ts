'use client';
import { useMemo } from 'react';
import { api } from './api';
import { setZone, syncClock } from './time';
import { Store, useStore } from './store';
import type { Session } from './types';

export interface SessionState {
  phase: 'loading' | 'unreachable' | 'setup' | 'signed-out' | 'ready';
  session: Session | null;
  /** Who the data on screen belongs to; stays while signed out so the page can resume. */
  owner: string | null;
  /** Rises at each sign-in, so queries that failed with 401 run again. */
  epoch: number;
}
export const sessionStore = new Store<SessionState>({ phase: 'loading', session: null, owner: null, epoch: 0 });

let checking: Promise<void> | null = null;
export function checkSession() {
  return (checking ??= load().finally(() => { checking = null; }));
}
async function load() {
  let s: Session;
  try {
    const res = await fetch('/api/session', { credentials: 'same-origin', cache: 'no-store' });
    if (!res.ok) throw new Error();
    syncClock(res.headers.get('date'));
    s = (await res.json()) as Session;
  } catch {
    if (sessionStore.get().phase !== 'ready' && (await installing())) { location.replace('/install'); return; }
    // Once signed in, a lost connection is shown by the link indicator instead.
    sessionStore.update((x) => (x.phase === 'loading' ? { ...x, phase: 'unreachable' } : x));
    return;
  }
  setZone(s.timezone);
  sessionStore.update((x) => {
    const phase = s.setup_required ? 'setup' : s.authenticated ? 'ready' : 'signed-out';
    if (phase === 'ready' && x.phase === 'ready' && x.owner === s.username) {
      return s.timezone === x.session?.timezone && s.camera_name === x.session.camera_name ? x : { ...x, session: s };
    }
    return { phase, session: s, owner: phase === 'ready' ? s.username : x.owner, epoch: phase === 'ready' ? x.epoch + 1 : x.epoch };
  });
}
/** Whether this system is still waiting for the installation wizard. */
async function installing() {
  try {
    const r = await fetch('/api/install/status', { cache: 'no-store' });
    return r.ok && ((await r.json()) as { pending?: boolean }).pending === true;
  } catch { return false; }
}
export const sessionLost = () => sessionStore.update((x) => (x.phase === 'ready' ? { ...x, phase: 'signed-out' } : x));
export async function signOut() {
  await api('DELETE', 'session');
  sessionStore.update((x) => ({ ...x, phase: 'signed-out', owner: null }));
}
export function useSession() {
  const s = useStore(sessionStore);
  return useMemo(() => ({ ...s, ready: s.phase === 'ready' }), [s]);
}

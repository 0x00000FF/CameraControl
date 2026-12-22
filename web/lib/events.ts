'use client';
import { useEffect, useRef } from 'react';
import { checkSession } from './session';
import { Store } from './store';
import type { LiveEvent, Status } from './types';
import { api } from './api';

export type Link = { up: boolean; retryAt: number | null };
export const statusStore = new Store<Status | null>(null);
export const linkStore = new Store<Link>({ up: false, retryAt: null });

type Handler = (e: LiveEvent) => void;
const handlers = new Set<Handler>();
export const onEvent = (h: Handler) => { handlers.add(h); return () => { handlers.delete(h); }; };

export function wsUrl(path: string) { return `${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/api/${path}`; }

/** Opens `/api/events` and keeps it open; returns the closer. */
export function connectEvents() {
  let ws: WebSocket | null = null, timer = 0, silence = 0, tries = 0, stopped = false;
  const alive = () => { clearTimeout(silence); silence = window.setTimeout(() => ws?.close(), 8000); };
  const open = () => {
    ws = new WebSocket(wsUrl('events'));
    alive();
    ws.onmessage = (m) => {
      alive();
      tries = 0;
      if (!linkStore.get().up) linkStore.set({ up: true, retryAt: null });
      let e: LiveEvent;
      try { e = JSON.parse(m.data as string) as LiveEvent; } catch { return; }
      if (e.type === 'status') statusStore.set(e);
      handlers.forEach((h) => h(e));
    };
    ws.onclose = () => {
      clearTimeout(silence);
      if (stopped) return;
      const wait = Math.min(10_000, 500 * 2 ** tries++);
      linkStore.set({ up: false, retryAt: Date.now() + wait });
      void checkSession(); // a refused handshake does not say why
      timer = window.setTimeout(open, wait);
    };
  };
  open();
  api<Status>('GET', 'status').then((s) => { if (!statusStore.get()) statusStore.set(s); }, () => {});
  return () => { stopped = true; clearTimeout(timer); clearTimeout(silence); ws?.close(); linkStore.set({ up: false, retryAt: null }); };
}

export function useEvent<T extends LiveEvent['type']>(type: T, handler: (e: Extract<LiveEvent, { type: T }>) => void) {
  const ref = useRef(handler);
  useEffect(() => { ref.current = handler; });
  useEffect(() => onEvent((e) => { if (e.type === type) ref.current(e as Extract<LiveEvent, { type: T }>); }), [type]);
}

'use client';
import { useCallback, useEffect, useRef, useState } from 'react';
import { api, errorText, isAbort, type Query } from './api';
import { useT } from './i18n';
import type { Page } from './types';
import { useSession } from './session';

/** GET with the last result kept on screen while the next loads. `path` null means not yet; a new `version` reloads. */
export function useQuery<T>(path: string | null, query?: Query, version = 0) {
  const { ready, epoch } = useSession();
  const [state, setState] = useState<{ key: string; data?: T; error?: unknown }>({ key: '' });
  const [tick, setTick] = useState(0);
  const q = JSON.stringify(query ?? {});
  const key = path === null ? '' : `${path} ${q}`;
  useEffect(() => {
    if (!key || !ready || path === null) return;
    const abort = new AbortController();
    api<T>('GET', path, { query: JSON.parse(q) as Query, signal: abort.signal }).then(
      (data) => { if (!abort.signal.aborted) setState({ key, data }); },
      (e: unknown) => { if (!isAbort(e) && !abort.signal.aborted) setState((s) => ({ key, data: s.key === key ? s.data : undefined, error: e })); },
    );
    return () => abort.abort();
  }, [key, path, q, ready, epoch, tick, version]);
  const reload = useCallback(() => setTick((n) => n + 1), []);
  const setData = useCallback((f: (d: T) => T) => setState((s) => (s.data === undefined ? s : { ...s, data: f(s.data) })), []);
  useT(); // the error is worded in the language in use
  return { data: state.data, error: state.error === undefined ? undefined : errorText(state.error), loading: !!key && ready && state.key !== key, reload, setData };
}

/** Cursor-paged list. `more` is safe to call on every scroll event. */
export function usePaged<T extends { id: number }>(path: string | null, query: Query, limit = 100) {
  const { ready, epoch } = useSession();
  const q = JSON.stringify(query);
  const [tick, setTick] = useState(0);
  const key = path === null ? '' : `${path} ${q} ${tick}`;
  const [state, setState] = useState<{ key: string; items: T[]; next: string | null; error?: unknown }>({ key: '', items: [], next: null });
  const busy = useRef<AbortController | null>(null);

  const load = useCallback((cursor: string | null) => {
    if (!path) return;
    busy.current?.abort();
    const abort = (busy.current = new AbortController());
    api<Page<T>>('GET', path, { query: { ...(JSON.parse(q) as Query), limit, cursor }, signal: abort.signal }).then(
      (p) => setState((s) => {
        if (!cursor) return { key, items: p.items, next: p.next_cursor };
        const have = new Set(s.items.map((x) => x.id));
        return { key, items: [...s.items, ...p.items.filter((x) => !have.has(x.id))], next: p.next_cursor };
      }),
      (e: unknown) => { if (!isAbort(e)) setState((s) => ({ ...s, key, items: s.key === key || cursor ? s.items : [], error: e })); },
    ).finally(() => { if (busy.current === abort) busy.current = null; });
  }, [path, q, limit, key]);

  useEffect(() => {
    if (!ready || !path) return;
    load(null);
    return () => { busy.current?.abort(); busy.current = null; };
  }, [ready, epoch, path, load]);

  const { next, error } = state;
  const more = useCallback(() => { if (next && !busy.current && !error) load(next); }, [next, error, load]);
  useT();
  return {
    items: state.items,
    hasMore: next !== null,
    error: error === undefined ? undefined : errorText(error),
    loading: !!key && ready && state.key !== key,
    more,
    reload: useCallback(() => setTick((n) => n + 1), []),
    setItems: useCallback((f: (x: T[]) => T[]) => setState((s) => ({ ...s, items: f(s.items) })), []),
  };
}

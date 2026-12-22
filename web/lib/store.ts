import { useSyncExternalStore } from 'react';

/** A value outside React; components re-render only when it changes. */
export class Store<T> {
  private listeners = new Set<() => void>();
  constructor(private value: T) {}
  get = () => this.value;
  set = (v: T) => { if (!Object.is(v, this.value)) { this.value = v; this.listeners.forEach((f) => f()); } };
  update = (f: (v: T) => T) => this.set(f(this.value));
  subscribe = (f: () => void) => { this.listeners.add(f); return () => { this.listeners.delete(f); }; };
}
export function useStore<T>(s: Store<T>): T { return useSyncExternalStore(s.subscribe, s.get, s.get); }
/** `pick` must return a primitive or a stable reference. */
export function useStoreValue<T, R>(s: Store<T>, pick: (v: T) => R): R {
  const get = () => pick(s.get());
  return useSyncExternalStore(s.subscribe, get, get);
}

'use client';
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from 'react';
import { cx } from './controls';

interface Props<T> {
  label: string;
  items: readonly T[];
  rowHeight: number;
  rowId: (item: T) => string | number;
  /** Cells of a row, each with role="gridcell". */
  row: (item: T) => ReactNode;
  head?: ReactNode;
  selected: string | number | null;
  onSelect: (item: T) => void;
  onOpen?: (item: T) => void;
  onEnd?: () => void;
  more?: boolean;
  empty: ReactNode;
  className?: string;
  /** Scrolls this row into view whenever it changes. */
  reveal?: string | number | null;
  onKey?: (e: KeyboardEvent, item: T | undefined) => void;
}

/** Fixed-height grid that renders only visible rows; up/down moves the selection. */
export function VirtualGrid<T>({ label, items, rowHeight: rh, rowId, row, head, selected, onSelect, onOpen, onEnd, more, empty, className, reveal, onKey }: Props<T>) {
  const ref = useRef<HTMLDivElement>(null);
  const [win, setWin] = useState({ top: 0, height: 800 });
  const headH = head ? 24 : 0;
  useLayoutEffect(() => {
    const el = ref.current!;
    const measure = () => setWin((w) => (w.height === el.clientHeight ? w : { top: el.scrollTop, height: el.clientHeight }));
    const o = new ResizeObserver(measure);
    o.observe(el);
    measure();
    return () => o.disconnect();
  }, []);
  const first = Math.max(0, Math.floor(win.top / rh) - 6), last = Math.min(items.length, Math.ceil((win.top + win.height) / rh) + 6);
  useEffect(() => { if (more && last >= items.length - 10) onEnd?.(); }, [more, last, items.length, onEnd]);

  const index = selected === null ? -1 : items.findIndex((x) => rowId(x) === selected);
  const show = useCallback((i: number) => {
    const el = ref.current;
    if (!el || i < 0) return;
    const top = i * rh, room = el.clientHeight - headH;
    if (top < el.scrollTop) el.scrollTop = top;
    else if (top + rh > el.scrollTop + room) el.scrollTop = top + rh - room;
  }, [rh, headH]);
  const revealed = useRef<string | number | null>(null);
  useEffect(() => {
    if (reveal === undefined || reveal === null || reveal === revealed.current) return;
    const i = items.findIndex((x) => rowId(x) === reveal);
    if (i >= 0) { revealed.current = reveal; show(i); }
  }, [reveal, items, rowId, show]);

  const key = (e: KeyboardEvent) => {
    if (e.target !== e.currentTarget) return;
    const step = Math.max(1, Math.floor(win.height / rh) - 1);
    const to = { ArrowDown: index + 1, ArrowUp: index < 0 ? 0 : index - 1, PageDown: index + step, PageUp: index - step, Home: 0, End: items.length - 1 }[e.key];
    if (to === undefined) {
      if (e.key === 'Enter' && index >= 0) { e.preventDefault(); onOpen?.(items[index]!); }
      return onKey?.(e, items[index]);
    }
    e.preventDefault();
    e.stopPropagation();
    const i = Math.min(items.length - 1, Math.max(0, to)), item = items[i];
    if (!item) return;
    onSelect(item);
    show(i);
  };
  return (
    <div ref={ref} role="grid" aria-label={label} aria-rowcount={more ? -1 : items.length} tabIndex={0} className={cx('grid', className)} onKeyDown={key}
      aria-activedescendant={index >= first && index < last ? `${label}-${rowId(items[index]!)}` : undefined}
      onScroll={(e) => setWin({ top: e.currentTarget.scrollTop, height: e.currentTarget.clientHeight })}>
      {head && <div role="row" className="row head">{head}</div>}
      {!items.length ? <div className="empty" role="row"><span role="gridcell">{empty}</span></div> : (
        <svg className="spacer" width="1" height={items.length * rh} aria-hidden="true" />
      )}
      <div className="rows" role="rowgroup" ref={(el) => { if (el) el.style.transform = `translateY(${first * rh}px)`; }}>
        {items.slice(first, last).map((x, i) => {
          const id = rowId(x);
          return <div key={id} id={`${label}-${id}`} role="row" aria-rowindex={first + i + 1} aria-selected={id === selected} className="row" onClick={() => onSelect(x)} onDoubleClick={() => onOpen?.(x)}>{row(x)}</div>;
        })}
      </div>
    </div>
  );
}

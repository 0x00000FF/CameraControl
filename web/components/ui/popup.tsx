'use client';
import { useEffect, useLayoutEffect, useRef, type ReactNode, type RefObject } from 'react';
import { cx } from './controls';

/** A panel in the browser's top layer beside its anchor: never clipped, and works inside modals. */
export function Popup({ anchor, onClose, children, className, wide }: { anchor: RefObject<HTMLElement | null>; onClose: () => void; children: ReactNode; className?: string; wide?: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  const close = useRef(onClose);
  useEffect(() => { close.current = onClose; });
  useLayoutEffect(() => {
    const el = ref.current!, a = anchor.current;
    if (!a) return;
    el.showPopover();
    const place = () => {
      const r = a.getBoundingClientRect(), below = innerHeight - r.bottom - 6, above = r.top - 6;
      if (!wide) el.style.minWidth = `${r.width}px`;
      const up = below < Math.min(el.scrollHeight, 260) && above > below;
      el.style.maxHeight = `${Math.max(120, Math.min(420, up ? above : below))}px`;
      el.style.left = `${Math.max(4, Math.min(r.left, innerWidth - el.offsetWidth - 4))}px`;
      el.style.top = up ? `${r.top - el.offsetHeight - 2}px` : `${r.bottom + 2}px`;
    };
    place();
    const outside = (e: PointerEvent) => { const t = e.target as Node; if (!el.contains(t) && !a.contains(t)) close.current(); };
    const size = new ResizeObserver(place);
    size.observe(el);
    document.addEventListener('pointerdown', outside, true);
    addEventListener('resize', place);
    addEventListener('scroll', place, true);
    return () => {
      size.disconnect();
      document.removeEventListener('pointerdown', outside, true);
      removeEventListener('resize', place);
      removeEventListener('scroll', place, true);
      if (el.contains(document.activeElement)) a.focus();
      if (el.matches(':popover-open')) el.hidePopover();
    };
  }, [anchor, wide]);
  return (
    <div ref={ref} popover="manual" className={cx('popup', className)}
      onKeyDown={(e) => { if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); onClose(); } else if (e.key !== 'Tab') e.stopPropagation(); }}>
      {children}
    </div>
  );
}

'use client';
import type { ReactNode } from 'react';
import { problemText, useT, type Problem } from '@/lib/install/wizard';
import { Button } from '../ui/controls';
import { toast } from '../ui/toast';

/** A command or value to take elsewhere. */
export function Copyable({ text, wrap }: { text: string; wrap?: boolean }) {
  const t = useT();
  const copy = async () => {
    // The clipboard API is missing on plain HTTP under another name than localhost.
    try { await navigator.clipboard.writeText(text); toast(t('copied')); } catch { getSelection()?.selectAllChildren(document.getElementById(id)!); }
  };
  const id = `copy-${text.length}-${text.slice(0, 12).replace(/\W/g, '')}`;
  return <span className="copyable"><code id={id} className={wrap ? 'wrap' : 'cut'} title={wrap ? undefined : text}>{text}</code><Button kind="ghost" icon="copy" aria-label={t('copy')} onClick={() => void copy()} /></span>;
}

export function Notice({ problem, warning, children }: { problem: Problem; warning?: boolean; children?: ReactNode }) {
  const t = useT();
  return <div role={warning ? undefined : 'alert'} className={`notice${warning ? ' warning' : ''}`}>{problemText(t, problem)}{children}</div>;
}

export function Pane({ title, extra, children, className }: { title: ReactNode; extra?: ReactNode; children: ReactNode; className?: string }) {
  return <section className={`ipane ${className ?? ''}`}><header><h2>{title}</h2><span className="grow" />{extra}</header><div className="ibody">{children}</div></section>;
}

export function Row({ name, children }: { name: ReactNode; children: ReactNode }) {
  return <div className="irow"><dt>{name}</dt><dd>{children}</dd></div>;
}

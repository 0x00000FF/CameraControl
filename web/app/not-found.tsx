'use client';
import { useT } from '@/lib/i18n';
import Link from 'next/link';
export default function NotFound() { const tx = useT(); return <div className="empty">{tx('no_page')} <Link href="/">{tx('go_live')}</Link></div>; }

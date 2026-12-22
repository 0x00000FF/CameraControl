import type { Metadata, Viewport } from 'next';
import { connection } from 'next/server';
import type { ReactNode } from 'react';
import '@fontsource/ibm-plex-mono/latin-400.css';
import '@fontsource/ibm-plex-mono/latin-600.css';
import 'pretendard/dist/web/variable/pretendardvariable-dynamic-subset.css';
import './globals.css';
import './screens.css';
import { Shell } from '@/components/shell';

export const metadata: Metadata = { title: 'CCTV 관제', robots: { index: false, follow: false } };
export const viewport: Viewport = { width: 'device-width', initialScale: 1, themeColor: '#0b0c0d', colorScheme: 'dark' };

export default async function Layout({ children }: { children: ReactNode }) {
  await connection(); // rendered per request: each response carries its own CSP nonce
  return <html lang="ko"><body><Shell>{children}</Shell></body></html>;
}

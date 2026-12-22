import type { Metadata, Viewport } from 'next';
import { cookies, headers } from 'next/headers';
import type { ReactNode } from 'react';
import '@fontsource-variable/noto-sans-kr/wght.css';
import '@fontsource-variable/noto-sans-jp/wght.css';
import './globals.css';
import './screens.css';
import { Shell } from '@/components/shell';
import { I18nProvider } from '@/lib/i18n';
import { LOCALE_COOKIE, pickLocale } from '@/lib/locale';

export const metadata: Metadata = { robots: { index: false, follow: false } };
export const viewport: Viewport = { width: 'device-width', initialScale: 1, themeColor: '#0b0c0d', colorScheme: 'dark' };

// Reading cookies and headers also renders per request: each response carries its own CSP nonce.
export default async function Layout({ children }: { children: ReactNode }) {
  const locale = pickLocale((await cookies()).get(LOCALE_COOKIE)?.value, (await headers()).get('accept-language'));
  return <html lang={locale}><body><I18nProvider initial={locale}><Shell>{children}</Shell></I18nProvider></body></html>;
}

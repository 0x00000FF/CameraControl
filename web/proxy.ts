import { NextResponse, type NextRequest } from 'next/server';

const dev = process.env.NODE_ENV === 'development';

/** Strict CSP with a nonce per request; Next puts the nonce on its own scripts. */
export function proxy(request: NextRequest) {
  const nonce = btoa(crypto.randomUUID());
  const csp = [
    "default-src 'none'",
    `script-src 'self' 'nonce-${nonce}' 'strict-dynamic'${dev ? " 'unsafe-eval'" : ''}`,
    `style-src 'self' ${dev ? "'unsafe-inline'" : `'nonce-${nonce}'`}`,
    "font-src 'self'",
    "img-src 'self' blob:",
    "media-src 'self' blob:",
    // 'self' does not cover ws: in older Safari.
    `connect-src 'self' ws://${request.headers.get('host')} wss://${request.headers.get('host')}`,
    "manifest-src 'self'",
    "base-uri 'none'",
    "form-action 'none'",
    "frame-ancestors 'none'",
  ].join('; ');
  const headers = new Headers(request.headers);
  headers.set('x-nonce', nonce);
  headers.set('content-security-policy', csp);
  const response = NextResponse.next({ request: { headers } });
  const set = (k: string, v: string) => response.headers.set(k, v);
  set('content-security-policy', csp);
  set('x-content-type-options', 'nosniff');
  set('x-frame-options', 'DENY');
  set('referrer-policy', 'same-origin');
  set('cross-origin-opener-policy', 'same-origin');
  set('cross-origin-resource-policy', 'same-origin');
  set('permissions-policy', 'camera=(), microphone=(), geolocation=(), payment=(), usb=(), fullscreen=(self), publickey-credentials-get=(self), publickey-credentials-create=(self)');
  set('cache-control', 'no-store');
  return response;
}

export const config = { matcher: ['/((?!api/|_next/static/|licenses/|icon.svg).*)'] };

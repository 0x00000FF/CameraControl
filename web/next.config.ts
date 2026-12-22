import path from 'node:path';
import type { NextConfig } from 'next';
import { PHASE_DEVELOPMENT_SERVER } from 'next/constants';

export default function config(phase: string): NextConfig {
  return {
    agentRules: false, // no AGENTS.md written into the tree by `next dev`
    output: 'standalone',
    outputFileTracingRoot: path.resolve(import.meta.dirname),
    turbopack: { root: path.resolve(import.meta.dirname) },
    reactStrictMode: true,
    poweredByHeader: false,
    devIndicators: false,
    images: { unoptimized: true },
    // In production HAProxy sends /api to the Rust server; `next dev` has nothing in front of it.
    ...(phase === PHASE_DEVELOPMENT_SERVER && {
      rewrites: async () => [{ source: '/api/:path*', destination: `${process.env.CCTV_API_URL ?? 'http://127.0.0.1:8080'}/api/:path*` }],
    }),
  };
}

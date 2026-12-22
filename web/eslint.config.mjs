import next from 'eslint-config-next/core-web-vitals';
import ts from 'eslint-config-next/typescript';

const config = [
  { ignores: ['.next/**', 'out/**', 'next-env.d.ts'] },
  ...next,
  ...ts,
  // Images come from the authenticated API of a static export; next/image has nothing to optimise.
  { rules: { '@next/next/no-img-element': 'off' } },
];

export default config;

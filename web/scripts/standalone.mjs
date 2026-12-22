// `output: 'standalone'` leaves out static files; put them where server.js looks for them.
import { cp } from 'node:fs/promises';
import path from 'node:path';

const web = path.resolve(import.meta.dirname, '..'), out = path.join(web, '.next/standalone');
await cp(path.join(web, '.next/static'), path.join(out, '.next/static'), { recursive: true });
await cp(path.join(web, 'public'), path.join(out, 'public'), { recursive: true });

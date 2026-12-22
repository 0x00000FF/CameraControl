// Every catalogue directory has the same keys and placeholders in all three languages, and no Korean is written in the code itself.
import { existsSync, globSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import ts from 'typescript';

const root = resolve(import.meta.dirname, '..'), problems = [];
const load = async (path, l) => (await import(`data:text/javascript,${encodeURIComponent(ts.transpileModule(readFileSync(path, 'utf8'), { compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ESNext } }).outputText)}`))[l];
const names = (s) => [...new Set([...s.matchAll(/\{(\w+)(?:\|[^}]*)?\}/g)].map((m) => m[1]))].sort().join();
const catalogues = globSync('{messages,lib,components,app}/**/ko.ts', { cwd: root });
const used = globSync('{app,components,lib}/**/*.{ts,tsx}', { cwd: root }).map((f) => ({ f, text: readFileSync(resolve(root, f), 'utf8') }));
for (const file of catalogues) {
  const dir = dirname(file);
  const [ko, en, ja] = await Promise.all(['ko', 'en', 'ja'].map(async (l) => load(resolve(root, dir, `${l}.ts`), l)));
  for (const [l, m] of Object.entries({ en, ja })) {
    for (const k of new Set([...Object.keys(ko), ...Object.keys(m)])) {
      if (!(k in ko) || !(k in m)) problems.push(`${dir}: "${k}" is missing in ${k in ko ? l : 'ko'}`);
      else if (!m[k].trim()) problems.push(`${dir}: "${k}" is empty in ${l}`);
      else if (names(ko[k]) !== names(m[k])) problems.push(`${dir}: "${k}" has {${names(m[k])}} in ${l} but {${names(ko[k])}} in ko`);
      else if (l === 'ja' ? /[\u3131-\u318e\uac00-\ud7a3]/.test(m[k]) : /[\u3040-\u30ff\u3131-\u318e\uac00-\ud7a3]/.test(m[k])) problems.push(`${dir}: "${k}" in ${l} has text in another language`);
    }
  }
  if (dir === 'messages') for (const k of Object.keys(ko)) if (!/^(err|act|color)_/.test(k) && !used.some((u) => u.text.includes(`'${k}'`))) problems.push(`${dir}: "${k}" is not used`);
}
for (const { f, text } of used) {
  if (/\/(ko|en|ja)\.ts$/.test(f)) continue;
  text.split('\n').forEach((line, i) => { if (/[\u3131-\u318e\uac00-\ud7a3\u3040-\u30ff]/.test(line.replaceAll('日本語', ''))) problems.push(`${f}:${i + 1}: text outside the catalogues: ${line.trim().slice(0, 80)}`); });
}
// Codes and audit actions of the server. Its list is not there when only web/ is built.
const list = resolve(root, '../crates/cctv-server/ERRORS.md');
if (existsSync(list)) {
  const ko = await load(resolve(root, 'messages/ko.ts'), 'ko'), known = new Set();
  let action = false;
  for (const line of readFileSync(list, 'utf8').split('\n')) {
    if (line.startsWith('# ')) action = line.includes('Audit');
    const cells = line.split('|').map((c) => c.trim()), code = /^`(\w+)`$/.exec(cells[1] ?? '')?.[1];
    if (!code) continue;
    const key = `${action ? 'act' : 'err'}_${code}`;
    known.add(key);
    if (!(key in ko)) { problems.push(`messages: "${key}" is missing for ${action ? 'the audit action' : 'the code'} "${code}" in ERRORS.md`); continue; }
    if (action) continue;
    // The column before the message.
    const params = [...cells.at(-3).matchAll(/`(\w+)`/g)].map((m) => m[1]);
    for (const n of names(ko[key]).split(',')) if (n && !params.includes(n)) problems.push(`messages: "${key}" uses {${n}}, which the server does not send`);
  }
  if (known.size < 100) problems.push('ERRORS.md has another form than this script expects');
  const own = ['network', 'no_answer', 'http', 'http_413', 'no_recording_at', 'still_saving'].map((c) => `err_${c}`);
  for (const k of Object.keys(ko)) if (/^(err|act)_/.test(k) && !known.has(k) && !own.includes(k)) problems.push(`messages: "${k}" belongs to no code of the server`);
}
if (problems.length) { console.error(problems.join('\n')); process.exit(1); }
console.log(`i18n: ${catalogues.length} catalogue(s) agree`);

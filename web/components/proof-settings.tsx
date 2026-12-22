'use client';
import { reasonText, useT } from '@/lib/i18n';
import { useRef, useState } from 'react';
import { api, Cancelled, toReason } from '@/lib/api';
import { useQuery } from '@/lib/query';
import { fDateTime, ms } from '@/lib/time';
import type { TimestampKind, TimestampService, TimestampTest } from '@/lib/types';
import { Row, useForm } from './screens/settings';
import { Button, Checkbox, Field, RadioGroup, TextArea } from './ui/controls';
import { Modal } from './ui/modal';

const KIND: Record<TimestampKind, string> = { rfc3161: 'RFC 3161', opentimestamps: 'OpenTimestamps' };
type Test = { busy?: boolean; result?: TimestampTest };

export function ProofTab() {
  const tx = useT();
  const { s, set } = useForm(), t = s.timestamping ?? { enabled: false, services: [] };
  const presets = useQuery<TimestampService[]>('settings/timestamp-presets');
  const [edit, setEdit] = useState<TimestampService | null>(null), [tests, setTests] = useState<Record<string, Test>>({});
  const known = new Set(presets.data?.map((p) => p.id)), save = (l: TimestampService[]) => set('timestamping.services', l);
  const own = t.services.filter((x) => !known.has(x.id)), rows = [...(presets.data ?? []).map((p) => t.services.find((x) => x.id === p.id) ?? { ...p, enabled: false }), ...(presets.data ? own : t.services)];
  const tick = (x: TimestampService, enabled: boolean) => save(t.services.some((y) => y.id === x.id) ? t.services.map((y) => (y.id === x.id ? { ...y, enabled } : y)) : [...t.services, { ...x, enabled }]);
  const test = async (x: TimestampService) => {
    const put = (v: Test) => setTests((a) => ({ ...a, [x.id]: v }));
    put({ busy: true });
    try { put({ result: await api<TimestampTest>('POST', 'settings/timestamp-test', { body: x }) }); } catch (e) { put(e instanceof Cancelled ? {} : { result: { ok: false, time: null, latency_ms: 0, error: toReason(e) } }); }
  };
  const active = t.services.filter((x) => x.enabled).length;
  return <>
    <div className="form-col">
      <Row path="timestamping.enabled" label={tx('stamp_switch')} hint={t.enabled && !active ? <span className="warn">{tx('choose_service')}</span> : tx('proof_hint')}><Checkbox checked={t.enabled} onChange={(v) => set('timestamping.enabled', v)}>{tx('enabled')}</Checkbox></Row>
      <p className="notice info">{tx('only_hash')}</p>
      <p className="explain dim">{tx('proof_explain')}</p>
    </div>
    <div className="side-col">
      <h2 className="pane-title">{tx('services')} <span className="num">{active}</span><span className="grow" /><Button kind="ghost" icon="plus" onClick={() => setEdit({ id: '', name: '', kind: 'rfc3161', url: '', enabled: true, ca_pem: null })}>{tx('add_own')}</Button></h2>
      {presets.error && <p className="notice bad">{presets.error}</p>}
      <ul className="services">{rows.map((x) => { const r = tests[x.id]; return <li key={x.id}>
        <Checkbox checked={x.enabled} onChange={(v) => tick(x, v)}><b>{x.name}</b> <span className="dim">{KIND[x.kind]}{x.ca_pem ? tx('own_ca') : ''}</span><br /><span className="num dim">{x.url}</span></Checkbox>
        <span className="grow" />
        {r?.result && <span role="status" className={r.result.ok ? 'registered' : 'bad'}>{r.result.ok ? tx('test_ok', { ms: r.result.latency_ms }) + (r.result.time ? `, ${fDateTime(ms(r.result.time))}` : '') : (reasonText(r.result.error) || tx('failed'))}</span>}
        {!known.has(x.id) && presets.data && <><Button kind="ghost" icon="edit" aria-label={tx('edit_named', { name: x.name })} onClick={() => setEdit(x)} /><Button kind="ghost" icon="trash" aria-label={tx('delete_named', { name: x.name })} onClick={() => save(t.services.filter((y) => y.id !== x.id))} /></>}
        <Button busy={r?.busy} onClick={() => void test(x)}>{tx('test')}</Button>
      </li>; })}</ul>
    </div>
    {edit && <ServiceModal value={edit} onClose={() => setEdit(null)} onSave={(x) => { save(edit.id ? t.services.map((y) => (y.id === x.id ? x : y)) : [...t.services, x]); setEdit(null); }} />}
  </>;
}

/** `crypto.randomUUID` is missing on plain HTTP. */
const newId = () => `own-${[...crypto.getRandomValues(new Uint8Array(8))].map((b) => b.toString(16).padStart(2, '0')).join('')}`;

function ServiceModal({ value, onSave, onClose }: { value: TimestampService; onSave: (x: TimestampService) => void; onClose: () => void }) {
  const tx = useT();
  const [x, setX] = useState(value), [id] = useState(() => value.id || newId()), [test, setTest] = useState<Test>({}), file = useRef<HTMLInputElement>(null);
  const pem = x.ca_pem?.trim() || null, okUrl = /^https?:\/\/[^\s/]+/.test(x.url.trim()), okPem = !pem || /-----BEGIN CERTIFICATE-----[\s\S]+-----END CERTIFICATE-----/.test(pem);
  const done: TimestampService = { ...x, id, name: x.name.trim(), url: x.url.trim(), ca_pem: x.kind === 'rfc3161' ? pem : null };
  const change = (p: Partial<TimestampService>) => { setX({ ...x, ...p }); setTest({}); };
  const run = async () => { setTest({ busy: true }); try { setTest({ result: await api<TimestampTest>('POST', 'settings/timestamp-test', { body: done }) }); } catch (e) { setTest({ result: { ok: false, time: null, latency_ms: 0, error: toReason(e) } }); } };
  return (
    <Modal title={value.id ? tx('edit_service') : tx('add_service')} className="integrity" submit={value.id ? tx('apply') : tx('add')} invalid={!x.name.trim() || !okUrl || !okPem} onClose={onClose} onSubmit={() => onSave(done)} extra={<Button busy={test.busy} disabled={!okUrl || !okPem} onClick={() => void run()}>{tx('test')}</Button>}>
      <RadioGroup<TimestampKind> label={tx('service_kind')} value={x.kind} options={[{ value: 'rfc3161', label: 'RFC 3161 (TSA)' }, { value: 'opentimestamps', label: tx('ots_calendar') }]} onChange={(kind) => change({ kind })} />
      <Field label={tx('name')} autoFocus maxLength={60} value={x.name} onChange={(e) => change({ name: e.target.value })} />
      <Field label={tx('address')} inputMode="url" placeholder="https://" value={x.url} maxLength={500} error={x.url && !okUrl ? tx('url_invalid') : null} onChange={(e) => change({ url: e.target.value })} />
      {x.kind === 'rfc3161' && <><TextArea label={tx('ca_pem')} className="num" rows={4} spellCheck={false} value={x.ca_pem ?? ''} aria-invalid={!okPem} onChange={(e) => change({ ca_pem: e.target.value })} />
        {!okPem && <p className="bad">{tx('pem_invalid')}</p>}
        <div><input ref={file} type="file" hidden accept=".pem,.crt,.cer" onChange={(e) => { void e.target.files?.[0]?.text().then((ca_pem) => change({ ca_pem })); e.target.value = ''; }} /><Button onClick={() => file.current?.click()}>{tx('open_cert')}</Button></div></>}
      {test.result && <p role="status" className={test.result.ok ? 'notice good' : 'notice bad'}>{test.result.ok ? tx('test_ok', { ms: test.result.latency_ms }) : (reasonText(test.result.error) || tx('failed'))}</p>}
    </Modal>
  );
}

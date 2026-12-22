'use client';
import { useRef, useState } from 'react';
import { api, Cancelled, errorText } from '@/lib/api';
import { useQuery } from '@/lib/query';
import { fDateTime, ms } from '@/lib/time';
import type { TimestampKind, TimestampService, TimestampTest } from '@/lib/types';
import { Row, useForm } from './screens/settings';
import { Button, Checkbox, Field, RadioGroup, TextArea } from './ui/controls';
import { Modal } from './ui/modal';

const KIND: Record<TimestampKind, string> = { rfc3161: 'RFC 3161', opentimestamps: 'OpenTimestamps' };
type Test = { busy?: boolean; result?: TimestampTest };

export function ProofTab() {
  const { s, set } = useForm(), t = s.timestamping ?? { enabled: false, services: [] };
  const presets = useQuery<TimestampService[]>('settings/timestamp-presets');
  const [edit, setEdit] = useState<TimestampService | null>(null), [tests, setTests] = useState<Record<string, Test>>({});
  const known = new Set(presets.data?.map((p) => p.id)), save = (l: TimestampService[]) => set('timestamping.services', l);
  const own = t.services.filter((x) => !known.has(x.id)), rows = [...(presets.data ?? []).map((p) => t.services.find((x) => x.id === p.id) ?? { ...p, enabled: false }), ...(presets.data ? own : t.services)];
  const tick = (x: TimestampService, enabled: boolean) => save(t.services.some((y) => y.id === x.id) ? t.services.map((y) => (y.id === x.id ? { ...y, enabled } : y)) : [...t.services, { ...x, enabled }]);
  const test = async (x: TimestampService) => {
    const put = (v: Test) => setTests((a) => ({ ...a, [x.id]: v }));
    put({ busy: true });
    try { put({ result: await api<TimestampTest>('POST', 'settings/timestamp-test', { body: x }) }); } catch (e) { put(e instanceof Cancelled ? {} : { result: { ok: false, time: null, latency_ms: 0, error: errorText(e) } }); }
  };
  const active = t.services.filter((x) => x.enabled).length;
  return <>
    <div className="form-col">
      <Row path="timestamping.enabled" label="외부 시점 증명" hint={t.enabled && !active ? <span className="warn">오른쪽에서 서비스를 하나 이상 고르세요.</span> : '녹화 파일이 그 시각에 이미 있었음을 외부 기관이 증명합니다.'}><Checkbox checked={t.enabled} onChange={(v) => set('timestamping.enabled', v)}>사용</Checkbox></Row>
      <p className="notice info">밖으로 나가는 것은 녹화 파일의 SHA-256 해시뿐입니다. 영상, 사진, 이름은 보내지 않습니다.</p>
      <p className="explain dim">RFC 3161은 기관의 인증서로 바로 확인됩니다. OpenTimestamps는 비트코인 블록에 기록되어 기관이 사라져도 확인할 수 있지만 몇 시간 걸립니다. 둘을 함께 쓰는 것이 좋습니다.</p>
    </div>
    <div className="side-col">
      <h2 className="pane-title">서비스 <span className="num">{active}</span><span className="grow" /><Button kind="ghost" icon="plus" onClick={() => setEdit({ id: '', name: '', kind: 'rfc3161', url: '', enabled: true, ca_pem: null })}>직접 추가</Button></h2>
      {presets.error && <p className="notice bad">{presets.error}</p>}
      <ul className="services">{rows.map((x) => { const r = tests[x.id]; return <li key={x.id}>
        <Checkbox checked={x.enabled} onChange={(v) => tick(x, v)}><b>{x.name}</b> <span className="dim">{KIND[x.kind]}{x.ca_pem ? ', 자체 인증서' : ''}</span><br /><span className="num dim">{x.url}</span></Checkbox>
        <span className="grow" />
        {r?.result && <span role="status" className={r.result.ok ? 'registered' : 'bad'}>{r.result.ok ? <>정상 <span className="num">{r.result.latency_ms} ms{r.result.time && `, ${fDateTime(ms(r.result.time))}`}</span></> : (r.result.error ?? '실패')}</span>}
        {!known.has(x.id) && presets.data && <><Button kind="ghost" icon="edit" aria-label={`${x.name} 수정`} onClick={() => setEdit(x)} /><Button kind="ghost" icon="trash" aria-label={`${x.name} 삭제`} onClick={() => save(t.services.filter((y) => y.id !== x.id))} /></>}
        <Button busy={r?.busy} onClick={() => void test(x)}>시험</Button>
      </li>; })}</ul>
    </div>
    {edit && <ServiceModal value={edit} onClose={() => setEdit(null)} onSave={(x) => { save(edit.id ? t.services.map((y) => (y.id === x.id ? x : y)) : [...t.services, x]); setEdit(null); }} />}
  </>;
}

/** `crypto.randomUUID` is missing on plain HTTP. */
const newId = () => `own-${[...crypto.getRandomValues(new Uint8Array(8))].map((b) => b.toString(16).padStart(2, '0')).join('')}`;

function ServiceModal({ value, onSave, onClose }: { value: TimestampService; onSave: (x: TimestampService) => void; onClose: () => void }) {
  const [x, setX] = useState(value), [id] = useState(() => value.id || newId()), [test, setTest] = useState<Test>({}), file = useRef<HTMLInputElement>(null);
  const pem = x.ca_pem?.trim() || null, okUrl = /^https?:\/\/[^\s/]+/.test(x.url.trim()), okPem = !pem || /-----BEGIN CERTIFICATE-----[\s\S]+-----END CERTIFICATE-----/.test(pem);
  const done: TimestampService = { ...x, id, name: x.name.trim(), url: x.url.trim(), ca_pem: x.kind === 'rfc3161' ? pem : null };
  const change = (p: Partial<TimestampService>) => { setX({ ...x, ...p }); setTest({}); };
  const run = async () => { setTest({ busy: true }); try { setTest({ result: await api<TimestampTest>('POST', 'settings/timestamp-test', { body: done }) }); } catch (e) { setTest({ result: { ok: false, time: null, latency_ms: 0, error: errorText(e) } }); } };
  return (
    <Modal title={value.id ? '증명 서버 수정' : '증명 서버 추가'} className="integrity" submit={value.id ? '적용' : '추가'} invalid={!x.name.trim() || !okUrl || !okPem} onClose={onClose} onSubmit={() => onSave(done)} extra={<Button busy={test.busy} disabled={!okUrl || !okPem} onClick={() => void run()}>시험</Button>}>
      <RadioGroup<TimestampKind> label="방식" value={x.kind} options={[{ value: 'rfc3161', label: 'RFC 3161 (TSA)' }, { value: 'opentimestamps', label: 'OpenTimestamps 캘린더' }]} onChange={(kind) => change({ kind })} />
      <Field label="이름" autoFocus maxLength={60} value={x.name} onChange={(e) => change({ name: e.target.value })} />
      <Field label="주소" inputMode="url" placeholder="https://" value={x.url} maxLength={500} error={x.url && !okUrl ? 'http:// 또는 https://로 시작하는 주소를 넣으세요' : null} onChange={(e) => change({ url: e.target.value })} />
      {x.kind === 'rfc3161' && <><TextArea label="CA 인증서 (PEM, 공인 기관이면 비워 둠)" className="num" rows={4} spellCheck={false} value={x.ca_pem ?? ''} aria-invalid={!okPem} onChange={(e) => change({ ca_pem: e.target.value })} />
        {!okPem && <p className="bad">PEM 인증서가 아닙니다.</p>}
        <div><input ref={file} type="file" hidden accept=".pem,.crt,.cer" onChange={(e) => { void e.target.files?.[0]?.text().then((ca_pem) => change({ ca_pem })); e.target.value = ''; }} /><Button onClick={() => file.current?.click()}>인증서 파일 열기</Button></div></>}
      {test.result && <p role="status" className={test.result.ok ? 'notice good' : 'notice bad'}>{test.result.ok ? <>정상 응답 <span className="num">{test.result.latency_ms} ms</span></> : (test.result.error ?? '실패')}</p>}
    </Modal>
  );
}

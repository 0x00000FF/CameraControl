'use client';
import { useCallback, useEffect, useRef, useState } from 'react';
import { api, ApiError, download } from '@/lib/api';
import { useQuery } from '@/lib/query';
import { fBytes, fDate, fDateTime, fStamp, fTime, ms } from '@/lib/time';
import type { Recording, Stamp, Verdict } from '@/lib/types';
import { windows } from './people-bits';
import { copy } from './security';
import { Button, cx, Field } from './ui/controls';
import { Modal } from './ui/modal';
import { toast, toastError } from './ui/toast';

/** Opens the integrity window of the recording that covers a moment. */
export async function integrityAt(t: string) {
  try {
    windows.set({ kind: 'integrity', id: (await api<{ id: number }>('GET', 'recordings/at', { query: { t } })).id });
  } catch (e) {
    throw e instanceof ApiError && e.status === 404 ? new Error('이 순간의 녹화 파일이 없습니다. 방금 전이라면 아직 저장 중이고, 오래되었다면 지워졌습니다.') : e;
  }
}

function stateOf(s: Stamp): [string, string] {
  if (s.status === 'confirmed') return ['확인됨', 'registered'];
  if (s.status === 'failed') return ['실패', 'bad'];
  return s.status === 'pending' ? ['비트코인 블록 대기', 'warn'] : ['대기', 'dim'];
}
function Stamps({ list, verdict }: { list: Stamp[]; verdict?: Verdict | null }) {
  if (!list.length) return <p className="line dim">외부 시점 증명이 없습니다. 설정의 증명 탭에서 켤 수 있습니다.</p>;
  return <ul className="stamps">{list.map((s) => {
    const [text, tone] = stateOf(s), v = verdict?.timestamps.find((x) => x.service_id === s.service_id);
    return <li key={s.service_id}>
      <span className="grow cut">{s.name}</span><span className={tone}>{text}</span>
      <p>{s.time ? <span className="num">{fDateTime(ms(s.time))}</span> : <span className="dim">{s.error ?? (s.status === 'pending' ? '블록에 들어가기까지 몇 시간 걸립니다' : '곧 요청합니다')}</span>}{s.bitcoin_block !== null && <span className="dim num"> 블록 {s.bitcoin_block.toLocaleString()}</span>}
        {v && <span className={v.valid ? 'registered' : s.status === 'pending' ? 'warn' : 'bad'}> {v.valid ? '검증 통과' : (v.reason ?? '검증 실패')}</span>}</p>
    </li>;
  })}</ul>;
}
function Hash({ value }: { value: string }) {
  return <div className="hash"><code className="num">{value}</code><Button icon="copy" aria-label="SHA-256 복사" onClick={() => void copy(value)} /></div>;
}

export function IntegrityModal({ id, onClose }: { id: number; onClose: () => void }) {
  const q = useQuery<Recording>(`recordings/${id}`), r = q.data, { reload } = q;
  const [verdict, setVerdict] = useState<Verdict | null>(null), [busy, setBusy] = useState<string | null>(null);
  const moving = !!r && (!r.sha256 || r.timestamps.some((s) => s.status === 'queued'));
  useEffect(() => { if (!moving) return; const t = setInterval(reload, 3000); return () => clearInterval(t); }, [moving, reload]);
  const run = (name: string, f: () => Promise<void>) => { setBusy(name); f().catch(toastError).finally(() => setBusy(null)); };
  const lacking = r?.timestamps.some((s) => s.status === 'failed') || (!!r?.sha256 && !r.timestamps.length);
  return (
    <Modal title="녹화 무결성" className="integrity" onClose={onClose} extra={<Button onClick={() => windows.set({ kind: 'verify' })}>다른 파일 검증</Button>}>
      {!r ? <p className="empty">{q.error ?? '불러오는 중'}</p> : <>
        <p className="num">{fDateTime(ms(r.started_at))} ~ {fTime(ms(r.ended_at))} <span className="dim">{fBytes(r.bytes)}</span></p>
        <h3>SHA-256</h3>
        {r.sha256 ? <Hash value={r.sha256} /> : <p className="dim">계산하는 중입니다.</p>}
        {verdict && <p role="status" className={cx('notice', verdict.sha256_ok ? 'good' : 'bad')}>{verdict.sha256_ok ? '저장된 파일이 녹화 직후의 해시와 같습니다. 바뀌지 않았습니다.' : '저장된 파일이 녹화 직후의 해시와 다릅니다. 파일이 바뀌었거나 손상되었습니다.'}</p>}
        <h3>외부 시점 증명</h3>
        <Stamps list={r.timestamps} verdict={verdict} />
        <div className="actions">
          <Button kind="primary" icon="shield" busy={busy === 'verify'} disabled={!r.sha256} onClick={() => run('verify', async () => setVerdict(await api<Verdict>('POST', `recordings/${id}/verify`)))}>지금 검증</Button>
          <Button icon="down" busy={busy === 'zip'} disabled={!r.sha256} onClick={() => run('zip', () => download(`recordings/${id}/proof.zip`, {}, `cctv-proof-${fStamp(ms(r.started_at))}.zip`))}>증명 ZIP</Button>
          <Button icon="reset" busy={busy === 'stamp'} disabled={!lacking} title={lacking ? undefined : '증명이 빠진 곳이 없습니다'} onClick={() => run('stamp', async () => { await api('POST', `recordings/${id}/timestamp`); toast('증명을 다시 요청했습니다'); setVerdict(null); reload(); })}>다시 증명</Button>
        </div>
      </>}
    </Modal>
  );
}

type Result = { sha: string; name: string | null; found: Omit<Recording, 'id'> | null };
export function VerifyModal({ onClose }: { onClose: () => void }) {
  const input = useRef<HTMLInputElement>(null);
  const [state, setState] = useState<{ busy?: string; error?: string; result?: Result }>({}), [over, setOver] = useState(false), [typed, setTyped] = useState('');
  const secure = typeof crypto !== 'undefined' && !!crypto.subtle;
  const look = useCallback(async (sha: string, name: string | null) => {
    setState({ busy: '서버 기록과 비교하는 중' });
    try { setState({ result: { sha, name, found: await api<Recording>('GET', 'verify', { query: { sha256: sha } }) } }); } catch (e) {
      if (e instanceof ApiError && e.status === 404) setState({ result: { sha, name, found: null } }); else setState({ error: (e as Error).message });
    }
  }, []);
  const hash = async (f: File | undefined) => {
    if (!f || !secure) return;
    setState({ busy: `${f.name} 해시 계산 중 (${fBytes(f.size)})` });
    let digest: ArrayBuffer;
    try { digest = await crypto.subtle.digest('SHA-256', await f.arrayBuffer()); } catch { return setState({ error: '파일을 읽지 못했습니다. 너무 크거나 옮겨졌을 수 있습니다.' }); }
    await look([...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, '0')).join(''), f.name);
  };
  const clean = typed.trim().toLowerCase(), r = state.result, x = r?.found, ok = x?.timestamps.filter((s) => s.status === 'confirmed' && s.time) ?? [];
  return (
    <Modal title="파일 검증" className="integrity" onClose={onClose}>
      {secure ? <div className={cx('drop', over && 'over')} onDragOver={(e) => { e.preventDefault(); setOver(true); }} onDragLeave={() => setOver(false)} onDrop={(e) => { e.preventDefault(); setOver(false); void hash([...e.dataTransfer.files][0]); }}>
        <input ref={input} type="file" hidden accept="video/mp4,.mp4" onChange={(e) => { void hash(e.target.files?.[0]); e.target.value = ''; }} />
        <div><Button icon="film" busy={!!state.busy} onClick={() => input.current?.click()}>MP4 선택</Button><p className="dim">내려받은 녹화 파일을 끌어다 놓으세요. 파일은 전송되지 않고 이 브라우저에서 해시만 계산합니다.</p></div>
      </div> : <p className="notice warning">이 접속은 HTTPS가 아니라서 브라우저가 해시 계산을 막습니다. HTTPS 주소로 접속하거나, 컴퓨터에서 <code className="num">sha256sum 파일.mp4</code> 결과를 아래에 붙여넣으세요.</p>}
      <form className="hash-form" onSubmit={(e) => { e.preventDefault(); e.stopPropagation(); if (/^[0-9a-f]{64}$/.test(clean)) void look(clean, null); }}>
        <Field bare label="SHA-256 직접 입력" className="grow" placeholder="또는 SHA-256 붙여넣기 (64자)" value={typed} maxLength={80} error={clean && !/^[0-9a-f]{64}$/.test(clean) ? '16진수 64자여야 합니다' : null} onChange={(e) => setTyped(e.target.value)} /><Button type="submit" disabled={!/^[0-9a-f]{64}$/.test(clean)}>조회</Button>
      </form>
      {state.busy && <p role="status" className="dim">{state.busy}</p>}
      {state.error && <p role="alert" className="notice bad">{state.error}</p>}
      {r && <div role="status" className="result">
        <p className={cx('notice', x ? 'good' : 'bad')}><b>{x ? '이 서버가 녹화한 원본과 같습니다' : '일치하는 녹화가 없습니다'}</b></p>
        {r.name && <p className="cut">{r.name}</p>}<Hash value={r.sha} />
        {x ? <>
          <p><span className="num">{fDateTime(ms(x.started_at))} ~ {fTime(ms(x.ended_at))}</span> 녹화이며, 저장된 뒤 한 비트도 바뀌지 않았습니다.</p>
          <Stamps list={x.timestamps} />
          <p className="dim">{ok.length ? `외부 기관이 ${fDate(Math.min(...ok.map((s) => ms(s.time!))))} ${fTime(Math.min(...ok.map((s) => ms(s.time!))))}에 이미 이 파일이 있었음을 증명합니다. 그 뒤에 만들거나 고친 파일일 수 없습니다.` : '외부 시점 증명은 없습니다. 바뀌지 않았다는 근거는 이 서버의 기록뿐입니다.'} 카메라 앞의 장면이 무엇이었는지는 증명하지 않습니다.</p>
        </> : <p>편집하거나 다시 인코딩했거나, 일부만 받은 파일이거나, 다른 장치의 영상입니다. 메신저로 주고받은 영상도 다시 인코딩되어 달라집니다. 이 결과만으로 조작되었다고 할 수는 없습니다.</p>}
      </div>}
    </Modal>
  );
}

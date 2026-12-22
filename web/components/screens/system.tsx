'use client';
import { useMemo, useState } from 'react';
import { statusStore } from '@/lib/events';
import { usePaged } from '@/lib/query';
import { useSession } from '@/lib/session';
import { useStore } from '@/lib/store';
import { fBytes, fDateTime, fSpan, getZone, ms, now } from '@/lib/time';
import type { AuditItem } from '@/lib/types';
import { PasswordModal } from '../auth';
import { SecurityPanel } from '../security';
import { Button, cx } from '../ui/controls';
import { toast } from '../ui/toast';
import { VirtualGrid } from '../ui/virtual';

const id = (a: AuditItem) => a.id, NONE = {};
export function System() {
  const s = useStore(statusStore), { session } = useSession();
  const audit = usePaged<AuditItem>('audit', NONE, 100);
  const [password, setPassword] = useState(false), [pick, setPick] = useState<number | null>(null);
  const rows = useMemo(() => {
    if (!s) return [];
    const { storage: d } = s, days = d.oldest_at ? (now() - ms(d.oldest_at)) / 86_400_000 : 0, perDay = days > 0.5 ? d.recordings_bytes / days : 0;
    return [
      ['카메라', s.capture.online ? '연결됨' : '신호 없음', !s.capture.online],
      ['영상', `${s.camera.width}×${s.camera.height}, ${s.capture.fps.toFixed(1)}/${s.camera.fps} fps`],
      ['인코더', s.capture.encoder || '-'],
      ['녹화 방식', s.recording.mode === 'motion' ? `동작 감지 (앞 ${s.recording.pre_roll_seconds}초, 뒤 ${s.recording.post_roll_seconds}초)` : '24시간'],
      ['지금', s.capture.recording ? '녹화 중' : '대기'],
      ['프레임', `${s.capture.frames.toLocaleString()} (누락 ${s.capture.dropped.toLocaleString()})`, false],
      ['캡처 재시작', `${s.capture.restarts}회`],
      ['얼굴 인식', !s.vision.enabled ? '꺼짐' : s.vision.ok ? `정상, 프레임당 ${s.vision.avg_ms.toFixed(0)} ms` : '오류', s.vision.enabled && !s.vision.ok],
      ['서버 가동', fSpan(s.uptime_s * 1000)],
      ['시간대', getZone()],
      ['보관 기간', `${d.retention_days}일`],
      ['가장 오래된 녹화', d.oldest_at ? fDateTime(ms(d.oldest_at)) : '없음'],
      ['하루 녹화량', perDay ? `약 ${fBytes(perDay)}` : '-'],
    ] as [string, string, boolean?][];
  }, [s]);
  const d = s?.storage, pct = (n: number) => `${(n / Math.max(1, d?.total_bytes ?? 1)) * 100}%`;
  return (
    <div className="system-screen">
      <section className="pane">
        <h2 className="pane-title">상태</h2>
        <dl className="kv">{rows.map(([k, v, bad]) => <div key={k}><dt>{k}</dt><dd className={cx('num', bad && 'bad')}>{v}</dd></div>)}</dl>
        {d && <><h2 className="pane-title">저장 공간</h2><div className="disk">
          <svg width="100%" height="14" role="img" aria-label={`전체 ${fBytes(d.total_bytes)} 중 녹화 ${fBytes(d.recordings_bytes)}, 여유 ${fBytes(d.free_bytes)}`}><rect className="other" width={pct(d.total_bytes - d.free_bytes)} height="14" /><rect className="ours" width={pct(d.recordings_bytes)} height="14" /></svg>
          <p className="num"><i className="ours" />녹화 {fBytes(d.recordings_bytes)}<i className="other" />그 밖 {fBytes(Math.max(0, d.total_bytes - d.free_bytes - d.recordings_bytes))}<i />여유 {fBytes(d.free_bytes)} / {fBytes(d.total_bytes)}</p>
        </div></>}
      </section>
      <section className="pane">
        <h2 className="pane-title">계정 보안<span className="grow" /><span className="dim">{session?.username}</span></h2>
        <div className="line"><span className="grow">비밀번호</span><Button icon="key" onClick={() => setPassword(true)}>변경</Button></div>
        <SecurityPanel />
      </section>
      <section className="pane audit">
        <h2 className="pane-title">감사 기록<span className="grow" /><Button kind="ghost" icon="reset" onClick={audit.reload}>새로 고침</Button></h2>
        <VirtualGrid label="audit" className="h24 audit-table" rowHeight={24} items={audit.items} rowId={id} selected={pick} onSelect={(a) => setPick(a.id)} more={audit.hasMore} onEnd={audit.more} empty={audit.error ?? (audit.loading ? '불러오는 중' : '기록 없음')}
          head={['시각', '사용자', '동작', '내용', '주소'].map((h) => <span role="columnheader" key={h}>{h}</span>)}
          row={(a) => <><span role="gridcell" className="num">{fDateTime(ms(a.at))}</span><span role="gridcell" className="cut">{a.username ?? '-'}</span><span role="gridcell" className={cx('cut', /fail|denied/.test(a.action) && 'bad')} title={a.action}>{ACTIONS[a.action] ?? a.action}</span><span role="gridcell" className="cut" title={a.detail ?? undefined}>{a.detail}</span><span role="gridcell" className="num dim cut">{a.ip}</span></>} />
      </section>
      {password && <PasswordModal onClose={() => setPassword(false)} onDone={() => { setPassword(false); toast('비밀번호를 바꿨습니다'); }} />}
    </div>
  );
}
/** Names not listed are shown as the server sent them. */
const ACTIONS: Record<string, string> = {
  login: '로그인', logout: '로그아웃', login_failed: '로그인 실패', 'recording.play': '녹화 재생', 'recording.download': '녹화 받기', 'passages.export': '출입 기록 내보내기', 'passage.update': '출입 기록 수정', 'passage.delete': '출입 기록 삭제',
  'person.create': '인물 등록', 'person.register': '미등록 → 등록', 'person.update': '인물 수정', 'person.merge': '인물 합치기', 'person.delete': '인물 삭제', 'password.change': '비밀번호 변경', 'totp.enable': '2단계 인증 켬', 'totp.disable': '2단계 인증 끔', 'passkey.add': '패스키 추가', 'settings.update': '설정 변경',
};

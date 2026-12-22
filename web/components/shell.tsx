'use client';
import Link from 'next/link';
import { usePathname, useRouter } from 'next/navigation';
import { useEffect, useRef, useState, type ReactNode } from 'react';
import { directory, refreshDirectory, refreshSoon } from '@/lib/directory';
import { connectEvents, linkStore, statusStore, useEvent } from '@/lib/events';
import { useQuery } from '@/lib/query';
import { signOut, useSession } from '@/lib/session';
import { loadSettings, settingsStore, unsaved, wantedPage } from '@/lib/settings';
import { useStore, useStoreValue } from '@/lib/store';
import { fBytes, fDate, fSpan, fTime, fWeekday, now } from '@/lib/time';
import { DIRECTION_TEXT, type Motion, type Passage } from '@/lib/types';
import { AuthWindows, PasswordModal } from './auth';
import { openPerson, windows } from './people-bits';
import { IntegrityModal, VerifyModal } from './integrity';
import { PassageDetail } from './passage-detail';
import { FaceSearchModal, LabelsModal, PersonWindow } from './person';
import { cx } from './ui/controls';
import { Menu } from './ui/menu';
import { Modal } from './ui/modal';
import { toast, toastError, Toasts } from './ui/toast';

const TABS = [['/', '라이브'], ['/passages', '출입 기록'], ['/recordings', '녹화'], ['/people', '인물'], ['/system', '시스템'], ['/settings', '설정']] as const;

export function Shell({ children }: { children: ReactNode }) {
  const { ready, owner, phase, session } = useSession();
  const path = usePathname(), router = useRouter();
  const [password, setPassword] = useState(false);
  useEffect(() => {
    if (!ready) return;
    void refreshDirectory().catch(() => {});
    return connectEvents();
  }, [ready]);
  useEffect(() => { if (ready) loadSettings().then((d) => { if (d.missing?.length) router.replace('/settings?setup=1'); }, () => {}); }, [ready, router]);
  useEvent('passage', ({ passage: p }) => { if (p.person && !directory.get().byId.has(p.person.id)) refreshSoon(); });
  return (
    <div className={cx('shell', phase !== 'ready' && 'locked')}>
      <header className="top">
        <RecLamp />
        <b className="cam cut"><CameraName fallback={session?.camera_name ?? 'CCTV'} /></b>
        <nav aria-label="화면">{TABS.map(([href, name]) => <Link key={href} href={href} prefetch={false} aria-current={path === href ? 'page' : undefined} onNavigate={(e) => { if (unsaved.get() && path !== href) { e.preventDefault(); wantedPage.set(href); } }}>{name}</Link>)}</nav>
        <span className="grow" />
        <Today />
        <Clock />
        <Menu label="계정" icon="user" items={[{ label: '비밀번호 변경', icon: 'key', run: () => setPassword(true) }, { label: '계정 보안', icon: 'user', run: () => router.push('/system') }, { label: '로그아웃', icon: 'right', run: () => { signOut().catch(toastError); } }]}><span className="who-name cut">{session?.username ?? ''}</span></Menu>
      </header>
      <Alarms />
      {/* Kept while signed out, so a new sign-in resumes the page; never shown to someone else. A new timezone redraws every time shown. */}
      <main key={`${owner ?? ''} ${session?.timezone ?? ''}`}>{owner !== null && children}</main>
      <StatusStrip />
      <AuthWindows />
      {phase === 'ready' && <Windows />}
      {password && <PasswordModal onClose={() => setPassword(false)} onDone={() => { setPassword(false); toast('비밀번호를 바꿨습니다'); }} />}
      <Toasts />
      <Announcer />
    </div>
  );
}

function Windows() {
  const w = useStore(windows), router = useRouter(), path = usePathname(), close = () => windows.set(null);
  if (w?.kind === 'person') return <PersonWindow id={w.id} onClose={close} />;
  if (w?.kind === 'passage') return <PassageWindow id={w.id} onClose={close} />;
  if (w?.kind === 'integrity') return <IntegrityModal key={w.id} id={w.id} onClose={close} />;
  if (w?.kind === 'verify') return <VerifyModal onClose={close} />;
  if (w?.kind === 'labels') return <LabelsModal onClose={close} />;
  if (w?.kind === 'search') return <FaceSearchModal onClose={close} onPick={(id) => { if (path === '/people') { close(); router.push(`/people?id=${id}`); } else openPerson(id); }} />;
  return null;
}

function PassageWindow({ id, onClose }: { id: number; onClose: () => void }) {
  const q = useQuery<Passage>(`passages/${id}`);
  return <Modal title="출입 기록" className="passage-window" onClose={onClose}>{q.data ? <PassageDetail key={id} passage={q.data} onChange={(p) => q.setData(() => p)} onDelete={onClose} /> : <p className="empty">{q.error ?? '불러오는 중'}</p>}</Modal>;
}

const CameraName = ({ fallback }: { fallback: string }) => useStoreValue(statusStore, (s) => s?.camera.name) ?? fallback;

export function RecLamp() {
  const on = useStoreValue(statusStore, (s) => !!s?.capture.recording && s.capture.online), online = useStoreValue(statusStore, (s) => s?.capture.online), up = useStoreValue(linkStore, (l) => l.up);
  const setup = useStoreValue(settingsStore, (d) => !!d?.missing?.length);
  const text = !up || online === undefined ? '연결 안 됨' : setup ? '설정 전' : !online ? '신호 없음' : on ? 'REC' : '대기';
  return <span className={cx('rec', up && on && 'on', up && online === false && !setup && 'lost')} role="status" aria-label={`녹화 상태: ${text === 'REC' ? '녹화 중' : text}`}><i aria-hidden="true" />{text}</span>;
}

export function Clock() {
  const ref = useRef<HTMLSpanElement>(null), { session } = useSession();
  useEffect(() => {
    let timer = 0;
    const tick = () => { const t = now(); if (ref.current) ref.current.textContent = `${fDate(t)} ${fWeekday(t)} ${fTime(t)}`; timer = window.setTimeout(tick, 1000 - (t % 1000) + 5); };
    if (session) tick();
    return () => clearTimeout(timer);
  }, [session]);
  return <span ref={ref} className="clock num" role="timer" aria-label="서버 시각" title={session?.timezone} />;
}

function Today() {
  const s = useStoreValue(statusStore, (v) => v && [v.today.in, v.today.out, v.today.unknown_direction, v.today.unregistered].join());
  if (!s) return null;
  const [i, o, u, n] = s.split(',');
  return <span className="today" aria-label={`오늘 입장 ${i}, 퇴장 ${o}, 방향 미상 ${u}, 미등록 ${n}`}><span>오늘</span><span>입장 <b className="num">{i}</b></span><span>퇴장 <b className="num">{o}</b></span>{u !== '0' && <span>미상 <b className="num">{u}</b></span>}<span className={n !== '0' ? 'warn' : undefined}>미등록 <b className="num">{n}</b></span></span>;
}

function Alarms() {
  const { ready } = useSession(), link = useStore(linkStore), status = useStore(statusStore), setup = !!useStore(settingsStore)?.missing?.length;
  const [tick, setTick] = useState(0);
  useEffect(() => { if (link.up || !ready) return; const t = setInterval(() => setTick(Date.now()), 500); return () => clearInterval(t); }, [link.up, ready]);
  const list: string[] = [];
  if (ready && !link.up && link.retryAt) { const s = Math.max(0, Math.ceil((link.retryAt - (tick || link.retryAt)) / 1000)); list.push(`서버와 연결이 끊겼습니다. ${s > 0 ? `${s}초 뒤 다시 연결합니다.` : '다시 연결하는 중입니다.'}`); }
  if (link.up && status && !setup) {
    if (!status.capture.online) list.push('카메라 신호가 없습니다. 카메라 연결과 전원을 확인하세요. 녹화가 멈춰 있습니다.');
    if (status.storage.total_bytes && status.storage.free_bytes / status.storage.total_bytes < 0.05) list.push(`디스크 여유 공간이 ${fBytes(status.storage.free_bytes)}뿐입니다. 오래된 녹화부터 일찍 지워집니다.`);
    if (status.vision.enabled && !status.vision.ok) list.push('얼굴 인식이 멈춰 있습니다. 출입이 기록되지 않을 수 있습니다.');
  }
  return <div className="alarms" role="alert">{list.map((a) => <p key={a}>{a}</p>)}</div>;
}

/** Motion level; written straight to the DOM since it changes several times a second. */
export function MotionMeter() {
  const ref = useRef<HTMLSpanElement>(null);
  const show = (m: Motion) => {
    const el = ref.current;
    if (!el) return;
    const n = Math.min(10, Math.round(Math.sqrt(Math.max(0, m.score) / 0.05) * 10));
    el.dataset.active = String(m.active);
    [...el.children].forEach((c, i) => c.classList.toggle('lit', i < n));
    el.setAttribute('aria-label', m.active ? '동작 감지됨' : '동작 없음');
  };
  useEvent('motion', show);
  useEvent('status', (s) => show(s.motion));
  return <span ref={ref} className="meter" role="img" aria-label="동작 없음">{Array.from({ length: 10 }, (_, i) => <i key={i} />)}</span>;
}

function StatusStrip() {
  const s = useStore(statusStore), up = useStoreValue(linkStore, (l) => l.up);
  const used = s ? 1 - s.storage.free_bytes / Math.max(1, s.storage.total_bytes) : 0;
  const cells: [string, ReactNode, boolean?][] = s ? [
    ['영상', <>{s.camera.width}×{s.camera.height} {s.capture.fps.toFixed(1)}/{s.camera.fps} fps</>, s.capture.online && s.capture.fps < s.camera.fps * 0.8],
    ['인코더', s.capture.encoder || '-'],
    ['누락', s.capture.dropped],
    ['재시작', s.capture.restarts],
    ['녹화', s.recording.mode === 'motion' ? '동작 감지' : '24시간'],
    ['인식', !s.vision.enabled ? '꺼짐' : s.vision.ok ? `${s.vision.avg_ms.toFixed(0)} ms` : '오류', s.vision.enabled && !s.vision.ok],
    ['디스크', <>{fBytes(s.storage.free_bytes)} 남음 ({(used * 100).toFixed(0)}% 사용)</>, used > 0.95],
    ['가동', fSpan(s.uptime_s * 1000 - ((s.uptime_s * 1000) % 60_000))],
  ] : [];
  return (
    <footer className="strip">
      <span className={up ? undefined : 'bad'}>{up ? '연결됨' : '연결 안 됨'}</span>
      <span>동작 <MotionMeter /></span>
      {cells.map(([k, v, bad]) => <span key={k} className={bad ? "bad" : undefined}>{k} <b className="num">{v}</b></span>)}
    </footer>
  );
}

/** Speaks new passages to screen readers. */
function Announcer() {
  const ref = useRef<HTMLParagraphElement>(null);
  useEvent('passage', ({ passage: p }) => { if (ref.current) ref.current.textContent = `${p.person?.name ?? '얼굴 없음'} ${DIRECTION_TEXT[p.direction]}`; });
  return <p ref={ref} className="sr" aria-live="polite" />;
}

'use client';
import { nameOf, reasonText, useT } from '@/lib/i18n';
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
import { DIRECTION_KEY, type Motion, type Passage } from '@/lib/types';
import { AuthWindows, PasswordModal } from './auth';
import { openPerson, windows } from './people-bits';
import { IntegrityModal, VerifyModal } from './integrity';
import { RetentionBar } from './backup';
import { LanguageMenu } from './language';
import { PassageDetail } from './passage-detail';
import { FaceSearchModal, LabelsModal, PersonWindow } from './person';
import { cx } from './ui/controls';
import { Menu } from './ui/menu';
import { Modal } from './ui/modal';
import { toast, toastError, Toasts } from './ui/toast';

const TABS = [['/', 'live'], ['/passages', 'entry_log'], ['/recordings', 'recordings'], ['/people', 'people'], ['/system', 'system'], ['/settings', 'settings']] as const;

/** The installation wizard under /install brings its own frame. */
export function Shell({ children }: { children: ReactNode }) {
  const path = usePathname();
  if (path === '/install' || path.startsWith('/install/')) return <>{children}<Toasts /></>;
  return <Console>{children}</Console>;
}

function Console({ children }: { children: ReactNode }) {
  const tx = useT();
  const { ready, owner, phase, session } = useSession();
  const path = usePathname(), router = useRouter();
  const tab = TABS.find(([href]) => href === path);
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
      <title>{`${tab ? `${tx(tab[1])} - ` : ''}${tx('app_title')}`}</title>
      <header className="top">
        <RecLamp />
        <b className="cam cut"><CameraName fallback={session?.camera_name ?? 'CCTV'} /></b>
        <nav aria-label={tx('screens')}>{TABS.map(([href, name]) => <Link key={href} href={href} prefetch={false} aria-current={path === href ? 'page' : undefined} onNavigate={(e) => { if (unsaved.get() && path !== href) { e.preventDefault(); wantedPage.set(href); } }}>{tx(name)}</Link>)}</nav>
        <span className="grow" />
        <Today />
        <Clock />
        <LanguageMenu />
        <Menu label={tx('account')} icon="user" items={[{ label: tx('change_password'), icon: 'key', run: () => setPassword(true) }, { label: tx('account_security'), icon: 'shield', run: () => router.push('/system') }, { label: tx('sign_out'), icon: 'exit', run: () => { signOut().catch(toastError); } }]}><span className="who-name cut">{session?.username ?? ''}</span></Menu>
      </header>
      <div className="bars"><Alarms />{phase === 'ready' && <RetentionBar />}</div>
      {/* Kept while signed out, so a new sign-in resumes the page; never shown to someone else. A new timezone redraws every time shown. */}
      <main key={`${owner ?? ''} ${session?.timezone ?? ''}`}>{owner !== null && children}</main>
      <StatusStrip />
      <AuthWindows />
      {phase === 'ready' && <Windows />}
      {password && <PasswordModal onClose={() => setPassword(false)} onDone={() => { setPassword(false); toast(tx('password_changed')); }} />}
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
  const tx = useT();
  const q = useQuery<Passage>(`passages/${id}`);
  return <Modal title={tx('entry_log')} className="passage-window" onClose={onClose}>{q.data ? <PassageDetail key={id} passage={q.data} onChange={(p) => q.setData(() => p)} onDelete={onClose} /> : <p className="empty">{q.error ?? tx('loading')}</p>}</Modal>;
}

const CameraName = ({ fallback }: { fallback: string }) => useStoreValue(statusStore, (s) => s?.camera.name) ?? fallback;

export function RecLamp() {
  const tx = useT();
  const on = useStoreValue(statusStore, (s) => !!s?.capture.recording && s.capture.online), online = useStoreValue(statusStore, (s) => s?.capture.online), up = useStoreValue(linkStore, (l) => l.up);
  const setup = useStoreValue(settingsStore, (d) => !!d?.missing?.length);
  const stopped = useStoreValue(statusStore, (s) => !!s?.storage.error);
  const text = !up || online === undefined ? tx('disconnected') : setup ? tx('before_setup') : stopped ? tx('rec_stopped') : !online ? tx('no_signal') : on ? 'REC' : tx('standby');
  return <span className={cx('rec', up && on && 'on', up && (online === false || stopped) && !setup && 'lost')} role="status" aria-label={tx('rec_state', { state: text === 'REC' ? tx('recording_now') : text })}><i aria-hidden="true" />{text}</span>;
}

export function Clock() {
  const tx = useT();
  const ref = useRef<HTMLSpanElement>(null), { session } = useSession();
  useEffect(() => {
    let timer = 0;
    const tick = () => { const t = now(); if (ref.current) ref.current.textContent = `${fDate(t)} ${fWeekday(t)} ${fTime(t)}`; timer = window.setTimeout(tick, 1000 - (t % 1000) + 5); };
    if (session) tick();
    return () => clearTimeout(timer);
  }, [session]);
  return <span ref={ref} className="clock num" role="timer" aria-label={tx('server_time')} title={session?.timezone} />;
}

function Today() {
  const tx = useT();
  const s = useStoreValue(statusStore, (v) => v && [v.today.in, v.today.out, v.today.unknown_direction, v.today.unregistered].join());
  if (!s) return null;
  const [i, o, u, n] = s.split(',') as [string, string, string, string];
  return <span className="today" aria-label={tx('today_label', { in: i, out: o, unknown: u, unregistered: n })}><span>{tx('today')}</span><span>{tx('dir_in')} <b className="num">{i}</b></span><span>{tx('dir_out')} <b className="num">{o}</b></span>{u !== '0' && <span>{tx('dir_unknown')} <b className="num">{u}</b></span>}<span className={n !== '0' ? 'warn' : undefined}>{tx('unregistered')} <b className="num">{n}</b></span></span>;
}

function Alarms() {
  const tx = useT();
  const { ready } = useSession(), link = useStore(linkStore), status = useStore(statusStore), setup = !!useStore(settingsStore)?.missing?.length;
  const [tick, setTick] = useState(0);
  useEffect(() => { if (link.up || !ready) return; const t = setInterval(() => setTick(Date.now()), 500); return () => clearInterval(t); }, [link.up, ready]);
  const list: string[] = [];
  if (ready && !link.up && link.retryAt) { const s = Math.max(0, Math.ceil((link.retryAt - (tick || link.retryAt)) / 1000)); list.push(s > 0 ? tx('link_lost_wait', { n: s }) : tx('link_lost_now')); }
  if (link.up && status && !setup) {
    const d = status.storage;
    if (d.error) list.push(reasonText(d.error));
    // Less than the cleanup level is how a full disk normally runs.
    else if (d.total_bytes && d.free_bytes < d.stop_below_bytes) list.push(tx('alarm_disk', { size: fBytes(d.free_bytes), stop: fBytes(d.stop_below_bytes) }));
    if (status.capture.error) list.push(reasonText(status.capture.error));
    else if (!status.capture.online && !d.error) list.push(tx('alarm_camera'));
    if (status.vision.enabled && !status.vision.ok) list.push(tx('alarm_vision'));
  }
  return <div className="alarms" role="alert">{list.map((a) => <p key={a}>{a}</p>)}</div>;
}

/** Motion level; written straight to the DOM since it changes several times a second. */
export function MotionMeter() {
  const tx = useT();
  const ref = useRef<HTMLSpanElement>(null);
  const show = (m: Motion) => {
    const el = ref.current;
    if (!el) return;
    const n = Math.min(10, Math.round(Math.sqrt(Math.max(0, m.score) / 0.05) * 10));
    el.dataset.active = String(m.active);
    [...el.children].forEach((c, i) => c.classList.toggle('lit', i < n));
    el.setAttribute('aria-label', m.active ? tx('motion_on') : tx('motion_off'));
  };
  useEvent('motion', show);
  useEvent('status', (s) => show(s.motion));
  return <span ref={ref} className="meter" role="img" aria-label={tx('motion_off')}>{Array.from({ length: 10 }, (_, i) => <i key={i} />)}</span>;
}

function StatusStrip() {
  const tx = useT();
  const s = useStore(statusStore), up = useStoreValue(linkStore, (l) => l.up);
  const used = s ? 1 - s.storage.free_bytes / Math.max(1, s.storage.total_bytes) : 0;
  const cells: [string, ReactNode, boolean?][] = s ? [
    [tx('video'), <>{s.camera.width}×{s.camera.height} {s.capture.fps.toFixed(1)}/{s.camera.fps} fps</>, s.capture.online && s.capture.fps < s.camera.fps * 0.8],
    [tx('encoder'), s.capture.encoder || '-'],
    [tx('dropped'), s.capture.dropped],
    [tx('restarts'), s.capture.restarts],
    [tx('recording'), s.recording.mode === 'motion' ? tx('motion') : tx('all_day')],
    [tx('recognition'), !s.vision.enabled ? tx('turned_off') : s.vision.ok ? `${s.vision.avg_ms.toFixed(0)} ms` : tx('error'), s.vision.enabled && !s.vision.ok],
    [tx('disk'), tx('disk_left', { size: fBytes(s.storage.free_bytes), n: (used * 100).toFixed(0) }), !!s.storage.error || s.storage.free_bytes < s.storage.stop_below_bytes],
    [tx('uptime'), fSpan(s.uptime_s * 1000 - ((s.uptime_s * 1000) % 60_000))],
  ] : [];
  return (
    <footer className="strip">
      <span className={up ? undefined : 'bad'}>{up ? tx('connected') : tx('disconnected')}</span>
      <span>{tx('motion_word')} <MotionMeter /></span>
      {cells.map(([k, v, bad]) => <span key={k} className={bad ? "bad" : undefined}>{k} <b className="num">{v}</b></span>)}
    </footer>
  );
}

/** Speaks new passages to screen readers. */
function Announcer() {
  const tx = useT();
  const ref = useRef<HTMLParagraphElement>(null);
  useEvent('passage', ({ passage: p }) => { if (ref.current) ref.current.textContent = `${p.person ? nameOf(p.person) : tx('no_face')} ${tx(DIRECTION_KEY[p.direction])}`; });
  return <p ref={ref} className="sr" aria-live="polite" />;
}

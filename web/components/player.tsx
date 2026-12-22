'use client';
import Link from 'next/link';
import { useEffect, useImperativeHandle, useRef, useState, type ReactNode, type Ref } from 'react';
import { saveUrl } from '@/lib/api';
import { changes, directory } from '@/lib/directory';
import { statusStore, useEvent } from '@/lib/events';
import { overlayOptions, type OverlayOptions } from '@/lib/overlay';
import { useSession } from '@/lib/session';
import { settingsStore } from '@/lib/settings';
import type { Stage } from '@/lib/stage';
import { useStore, useStoreValue } from '@/lib/store';
import { fDateTime, fSpan, fStamp, fTime, fTimeMs, fDate, now } from '@/lib/time';
import { DAY, MAX_SPAN, type Layer, type TimelineFilter } from '@/lib/timeline-data';
import { openPerson, useLabelOptions, usePersonOptions, windows } from './people-bits';
import { Clock, MotionMeter, RecLamp } from './shell';
import { Timeline, type TimelineHandle } from './timeline';
import { Button, Checkbox, cx } from './ui/controls';
import { DateTimeField } from './ui/datetime';
import { Modal } from './ui/modal';
import { Popup } from './ui/popup';
import { Select } from './ui/select';
import { toast, toastError } from './ui/toast';

const RATES = [0.25, 0.5, 1, 2, 4, 8].map((value) => ({ value, label: `${value}×` }));
const H = 3_600_000;
const ZOOMS: [string, number][] = [['1분', 60_000], ['10분', 600_000], ['1시간', H], ['6시간', 6 * H], ['1일', DAY], ['7일', 7 * DAY], ['31일', MAX_SPAN]];

export interface PlayerHandle { goto: (t: number, play?: boolean) => Promise<boolean> }
/** Picture, transport and timeline, the same on 라이브 and 녹화. */
export function Player({ ref, stage, span, onData }: { ref?: Ref<PlayerHandle>; stage: Stage; span: number; onData?: (l: Layer) => void }) {
  const root = useRef<HTMLDivElement>(null), line = useRef<TimelineHandle>(null);
  const live = useRef<HTMLVideoElement>(null), still = useRef<HTMLImageElement>(null), a = useRef<HTMLVideoElement>(null), b = useRef<HTMLVideoElement>(null), canvas = useRef<HTMLCanvasElement>(null);
  const mode = useStore(stage.mode), pb = useStore(stage.playback), rate = useStore(stage.rate);
  const [full, setFull] = useState(false), [asking, setAsking] = useState(false);
  const [filter, setFilter] = useState<TimelineFilter>({ people: [], labels: [] }), [colorBy, setColorBy] = useState<'state' | 'label'>('state');
  const people = usePersonOptions(), labels = useLabelOptions(), { epoch } = useSession(), change = useStore(changes);

  useEffect(() => {
    if (process.env.NEXT_PUBLIC_PROBE) Object.assign(window, { __stage: stage }); // for browser tests; compiled out otherwise
    return stage.attach(
      { live: live.current!, still: still.current!, a: a.current!, b: b.current!, canvas: canvas.current! },
      (x) => { if (x.personId !== null) openPerson(x.personId); else if (x.passageId !== null) windows.set({ kind: 'passage', id: x.passageId }); },
      (id) => directory.get().byId.get(id)?.registered,
    );
  }, [stage]);
  useEvent('tracks', (e) => stage.liveTracks.push(e.tracks));
  useEffect(() => { if (epoch > 1) stage.resume(); }, [stage, epoch]);
  useEffect(() => { if (change) stage.recorded.invalidate(); }, [stage, change]);

  const goto = async (t: number, play?: boolean) => {
    if (stage.hasLive && now() - t < 1500) { stage.goLive(); return true; }
    const ok = await stage.seek(t, play);
    if (ok) line.current?.reveal(stage.time() ?? t);
    else toast('이 시각의 녹화는 아직 저장 중입니다. 잠시 뒤 다시 시도하세요.');
    return ok;
  };
  const jump = (dir: 1 | -1) => {
    const m = line.current?.neighbour(dir);
    if (m) void goto(m.s - 2000);
    else toast(dir > 0 ? '다음 출입이 없습니다' : '이전 출입이 없습니다');
  };
  useImperativeHandle(ref, () => ({ goto }));

  const fullscreen = () => {
    if (full) { setFull(false); if (document.fullscreenElement) void document.exitFullscreen(); return; }
    setFull(true); // iPhone cannot make an element fullscreen; filling the window is what is left
    root.current?.requestFullscreen?.().catch(() => {});
  };
  useEffect(() => {
    const f = () => { if (!document.fullscreenElement) setFull(false); };
    document.addEventListener('fullscreenchange', f);
    return () => document.removeEventListener('fullscreenchange', f);
  }, []);
  const snap = () => { stage.snapshot().then((n) => toast(`${n} 저장`), toastError); };

  const keys = useRef<(e: KeyboardEvent) => void>(() => {});
  useEffect(() => {
    keys.current = (e) => {
      const t = e.target as HTMLElement;
      if (e.ctrlKey || e.metaKey || e.altKey || document.querySelector('dialog[open]') || t.closest('input,textarea,[popover]')) return;
      const at = stage.time(), k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
      if (k === ' ') { if (t.closest('button,a')) return; stage.toggle(); }
      else if (k === 'ArrowLeft' && !t.closest('[role=radio]')) void goto((at ?? now()) - 5000);
      else if (k === 'ArrowRight' && at !== null && !t.closest('[role=radio]')) void goto(at + 5000);
      else if (k === ',') stage.step(-1);
      else if (k === '.') stage.step(1);
      else if (k === 'n') jump(1);
      else if (k === 'p') jump(-1);
      else if (k === 'b') overlayOptions.update((o) => ({ ...o, all: !o.all }));
      else if (k === 'f') fullscreen();
      else if (k === 's') snap();
      else if (k === 'l') stage.goLive();
      else if (k === 'g') setAsking(true);
      else if (k === 'Escape' && full) fullscreen();
      else return;
      e.preventDefault();
    };
  });
  useEffect(() => { const f = (e: KeyboardEvent) => keys.current(e); document.addEventListener('keydown', f); return () => document.removeEventListener('keydown', f); }, []);

  const recorded = mode === 'playback';
  return (
    <div ref={root} className={cx('player', full && 'full')}>
      <div className="stage-bar">
        {recorded ? <><span className="tagline">녹화 재생</span><PlaybackClock stage={stage} /></> : <><RecLamp /><RecordingMode /><LiveInfo stage={stage} /></>}
        <span className="grow" />
        {full && <Clock />}
        {!recorded && <MotionMeter />}
        <DisplayMenu />
        <Button kind="ghost" icon="camera" aria-label="화면 저장 (S)" onClick={snap} />
        <Button kind="ghost" icon={full ? 'shrink' : 'expand'} aria-label={full ? '전체 화면 끝내기 (F)' : '전체 화면 (F)'} onClick={fullscreen} />
      </div>
      <div className={cx('stage', recorded ? 'recorded' : 'live')} onDoubleClick={fullscreen}>
        <video ref={live} className="of-live" muted playsInline autoPlay aria-label="실시간 영상" />
        <img ref={still} className="of-live" alt="" />
        <video ref={a} className="of-rec" data-front="1" muted playsInline aria-label="녹화 영상" />
        <video ref={b} className="of-rec" muted playsInline aria-hidden="true" />
        <canvas ref={canvas} aria-hidden="true" onClick={() => stage.toggle()} />
        <StageMessage stage={stage} />
      </div>
      <div className="transport" role="toolbar" aria-label="재생">
        <span className="set">
          <Button icon="prev" aria-label="이전 출입 (P)" onClick={() => jump(-1)} />
          <Button icon="stepBack" aria-label="한 프레임 뒤로 (,)" disabled={!recorded} onClick={() => stage.step(-1)} />
          <Button icon={pb.playing ? 'pause' : 'play'} className="main" aria-label={pb.playing ? '일시정지 (스페이스)' : '재생 (스페이스)'} disabled={!recorded} onClick={() => stage.toggle()} />
          <Button icon="stepForward" aria-label="한 프레임 앞으로 (.)" disabled={!recorded} onClick={() => stage.step(1)} />
          <Button icon="next" aria-label="다음 출입 (N)" onClick={() => jump(1)} />
        </span>
        <Select label="재생 속도" options={RATES} value={rate} onChange={(r) => stage.setRate(r)} className="rate" />
        {stage.hasLive && <Button className="to-live" on={!recorded} aria-label="라이브로 (L)" onClick={() => stage.goLive()}><i aria-hidden="true" />LIVE</Button>}
        <Button icon="clock" onClick={() => setAsking(true)} title="시각으로 이동 (G)">이동</Button>
        <Button icon="down" disabled={!recorded || !pb.segment} title={pb.segment ? `${fDateTime(pb.segment.start)} 녹화 파일 받기` : undefined} onClick={() => { if (pb.segment) saveUrl(`/api/recordings/${pb.segment.id}.mp4?download=1`, `cctv-${fStamp(pb.segment.start)}.mp4`); }}>받기</Button>
        <Button icon="shield" disabled={!recorded || !pb.segment} title="이 녹화의 해시와 시점 증명" onClick={() => { if (pb.segment) windows.set({ kind: 'integrity', id: pb.segment.id }); }}>무결성</Button>
        <Button onClick={() => windows.set({ kind: 'verify' })}>파일 검증</Button>
        <span className="grow" />
        <Select multiple label="인물" search placeholder="인물 전체" options={people} value={filter.people} onChange={(v) => setFilter({ ...filter, people: v })} />
        <Select multiple label="라벨" placeholder="라벨 전체" options={labels} value={filter.labels} onChange={(v) => setFilter({ ...filter, labels: v })} />
        <Select label="출입 색" options={[{ value: 'state', label: '등록 상태 색' }, { value: 'label', label: '라벨 색' }]} value={colorBy} onChange={setColorBy} />
        <span className="set zooms" role="group" aria-label="타임라인 범위">
          <Button icon="minus" aria-label="축소" onClick={() => line.current?.zoomBy(1 / 0.6)} />
          {ZOOMS.map(([n, s]) => <Button key={n} onClick={() => line.current?.zoomTo(s)}>{n}</Button>)}
          <Button icon="plus" aria-label="확대" onClick={() => line.current?.zoomBy(0.6)} />
        </span>
      </div>
      <Timeline ref={line} stage={stage} span={span} filter={filter} colorBy={colorBy} onSeek={(t) => void goto(t)} onGoto={() => setAsking(true)} onData={onData} />
      {asking && <GotoModal initial={stage.time() ?? now()} onClose={() => setAsking(false)} onGo={async (t) => { setAsking(false); await goto(t); }} />}
    </div>
  );
}

function GotoModal({ initial, onClose, onGo }: { initial: number; onClose: () => void; onGo: (t: number) => void }) {
  const [t, setT] = useState(() => Math.floor(initial / 1000) * 1000), [ok, setOk] = useState(true);
  const quick: [string, number][] = [['1분 전', 60_000], ['10분 전', 600_000], ['1시간 전', H], ['하루 전', DAY], ['7일 전', 7 * DAY]];
  return (
    <Modal title="시각으로 이동" className="goto" submit="이동" invalid={!ok} onClose={onClose} onSubmit={() => { const active = document.activeElement as HTMLInputElement | null; active?.blur(); onGo(t); }}>
      <div className="field"><span>날짜와 시각</span><DateTimeField label="이동할 시각" value={t} onChange={setT} onValidity={setOk} /></div>
      <p className="dim">시각만 써도 됩니다. 예: 14:05:30.250</p>
      <div className="quick">{quick.map(([n, d]) => <Button key={n} onClick={() => onGo(now() - d)}>{n}</Button>)}</div>
    </Modal>
  );
}

const PARTS: [keyof OverlayOptions, string][] = [['body', '몸 사각형'], ['face', '얼굴 사각형'], ['name', '이름'], ['similarity', '유사도'], ['door', '출입문 영역']];
function DisplayMenu() {
  const o = useStore(overlayOptions), [open, setOpen] = useState(false), anchor = useRef<HTMLButtonElement>(null);
  return <>
    <Button ref={anchor} kind="ghost" icon="target" aria-label="영상 위 표시 설정" aria-expanded={open} className={o.all ? undefined : 'dim'} onClick={() => setOpen(!open)}>표시{!o.all && ' 꺼짐'}</Button>
    {open && <Popup anchor={anchor} wide onClose={() => setOpen(false)}><div className="display" role="group" aria-label="영상 위 표시">
      <Checkbox checked={o.all} onChange={(all) => overlayOptions.set({ ...o, all })}>전체 표시 <kbd>B</kbd></Checkbox>
      {PARTS.map(([k, n]) => <Checkbox key={k} checked={o[k]} disabled={!o.all} onChange={(v) => overlayOptions.set({ ...o, [k]: v })}>{n}</Checkbox>)}
    </div></Popup>}
  </>;
}

function RecordingMode() {
  const m = useStoreValue(statusStore, (s) => s?.recording.mode);
  return m ? <span className="dim">{m === 'motion' ? '동작 감지 녹화' : '24시간 녹화'}</span> : null;
}
function LiveInfo({ stage }: { stage: Stage }) {
  const ref = useRef<HTMLSpanElement>(null), s = useStore(stage.live);
  useEffect(() => { const t = setInterval(() => { if (ref.current) ref.current.textContent = stage.live.get().mode === 'live' ? `지연 ${stage.liveTracks.delay().toFixed(1)}초` : ''; }, 500); return () => clearInterval(t); }, [stage]);
  return <>{s.mode === 'snapshot' && <span className="warn cut" title={s.why}>정지 화면 모드: {s.why}</span>}<span ref={ref} className="num dim" /></>;
}
function PlaybackClock({ stage }: { stage: Stage }) {
  const ref = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    let raf = 0, last = -1;
    const f = () => { raf = requestAnimationFrame(f); const t = stage.time(); if (t !== null && t !== last && ref.current) { last = t; ref.current.textContent = `${fDate(t)} ${fTimeMs(t)}`; } };
    f();
    return () => cancelAnimationFrame(raf);
  }, [stage]);
  return <span ref={ref} className="num clock" />;
}

function StageMessage({ stage }: { stage: Stage }) {
  const mode = useStore(stage.mode), live = useStore(stage.live), pb = useStore(stage.playback), notice = useStore(stage.notice);
  const setup = useStoreValue(settingsStore, (d) => !!d?.missing?.length), online = useStoreValue(statusStore, (s) => s?.capture.online);
  const [clock, setClock] = useState(0), [gone, setGone] = useState<number | null>(null);
  const waiting = mode === 'live' && live.mode === 'retry';
  useEffect(() => { if (!waiting) return; const t = setInterval(() => setClock(Date.now()), 250); return () => clearInterval(t); }, [waiting]);
  useEffect(() => { if (!notice) return; const t = setTimeout(() => setGone(notice.at), notice.idle ? 2500 : 6000); return () => clearTimeout(t); }, [notice]);
  let big: ReactNode = null, small: ReactNode = null;
  if (mode === 'live') {
    if (setup) { big = '아직 설정하지 않았습니다'; small = <>카메라와 저장 위치를 정하면 영상이 나옵니다. <Link href="/settings?setup=1">설정 시작</Link></>; }
    else if (online === false) { big = '신호 없음'; small = '카메라가 연결되어 있지 않습니다.'; }
    else if (live.mode === 'connecting') big = <><span className="spin" />영상 연결 중</>;
    else if (live.mode === 'retry') { big = live.why; small = `${Math.max(0, Math.ceil((live.at - (clock || live.at)) / 1000))}초 뒤 다시 연결`; }
  } else if (pb.error) big = pb.error;
  else if (!pb.segment && !pb.loading) { big = '재생할 시각을 고르세요'; small = '아래 타임라인이나 출입 목록을 누르면 재생합니다.'; }
  else if (pb.loading) big = <span className="spin" />;
  const note = mode === 'playback' && notice && gone !== notice.at ? notice : null;
  return <>
    {big && <div className="message" role="status"><p>{big}</p>{small && <p className="dim">{small}</p>}</div>}
    {(note || (mode === 'playback' && pb.ended)) && <p className="note" role="status">{note
      ? note.idle ? `녹화가 없는 ${fSpan(note.to - note.from)}을 건너뛰었습니다` : `${fTime(note.from)}에는 녹화가 없어 가장 가까운 ${fDateTime(note.to)} 녹화로 옮겼습니다`
      : '가장 최근 녹화까지 재생했습니다'}</p>}
  </>;
}

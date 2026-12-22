'use client';
import { type MessageKey, reasonText, useT } from '@/lib/i18n';
import Link from 'next/link';
import { useEffect, useImperativeHandle, useRef, useState, type ReactNode, type Ref } from 'react';
import { saveUrl } from '@/lib/api';
import { changes } from '@/lib/directory';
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
const ZOOMS = [60_000, 600_000, H, 6 * H, DAY, 7 * DAY, MAX_SPAN];

export interface PlayerHandle { goto: (t: number, play?: boolean) => Promise<boolean> }
/** Picture, transport and timeline, the same on Live and Recordings. */
export function Player({ ref, stage, span, onData }: { ref?: Ref<PlayerHandle>; stage: Stage; span: number; onData?: (l: Layer) => void }) {
  const tx = useT();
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
    );
  }, [stage]);
  useEvent('tracks', (e) => stage.liveTracks.push(e.tracks));
  useEffect(() => { if (epoch > 1) stage.resume(); }, [stage, epoch]);
  useEffect(() => { if (change) stage.recorded.invalidate(); }, [stage, change]);

  const goto = async (t: number, play?: boolean) => {
    if (stage.hasLive && now() - t < 1500) { stage.goLive(); return true; }
    const ok = await stage.seek(t, play);
    if (ok) line.current?.reveal(stage.time() ?? t);
    else toast(tx('err_still_saving'));
    return ok;
  };
  const jump = (dir: 1 | -1) => {
    const m = line.current?.neighbour(dir);
    if (m) void goto(m.s - 2000);
    else toast(dir > 0 ? tx('no_next') : tx('no_prev'));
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
  const snap = () => { stage.snapshot().then((n) => toast(tx('saved_file', { name: n })), toastError); };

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
        {recorded ? <><span className="tagline">{tx('playback')}</span><PlaybackClock stage={stage} /></> : <><RecLamp /><RecordingMode /><LiveInfo stage={stage} /></>}
        <span className="grow" />
        {full && <Clock />}
        {!recorded && <MotionMeter />}
        <DisplayMenu />
        <Button kind="ghost" icon="camera" aria-label={tx('snapshot')} onClick={snap} />
        <Button kind="ghost" icon={full ? 'shrink' : 'expand'} aria-label={full ? tx('fullscreen_exit') : tx('fullscreen')} onClick={fullscreen} />
      </div>
      <div className={cx('stage', recorded ? 'recorded' : 'live')} onDoubleClick={fullscreen}>
        <video ref={live} className="of-live" muted playsInline autoPlay aria-label={tx('live_video')} />
        <img ref={still} className="of-live" alt="" />
        <video ref={a} className="of-rec" data-front="1" muted playsInline aria-label={tx('recorded_video')} />
        <video ref={b} className="of-rec" muted playsInline aria-hidden="true" />
        <canvas ref={canvas} aria-hidden="true" onClick={() => stage.toggle()} />
        <StageMessage stage={stage} />
      </div>
      <div className="transport" role="toolbar" aria-label={tx('play')}>
        <span className="set">
          <Button icon="prev" aria-label={tx('prev_passage')} onClick={() => jump(-1)} />
          <Button icon="stepBack" aria-label={tx('frame_back')} disabled={!recorded} onClick={() => stage.step(-1)} />
          <Button icon={pb.playing ? 'pause' : 'play'} className="main" aria-label={pb.playing ? tx('pause_key') : tx('play_key')} disabled={!recorded} onClick={() => stage.toggle()} />
          <Button icon="stepForward" aria-label={tx('frame_forward')} disabled={!recorded} onClick={() => stage.step(1)} />
          <Button icon="next" aria-label={tx('next_passage')} onClick={() => jump(1)} />
        </span>
        <Select label={tx('speed')} options={RATES} value={rate} onChange={(r) => stage.setRate(r)} className="rate" />
        {stage.hasLive && <Button className="to-live" on={!recorded} aria-label={tx('to_live')} onClick={() => stage.goLive()}><i aria-hidden="true" />LIVE</Button>}
        <Button icon="clock" onClick={() => setAsking(true)} title={tx('goto_key')}>{tx('goto')}</Button>
        <Button icon="down" disabled={!recorded || !pb.segment} title={pb.segment ? tx('download_recording', { time: fDateTime(pb.segment.start) }) : undefined} onClick={() => { if (pb.segment) saveUrl(`/api/recordings/${pb.segment.id}.mp4?download=1`, `cctv-${fStamp(pb.segment.start)}.mp4`); }}>{tx('download')}</Button>
        <Button icon="shield" disabled={!recorded || !pb.segment} title={tx('integrity_hint')} onClick={() => { if (pb.segment) windows.set({ kind: 'integrity', id: pb.segment.id }); }}>{tx('integrity')}</Button>
        <Button onClick={() => windows.set({ kind: 'verify' })}>{tx('verify_file')}</Button>
        <span className="grow" />
        <Select multiple label={tx('person')} search placeholder={tx('all_people')} options={people} value={filter.people} onChange={(v) => setFilter({ ...filter, people: v })} />
        <Select multiple label={tx('label')} placeholder={tx('all_labels')} options={labels} value={filter.labels} onChange={(v) => setFilter({ ...filter, labels: v })} />
        <Select label={tx('mark_color')} options={[{ value: 'state', label: tx('color_by_state') }, { value: 'label', label: tx('color_by_label') }]} value={colorBy} onChange={setColorBy} />
        <span className="set zooms" role="group" aria-label={tx('timeline_range')}>
          <Button icon="minus" aria-label={tx('zoom_out')} onClick={() => line.current?.zoomBy(1 / 0.6)} />
          {ZOOMS.map((s) => <Button key={s} onClick={() => line.current?.zoomTo(s)}>{fSpan(s)}</Button>)}
          <Button icon="plus" aria-label={tx('zoom_in')} onClick={() => line.current?.zoomBy(0.6)} />
        </span>
      </div>
      <Timeline ref={line} stage={stage} span={span} filter={filter} colorBy={colorBy} onSeek={(t) => void goto(t)} onGoto={() => setAsking(true)} onData={onData} />
      {asking && <GotoModal initial={stage.time() ?? now()} onClose={() => setAsking(false)} onGo={async (t) => { setAsking(false); await goto(t); }} />}
    </div>
  );
}

function GotoModal({ initial, onClose, onGo }: { initial: number; onClose: () => void; onGo: (t: number) => void }) {
  const tx = useT();
  const [t, setT] = useState(() => Math.floor(initial / 1000) * 1000), [ok, setOk] = useState(true);
  const quick = [60_000, 600_000, H, DAY, 7 * DAY];
  return (
    <Modal title={tx('goto_title')} className="goto" submit={tx('goto')} invalid={!ok} onClose={onClose} onSubmit={() => { const active = document.activeElement as HTMLInputElement | null; active?.blur(); onGo(t); }}>
      <div className="field"><span>{tx('date_time')}</span><DateTimeField label={tx('goto_time')} value={t} onChange={setT} onValidity={setOk} /></div>
      <p className="dim">{tx('goto_hint')}</p>
      <div className="quick">{quick.map((d) => <Button key={d} onClick={() => onGo(now() - d)}>{tx('ago', { span: fSpan(d) })}</Button>)}</div>
    </Modal>
  );
}

const PARTS = [['body', 'box_body'], ['face', 'box_face'], ['name', 'name'], ['similarity', 'similarity'], ['door', 'door_area']] as const satisfies readonly (readonly [keyof OverlayOptions, MessageKey])[];
function DisplayMenu() {
  const tx = useT();
  const o = useStore(overlayOptions), [open, setOpen] = useState(false), anchor = useRef<HTMLButtonElement>(null);
  return <>
    <Button ref={anchor} kind="ghost" icon="target" aria-label={tx('display_settings')} aria-expanded={open} className={o.all ? undefined : 'dim'} onClick={() => setOpen(!open)}>{o.all ? tx('display') : tx('display_off')}</Button>
    {open && <Popup anchor={anchor} wide onClose={() => setOpen(false)}><div className="display" role="group" aria-label={tx('display_group')}>
      <Checkbox checked={o.all} onChange={(all) => overlayOptions.set({ ...o, all })}>{tx('show_all')} <kbd>B</kbd></Checkbox>
      {PARTS.map(([k, n]) => <Checkbox key={k} checked={o[k]} disabled={!o.all} onChange={(v) => overlayOptions.set({ ...o, [k]: v })}>{tx(n)}</Checkbox>)}
    </div></Popup>}
  </>;
}

function RecordingMode() {
  const tx = useT();
  const m = useStoreValue(statusStore, (s) => s?.recording.mode);
  return m ? <span className="dim">{m === 'motion' ? tx('mode_motion') : tx('mode_continuous')}</span> : null;
}
function LiveInfo({ stage }: { stage: Stage }) {
  const tx = useT();
  const ref = useRef<HTMLSpanElement>(null), s = useStore(stage.live);
  useEffect(() => { const t = setInterval(() => { if (ref.current) ref.current.textContent = stage.live.get().mode === 'live' ? tx('delay_n', { n: stage.liveTracks.delay().toFixed(1) }) : ''; }, 500); return () => clearInterval(t); }, [stage, tx]);
  return <>{s.mode === 'snapshot' && <span className="warn cut" title={s.why()}>{tx('snapshot_mode', { why: s.why() })}</span>}<span ref={ref} className="num dim" /></>;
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
  const tx = useT();
  const mode = useStore(stage.mode), live = useStore(stage.live), pb = useStore(stage.playback), notice = useStore(stage.notice);
  const setup = useStoreValue(settingsStore, (d) => !!d?.missing?.length), online = useStoreValue(statusStore, (s) => s?.capture.online), why = useStoreValue(statusStore, (s) => s?.storage.error);
  const [clock, setClock] = useState(0), [gone, setGone] = useState<number | null>(null);
  const waiting = mode === 'live' && live.mode === 'retry';
  useEffect(() => { if (!waiting) return; const t = setInterval(() => setClock(Date.now()), 250); return () => clearInterval(t); }, [waiting]);
  useEffect(() => { if (!notice) return; const t = setTimeout(() => setGone(notice.at), notice.idle ? 2500 : 6000); return () => clearTimeout(t); }, [notice]);
  let big: ReactNode = null, small: ReactNode = null;
  if (mode === 'live') {
    if (setup) { big = tx('not_set_up'); small = <>{tx('setup_needed_text')} <Link href="/settings?setup=1">{tx('start_setup')}</Link></>; }
    // Without storage the camera is closed too, though nothing is wrong with it.
    else if (online === false) { big = tx(why ? 'rec_stopped' : 'no_signal'); small = why ? reasonText(why) : tx('camera_offline'); }
    else if (live.mode === 'connecting') big = <><span className="spin" />{tx('connecting')}</>;
    else if (live.mode === 'retry') { big = live.why(); small = tx('reconnect_in', { n: Math.max(0, Math.ceil((live.at - (clock || live.at)) / 1000)) }); }
  } else if (pb.error) big = pb.error();
  else if (!pb.segment && !pb.loading) { big = tx('pick_time'); small = tx('pick_time_text'); }
  else if (pb.loading) big = <span className="spin" />;
  const note = mode === 'playback' && notice && gone !== notice.at ? notice : null;
  return <>
    {big && <div className="message" role="status"><p>{big}</p>{small && <p className="dim">{small}</p>}</div>}
    {(note || (mode === 'playback' && pb.ended)) && <p className="note" role="status">{note
      ? note.idle ? tx('skipped_idle', { span: fSpan(note.to - note.from) }) : tx('moved_nearest', { from: fTime(note.from), to: fDateTime(note.to) })
      : tx('played_all')}</p>}
  </>;
}

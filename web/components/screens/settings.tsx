'use client';
import { reasonText, type MessageKey, type Reason, useT } from '@/lib/i18n';
import { useRouter, useSearchParams } from 'next/navigation';
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { api, ApiError, Cancelled, errorText } from '@/lib/api';
import { changes } from '@/lib/directory';
import { statusStore, useEvent } from '@/lib/events';
import { useQuery } from '@/lib/query';
import { checkSession, useSession } from '@/lib/session';
import { atPath, changedPaths, loadSettings, rebase, settingsStore, unsaved, wantedPage, withPath } from '@/lib/settings';
import { useStore } from '@/lib/store';
import { fBytes, getZone, iso, ms, now } from '@/lib/time';
import type { CameraControl, CameraInfo, Codec, EncoderInfo, EncoderKind, Recording, Settings as Values, SettingsDoc, Volume } from '@/lib/types';
import { DirectoryPicker, volumeOf } from '../directory-picker';
import { ProofTab } from '../proof-settings';
import { DoorEditor, DoorMark, DoorTools, IgnoreEditor, IgnoreTools, Preview } from '../preview';
import { MotionMeter } from '../shell';
import { Button, Checkbox, cx, Field, NumberField, RadioGroup, Slider } from '../ui/controls';
import { Modal } from '../ui/modal';
import { Select } from '../ui/select';
import { toast, toastError } from '../ui/toast';

type Tab = 'camera' | 'storage' | 'video' | 'recording' | 'vision' | 'proof';
const TABS = [['camera', 'camera'], ['storage', 'storage'], ['video', 'video'], ['recording', 'recording'], ['vision', 'recognition'], ['proof', 'proof']] as const satisfies readonly (readonly [Tab, MessageKey])[];
const tabOf = (path: string): Tab => { const g = path.split('.')[0]!; return g === 'motion' ? 'recording' : g === 'timestamping' ? 'proof' : (g as Tab); };
const PART: Record<string, 'camera' | 'face_recognition' | 'storage' | 'recording'> = { capture: 'camera', vision: 'face_recognition', storage: 'storage', recorder: 'recording' };

export interface Form { s: Values; saved: Values; set: (path: string, v: unknown) => void; changed: Set<string>; errors: Record<string, Reason | string>; setup: boolean }
const FormContext = createContext<Form | null>(null);
export const useForm = () => useContext(FormContext)!;

/** A setting: name, control, change mark, and its error or explanation below. */
export function Row({ path, label, children, hint }: { path: string; label: string; children: ReactNode; hint?: ReactNode }) {
  const tx = useT();
  const { changed, errors, set, saved } = useForm(), on = changed.has(path), error = errors[path] ?? Object.entries(errors).find(([k]) => k.startsWith(`${path}.`) || k.startsWith(`${path}[`))?.[1];
  return (
    <div className={cx('setting', on && 'changed', error && 'wrong')} data-path={path}>
      <span className="name">{label}</span>
      <div className="value">{children}{on && <Button kind="ghost" icon="reset" aria-label={tx('undo_named', { name: label })} onClick={() => set(path, atPath(saved, path))} />}</div>
      {error ? <p role="alert" className="bad">{reasonText(error)}</p> : hint && <p className="dim">{hint}</p>}
    </div>
  );
}

export function Settings() {
  const tx = useT();
  const doc = useStore(settingsStore), { ready } = useSession();
  const [error, setError] = useState<string | null>(null);
  useEffect(() => { if (ready) loadSettings().then(() => setError(null), (e: unknown) => setError(errorText(e))); }, [ready]);
  return doc ? <Editor doc={doc} /> : <div className="empty">{error ?? tx('loading')}</div>;
}

type Trouble = { kind: 'conflict'; theirs: SettingsDoc } | { kind: 'camera'; text: string } | null;
function Editor({ doc }: { doc: SettingsDoc }) {
  const tx = useT();
  const router = useRouter(), params = useSearchParams();
  const setup = !!doc.missing?.length || params.has('setup');
  const [base, setBase] = useState(doc), [s, setS] = useState(doc.settings);
  const [tab, setTab] = useState<Tab>(() => (doc.missing?.length && !doc.missing.includes('camera.device') ? 'storage' : 'camera'));
  const [errors, setErrors] = useState<Record<string, Reason | string>>({}), [busy, setBusy] = useState(false), [trouble, setTrouble] = useState<Trouble>(null);
  const root = useRef<HTMLDivElement>(null), wanted = useStore(wantedPage);
  const paths = changedPaths(base.settings, s), changed = new Set(paths);
  const [set] = useState(() => (path: string, v: unknown) => {
    setS((x) => withPath(x, path, v));
    setErrors((e) => Object.fromEntries(Object.entries(e).filter(([k]) => k !== path && !k.startsWith(`${path}.`) && !k.startsWith(`${path}[`))));
  });
  const dirty = paths.length > 0;
  useEffect(() => { unsaved.set(dirty); return () => unsaved.set(false); }, [dirty]);
  useEffect(() => {
    if (!dirty) return;
    const f = (e: BeforeUnloadEvent) => e.preventDefault();
    addEventListener('beforeunload', f);
    return () => removeEventListener('beforeunload', f);
  }, [dirty]);
  const controls = useControls(s, base.settings, set);

  const accept = (d: SettingsDoc) => { const full = { missing: [], system_timezone: base.system_timezone, ...d }; settingsStore.set(full); setBase(full); setS(full.settings); };
  const save = async (values = s, version = base.version, force = false) => {
    setBusy(true);
    setErrors({});
    try {
      const r = await api<SettingsDoc & { restarted?: string[] }>('PUT', 'settings', { query: { force: force || undefined }, body: { version, settings: values } });
      controls.keep();
      accept({ settings: r.settings, version: r.version, missing: [...(r.settings.camera.device ? [] : ['camera.device']), ...(r.settings.storage.data_dir ? [] : ['storage.data_dir'])] });
      setTrouble(null);
      toast(r.restarted?.length ? tx('saved_restarted', { parts: r.restarted.map((x) => (PART[x] ? tx(PART[x]) : x)).join(', ') }) : tx('saved'));
      await checkSession(); // name and timezone may be new
      changes.update((n) => n + 1);
      if (setup && r.settings.camera.device && r.settings.storage.data_dir) router.replace('/');
    } catch (e) {
      if (e instanceof Cancelled) return;
      if (e instanceof ApiError && e.code === 'version_conflict') return setTrouble({ kind: 'conflict', theirs: await api<SettingsDoc>('GET', 'settings') });
      if (e instanceof ApiError && e.code === 'camera_failed') return setTrouble({ kind: 'camera', text: errorText(e) });
      if (e instanceof ApiError && Object.keys(e.fields).length) {
        setErrors(e.fields);
        const first = Object.keys(e.fields)[0]!;
        setTab(tabOf(first));
        requestAnimationFrame(() => root.current?.querySelector<HTMLElement>(`[data-path="${first}"] :is(input,button)`)?.focus());
      }
      setTrouble(null);
      toastError(e);
    } finally { setBusy(false); }
  };
  const drop = () => { controls.restore(); setS(base.settings); setErrors({}); };
  const tabs = setup ? TABS.slice(0, 2) : TABS, form: Form = { s, saved: base.settings, set, changed, errors, setup };
  const keys = (e: React.KeyboardEvent) => {
    const d = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (!d) return;
    const i = (tabs.findIndex(([t]) => t === tab) + d + tabs.length) % tabs.length;
    setTab(tabs[i]![0]);
    (e.currentTarget.children[i] as HTMLElement).focus();
  };
  return (
    <FormContext value={form}>
      <div ref={root} className="settings-screen">
        <div className="tabs">
          {setup && <b>{tx('first_setup')}</b>}
          <div role="tablist" aria-label={tx('settings')} onKeyDown={keys}>{tabs.map(([t, n], i) => {
            const count = paths.filter((p) => tabOf(p) === t).length, wrong = Object.keys(errors).some((p) => tabOf(p) === t);
            return <button key={t} type="button" role="tab" id={`tab-${t}`} aria-selected={t === tab} aria-controls="settings-panel" tabIndex={t === tab ? 0 : -1} onClick={() => setTab(t)}>{setup && `${i + 1}. `}{tx(n)}{wrong ? <span className="bad"> !</span> : count > 0 && <span className="count num">{count}</span>}</button>;
          })}</div>
          {setup && <span className="dim cut">{tx('setup_intro')}</span>}
        </div>
        <div id="settings-panel" role="tabpanel" aria-labelledby={`tab-${tab}`} className="panel">
          {tab === 'camera' && <CameraTab controls={controls} />}
          {tab === 'storage' && <StorageTab />}
          {tab === 'video' && <VideoTab />}
          {tab === 'recording' && <RecordingTab />}
          {tab === 'vision' && <VisionTab />}
          {tab === 'proof' && <ProofTab />}
        </div>
        <div className="save-bar" role="group" aria-label={tx('save')}>
          <span className={cx('grow cut', dirty && 'warn')} role="status">{busy ? tx('applying') : dirty ? tx('unsaved_n', { n: paths.length }) : tx('no_changes')}</span>
          <Button disabled={!dirty || busy} onClick={drop}>{tx('undo')}</Button>
          {setup && tab === 'camera' ? <Button kind="primary" disabled={!s.camera.device} onClick={() => setTab('storage')}>{tx('next_storage')}</Button>
            : <Button kind="primary" busy={busy} disabled={!dirty || (setup && (!s.camera.device || !s.storage.data_dir))} onClick={() => void save()}>{setup ? tx('save_and_start') : tx('save')}</Button>}
        </div>
      </div>
      {trouble?.kind === 'conflict' && <Modal title={tx('conflict_title')} onClose={() => setTrouble(null)} submit={tx('merge_save')} onSubmit={async () => { const { theirs } = trouble, mine = rebase(s, base.settings, theirs.settings); setBase(theirs); setS(mine); await save(mine, theirs.version); }}
        extra={<Button onClick={() => { controls.restore(); accept(trouble.theirs); setTrouble(null); }}>{tx('drop_mine')}</Button>}>
        <p>{tx('conflict_text', { n: paths.length })}</p></Modal>}
      {trouble?.kind === 'camera' && <Modal title={tx('no_picture')} danger submit={tx('save_anyway')} onClose={() => setTrouble(null)} onSubmit={() => save(s, base.version, true)}>
        <p>{trouble.text}</p><p className="dim">{tx('camera_failed_text')}</p></Modal>}
      {wanted && <Modal title={tx('unsaved_title')} danger submit={tx('leave')} onClose={() => wantedPage.set(null)} onSubmit={() => { wantedPage.set(null); unsaved.set(false); router.push(wanted); }}><p>{tx('unsaved_text', { n: paths.length })}</p></Modal>}
    </FormContext>
  );
}

// Picture controls -----------------------------------------------------------
interface Controls { list: CameraControl[] | null; error: string | null; change: (c: CameraControl, v: number) => void; keep: () => void; restore: () => void }
/** Applies picture controls at once and puts them back unless they get saved. */
function useControls(s: Values, saved: Values, set: (p: string, v: unknown) => void): Controls {
  const device = saved.camera.device, same = !!device && s.camera.device === device;
  const q = useQuery<CameraControl[]>(same ? 'settings/camera/controls' : null), { reload, setData } = q;
  const original = useRef(new Map<string, number>()), queue = useRef<Record<string, number>>({}), timer = useRef(0), values = useRef(s.camera.controls);
  useEffect(() => { values.current = s.camera.controls; });
  const restore = useCallback(() => {
    clearTimeout(timer.current);
    queue.current = {};
    if (!original.current.size) return;
    const back = Object.fromEntries(original.current);
    original.current.clear();
    setData((l) => l.map((c) => (c.name in back ? { ...c, value: back[c.name]! } : c)));
    // keepalive: this also runs while the page is closing.
    api('PUT', 'settings/camera/controls', { body: back, keepalive: true }).catch(() => {});
  }, [setData]);
  useEffect(() => { addEventListener('pagehide', restore); return () => { removeEventListener('pagehide', restore); restore(); }; }, [restore]);
  const change = (c: CameraControl, v: number) => {
    if (!original.current.has(c.name)) original.current.set(c.name, c.value);
    setData((l) => l.map((x) => (x.name === c.name ? { ...x, value: v } : x)));
    set('camera.controls', { ...values.current, [c.name]: v });
    queue.current[c.name] = v;
    clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      const body = queue.current;
      queue.current = {};
      api('PUT', 'settings/camera/controls', { body }).then(() => { if (c.type !== 'int') reload(); }, (e: unknown) => { toastError(e); restore(); set('camera.controls', saved.camera.controls); });
    }, 80);
  };
  return { list: q.data ?? null, error: q.error ?? null, change, keep: () => original.current.clear(), restore };
}
const CONTROL_NAMES: Record<string, MessageKey> = {
  brightness: 'ctl_brightness', contrast: 'ctl_contrast', saturation: 'ctl_saturation', hue: 'ctl_hue', gamma: 'ctl_gamma', gain: 'ctl_gain', sharpness: 'ctl_sharpness', backlight_compensation: 'ctl_backlight', power_line_frequency: 'ctl_flicker', auto_exposure: 'ctl_exposure_mode', exposure_time_absolute: 'ctl_exposure_time',
  exposure_dynamic_framerate: 'ctl_low_light_fps', white_balance_automatic: 'ctl_auto_wb', white_balance_temperature: 'ctl_wb', focus_automatic_continuous: 'ctl_auto_focus', focus_absolute: 'ctl_focus', zoom_absolute: 'ctl_zoom', pan_absolute: 'ctl_pan', tilt_absolute: 'ctl_tilt',
};

const offsets = new Map<string, string>();
/** Current offset of a zone, daylight saving included, e.g. `GMT+9`. */
function offsetOf(zone: string) {
  let o = offsets.get(zone);
  if (!o) {
    try { o = new Intl.DateTimeFormat('en-US', { timeZone: zone, timeZoneName: 'shortOffset' }).formatToParts(now()).find((p) => p.type === 'timeZoneName')?.value ?? ''; } catch { o = ''; }
    offsets.set(zone, o);
  }
  return o;
}
/** What clocks will read with this choice. */
function ZoneClock({ zone }: { zone: string }) {
  const tx = useT();
  const ref = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    let f: Intl.DateTimeFormat;
    try { f = new Intl.DateTimeFormat('sv-SE', { timeZone: zone, dateStyle: 'short', timeStyle: 'medium' }); } catch { return; }
    const tick = () => { if (ref.current) ref.current.textContent = f.format(now()); };
    tick();
    const t = setInterval(tick, 250);
    return () => clearInterval(t);
  }, [zone]);
  return <span className="zone-clock">{tx('time_now')} <span ref={ref} className="num" /></span>;
}

function CameraTab({ controls }: { controls: Controls }) {
  const tx = useT();
  const { s, set, saved, setup } = useForm(), c = s.camera;
  const cams = useQuery<CameraInfo[]>('settings/cameras');
  const info = cams.data?.find((x) => x.device === c.device), size = `${c.width}x${c.height}`;
  const sizes = useMemo(() => {
    const m = new Map<string, Set<number>>();
    for (const f of info?.formats ?? []) { const k = `${f.width}x${f.height}`; m.set(k, new Set([...(m.get(k) ?? []), ...f.fps])); }
    return m;
  }, [info]);
  const rates = [...(sizes.get(size) ?? [])].sort((a, b) => a - b);
  const pickSize = (v: string, from = sizes) => {
    const [w, h] = v.split('x').map(Number) as [number, number], ok = [...(from.get(v) ?? [])].sort((a, b) => a - b);
    set('camera.width', w); set('camera.height', h);
    if (ok.length && !ok.includes(c.fps)) set('camera.fps', ok.filter((f) => f <= c.fps).at(-1) ?? ok[0]);
  };
  const system = useStore(settingsStore)?.system_timezone;
  const zones = useMemo(() => [
    { value: null as string | null, label: tx('system_zone', { zone: system ? ` (${system})` : '' }), hint: system && offsetOf(system) },
    ...[...new Set([...(c.timezone ? [c.timezone] : []), 'UTC', ...Intl.supportedValuesOf('timeZone')])].map((z) => ({ value: z as string | null, label: z, hint: offsetOf(z) })),
  ], [c.timezone, system, tx]);
  const deviceOptions = [...(c.device && !info ? [{ value: c.device as string | null, label: tx('not_connected_dev', { name: c.device.split('/').at(-1)! }) }] : []), ...(cams.data ?? []).map((x) => ({ value: x.device as string | null, label: x.name, hint: x.in_use ? tx('in_use') : undefined }))];
  const live = !!saved.camera.device;
  return <>
    <div className="form-col">
      <Row path="camera.device" label={tx('device')} hint={c.device ?? (cams.data?.length === 0 ? tx('no_cameras') : tx('choose_camera_hint'))}>
        <Select label={tx('device')} options={deviceOptions} value={c.device} placeholder={tx('choose_camera')} onChange={(d) => { set('camera.device', d); if (d !== saved.camera.device) controls.restore(); }} /><Button icon="reset" onClick={cams.reload}>{tx('rescan')}</Button>
      </Row>
      {cams.error && <p className="notice bad">{cams.error}</p>}
      <Row path="camera.width" label={tx('resolution')} hint={info && !sizes.has(size) ? <span className="warn">{tx('size_unsupported')}</span> : undefined}>
        <Select label={tx('resolution')} options={[...new Set([size, ...sizes.keys()])].map((k) => ({ value: k, label: k.replace('x', ' × ') }))} value={size} onChange={(v) => pickSize(v)} />
      </Row>
      <Row path="camera.fps" label={tx('frame_rate')} hint={rates.length > 0 && !rates.includes(c.fps) ? <span className="warn">{tx('fps_unsupported', { n: c.fps })}</span> : undefined}>
        <Select label={tx('fps_label')} options={[...new Set([...rates, c.fps])].sort((a, b) => a - b).map((f) => ({ value: f, label: `${f} fps` }))} value={c.fps} onChange={(f) => set('camera.fps', f)} />
      </Row>
      <Row path="camera.name" label={tx('name')}><Field bare label={tx('camera_name')} value={c.name} maxLength={60} onChange={(e) => set('camera.name', e.target.value)} /></Row>
      <Row path="camera.timezone" label={tx('timezone')} hint={<>{tx('timezone_hint')} <ZoneClock zone={c.timezone ?? system ?? getZone()} /></>}><Select label={tx('timezone')} search options={zones} value={c.timezone} onChange={(z) => set('camera.timezone', z)} /></Row>
      {!setup && <Row path="camera.door" label={tx('door_area')} hint={tx('door_hint')}><DoorTools value={c.door} onChange={(d) => set('camera.door', d)} /></Row>}
    </div>
    {live && !setup ? <div className="side-col">
      <Preview width={c.width} height={c.height}><DoorEditor value={c.door} onChange={(d) => set('camera.door', d)} /></Preview>
      <h2 className="pane-title">{tx('picture_controls')}<span className="dim">{tx('picture_hint')}</span></h2>
      <div className="controls">
        {c.device !== saved.camera.device ? <p className="dim">{tx('picture_later')}</p> : !controls.list ? <p className="dim">{controls.error ?? tx('loading')}</p> : controls.list.map((x) => {
          const key = CONTROL_NAMES[x.name] as 'ctl_gain' | undefined, name = key ? tx(key) : x.label, on = (saved.camera.controls[x.name] ?? null) !== (c.controls[x.name] ?? null);
          return <div key={x.name} className={cx('control', on && 'changed', x.inactive && 'off')} title={x.label}>
            <span className="name cut">{name}</span>
            {x.type === 'int' ? <><Slider label={name} min={x.min} max={x.max} step={x.step || 1} value={x.value} text={String(x.value)} onChange={(v) => { if (!x.inactive) controls.change(x, v); }} /><span className="num right">{x.value}</span></>
              : x.type === 'bool' ? <Checkbox checked={!!x.value} disabled={x.inactive} onChange={(v) => controls.change(x, Number(v))}>{x.value ? tx('on') : tx('off')}</Checkbox>
              : <Select label={name} disabled={x.inactive} options={x.menu} value={x.value} onChange={(v) => controls.change(x, v)} />}
            <Button kind="ghost" icon="reset" aria-label={tx('default_of', { name, value: x.default })} disabled={x.inactive || x.value === x.default} onClick={() => controls.change(x, x.default)} />
          </div>;
        })}
      </div>
    </div> : <div className="side-col"><div className="empty">{setup ? tx('setup_camera_text') : tx('save_camera_text')}</div></div>}
  </>;
}

/** Hours recorded per day lately, from the last seven days. */
function useRecordedHours() {
  const { ready } = useSession(), [r, setR] = useState<{ hours: number; kbps: number; days: number } | null>(null);
  useEffect(() => {
    if (!ready) return;
    let gone = false;
    const to = now(), day = 86_400_000;
    Promise.all(Array.from({ length: 7 }, (_, i) => api<Recording[]>('GET', 'recordings', { query: { from: iso(to - (i + 1) * day), to: iso(to - i * day) } }))).then((l) => {
      const all = [...new Map(l.flat().map((x) => [x.id, x])).values()];
      if (gone || !all.length) return;
      const len = all.reduce((a, x) => a + ms(x.ended_at) - ms(x.started_at), 0), first = Math.min(...all.map((x) => ms(x.started_at))), days = Math.max(1, Math.min(7, (to - first) / day));
      setR({ hours: len / 3_600_000 / days, kbps: (all.reduce((a, x) => a + x.bytes, 0) * 8) / len, days });
    }, () => {});
    return () => { gone = true; };
  }, [ready]);
  return r;
}
function Capacity() {
  const tx = useT();
  const { s, saved } = useForm(), recent = useRecordedHours(), volumes = useQuery<Volume[]>('settings/storage/volumes'), status = useStore(statusStore);
  const v = volumeOf(volumes.data, s.storage.data_dir);
  if (!v) return null;
  const all = s.recording.mode === 'continuous', hours = all ? 24 : (recent?.hours ?? 24), perDay = (s.video.bitrate_kbps * 125 * 3600) * hours;
  // Footage already in the same place gives way to new footage.
  const reuse = s.storage.data_dir === saved.storage.data_dir ? (status?.storage.recordings_bytes ?? 0) : 0;
  const room = Math.max(0, v.free_bytes + reuse - s.storage.min_free_gb * 1e9), days = room / perDay, short = days < s.storage.retention_days;
  return <>
    <h2 className="pane-title">{tx('capacity')}</h2>
    <p className={cx('fits', short && 'warn')}><b className="num">{days >= 1000 ? '1000+' : days.toFixed(days < 10 ? 1 : 0)}</b>{tx('days_unit')}</p>
    <dl className="kv">
      <div><dt>{tx('bitrate')}</dt><dd className="num">{(s.video.bitrate_kbps / 1000).toFixed(1)} Mbps</dd></div>
      <div><dt>{tx('daily_hours')}</dt><dd className="num">{tx('hours_n', { n: hours.toFixed(1) })} <span className="dim">{all ? tx('hours_all') : recent ? tx('hours_recent', { n: Math.round(recent.days) }) : tx('hours_assumed')}</span></dd></div>
      <div><dt>{tx('daily_size')}</dt><dd className="num">{fBytes(perDay)}</dd></div>
      <div><dt>{tx('usable')}</dt><dd className="num">{fBytes(room)} <span className="dim">({reuse > 0 ? tx('room_with_reuse', { free: fBytes(v.free_bytes), reuse: fBytes(reuse), keep: `${s.storage.min_free_gb} GB` }) : tx('room_plain', { free: fBytes(v.free_bytes), keep: `${s.storage.min_free_gb} GB` })})</span></dd></div>
      <div><dt>{tx('retention')}</dt><dd className={cx('num', short && 'warn')}>{tx('days_n', { n: s.storage.retention_days })}{short && `: ${tx('room_short')}`}</dd></div>
    </dl>
  </>;
}
function StorageTab() {
  const tx = useT();
  const { s, set, saved } = useForm(), t = s.storage, [picking, setPicking] = useState(false);
  const volumes = useQuery<Volume[]>('settings/storage/volumes');
  return <>
    <div className="form-col">
      <Row path="storage.data_dir" label={tx('location')} hint={saved.storage.data_dir && t.data_dir !== saved.storage.data_dir ? tx('old_footage_stays', { path: saved.storage.data_dir }) : undefined}>
        <span className={cx('path num', !t.data_dir && 'warn')}>{t.data_dir ?? tx('not_chosen')}</span><Button icon="film" onClick={() => setPicking(true)}>{tx('choose_folder')}</Button>
      </Row>
      <Row path="storage.retention_days" label={tx('retention')} hint={tx('retention_hint')}><NumberField label={tx('retention')} value={t.retention_days} min={1} max={3650} unit={tx('days_unit')} onChange={(v) => set('storage.retention_days', Math.round(v))} /></Row>
      <Row path="storage.min_free_gb" label={tx('keep_free')} hint={tx('keep_free_hint')}><NumberField label={tx('keep_free')} value={t.min_free_gb} min={1} max={100_000} step={5} unit="GB" onChange={(v) => set('storage.min_free_gb', Math.round(v))} /></Row>
      <Row path="storage.unknown_face_ttl_hours" label={tx('erase_unknown')} hint={tx('erase_unknown_hint')}><NumberField label={tx('erase_unknown')} value={t.unknown_face_ttl_hours} min={1} max={8760} unit={tx('hours_unit')} onChange={(v) => set('storage.unknown_face_ttl_hours', Math.round(v))} /></Row>
    </div>
    <div className="side-col">
      <Capacity />
      <h2 className="pane-title">{tx('disk')}</h2>
      <Volumes list={volumes.data} error={volumes.error} current={t.data_dir} />
    </div>
    {picking && <DirectoryPicker value={t.data_dir} onClose={() => setPicking(false)} onPick={(p) => { set('storage.data_dir', p); setPicking(false); }} />}
  </>;
}
function Volumes({ list, error, current }: { list?: Volume[]; error?: string; current: string | null }) {
  const tx = useT();
  const here = volumeOf(list, current);
  if (!list) return <p className="line dim">{error ?? tx('loading')}</p>;
  return <ul className="volumes">{list.map((v) => <li key={v.path} className={v === here ? 'here' : undefined}>
    <span className="num grow cut">{v.path}</span><span className="dim">{v.fs}</span>{!v.writable && <span className="bad">{tx('not_writable')}</span>}
    <svg width="110" height="8" aria-hidden="true"><rect width={110 * (1 - v.free_bytes / v.total_bytes)} height="8" /></svg><span className="num right">{fBytes(v.free_bytes)} / {fBytes(v.total_bytes)}</span>
  </li>)}</ul>;
}

const CODECS: [Codec, string, string, 'codec_h264' | 'codec_hevc' | 'codec_av1'][] = [
  ['h264', 'H.264', 'avc1.640028', 'codec_h264'],
  ['hevc', 'H.265', 'hvc1.1.6.L123.B0', 'codec_hevc'],
  ['av1', 'AV1', 'av01.0.08M.08', 'codec_av1'],
];
function playable(type: string) {
  const w = window as unknown as { MediaSource?: typeof MediaSource; ManagedMediaSource?: typeof MediaSource }, M = w.MediaSource ?? w.ManagedMediaSource;
  return !!M?.isTypeSupported(`video/mp4; codecs="${type}"`);
}
function VideoTab() {
  const tx = useT();
  const { s, set } = useForm(), v = s.video, enc = useQuery<EncoderInfo[]>('settings/encoders').data;
  const find = (e: EncoderKind, c: Codec) => enc?.filter((x) => x.codec === c && (e === 'auto' || x.encoder === e)) ?? [];
  const usable = (e: EncoderKind, c: Codec) => !enc || find(e, c).some((x) => x.available);
  const why = (e: EncoderKind, c: Codec) => find(e, c).map((x) => reasonText(x.reason)).filter(Boolean).join(' ') || tx('unavailable');
  const codec = CODECS.find(([c]) => c === v.codec)!;
  return <>
    <div className="form-col">
      <Row path="video.codec" label={tx('codec')} hint={tx(codec[3])}><RadioGroup<Codec> label={tx('codec')} value={v.codec} options={CODECS.map(([value, label]) => ({ value, label, disabled: !usable('auto', value), title: usable('auto', value) ? undefined : why('auto', value) }))} onChange={(c) => { set('video.codec', c); if (!usable(v.encoder, c)) set('video.encoder', 'auto'); }} /></Row>
      {!playable(codec[2]) && <p className="notice warning" role="alert">{tx('codec_unplayable', { codec: codec[1] })}</p>}
      <Row path="video.encoder" label={tx('encoder')} hint={v.encoder === 'auto' ? tx('encoder_auto_hint') : v.encoder === 'software' ? tx('encoder_cpu_hint') : undefined}><RadioGroup<EncoderKind> label={tx('encoder')} value={v.encoder} options={([['auto', tx('auto')], ['vaapi', 'GPU (VA-API)'], ['software', 'CPU']] as const).map(([value, label]) => ({ value, label, disabled: !usable(value, v.codec), title: usable(value, v.codec) ? undefined : why(value, v.codec) }))} onChange={(e) => set('video.encoder', e)} /></Row>
      {v.encoder !== 'software' && <Row path="video.vaapi_device" label={tx('gpu_device')}><Field bare label={tx('gpu_device')} className="num" value={v.vaapi_device} onChange={(e) => set('video.vaapi_device', e.target.value)} /></Row>}
      <Row path="video.bitrate_kbps" label={tx('bitrate')} hint={tx('bitrate_hint')}><NumberField label={tx('bitrate')} value={v.bitrate_kbps} min={100} max={50_000} step={500} unit="kbps" onChange={(n) => set('video.bitrate_kbps', Math.round(n))} /></Row>
      <Row path="video.segment_seconds" label={tx('segment_length')} hint={tx('segment_hint')}><NumberField label={tx('segment_length')} value={v.segment_seconds} min={10} max={600} step={10} unit={tx('seconds_unit')} onChange={(n) => set('video.segment_seconds', Math.round(n))} /></Row>
    </div>
    <div className="side-col">
      <h2 className="pane-title">{tx('support')}</h2>
      <table className="matrix"><thead><tr><th scope="col">{tx('codec')}</th><th scope="col">GPU</th><th scope="col">CPU</th><th scope="col">{tx('this_browser')}</th></tr></thead>
        <tbody>{CODECS.map(([c, n, type]) => <tr key={c} className={c === v.codec ? 'here' : undefined}><th scope="row">{n}</th>{(['vaapi', 'software'] as const).map((e) => { const x = find(e, c)[0]; return <td key={e} className={x?.available ? undefined : 'bad'}>{!enc ? tx('checking') : x?.available ? tx('available') : why(e, c)}</td>; })}<td className={playable(type) ? undefined : 'bad'}>{playable(type) ? tx('playable') : tx('unplayable')}</td></tr>)}</tbody></table>
      <Capacity />
    </div>
  </>;
}

const toScale = (v: number) => Math.sqrt(Math.min(0.1, v) / 0.1);
/** The last half minute of motion against the threshold. */
function MotionGraph({ threshold }: { threshold: number }) {
  const tx = useT();
  const canvas = useRef<HTMLCanvasElement>(null), points = useRef<{ t: number; v: number }[]>([]), level = useRef(0), line = useRef(threshold);
  useEffect(() => { line.current = threshold; });
  useEvent('motion', (m) => { level.current = m.score; });
  useEvent('status', (s) => { level.current = s.motion.score; });
  useEffect(() => {
    const timer = setInterval(() => {
      const c = canvas.current!, W = c.clientWidth, H = c.clientHeight, d = devicePixelRatio || 1, t = Date.now(), l = points.current;
      l.push({ t, v: level.current });
      while (l[0] && l[0].t < t - 30_000) l.shift();
      c.width = W * d; c.height = H * d;
      const g = c.getContext('2d')!;
      g.scale(d, d);
      for (const p of l) { const h = toScale(p.v) * H; g.fillStyle = p.v >= line.current ? '#e4e6e8' : '#5d656c'; g.fillRect(W - ((t - p.t) / 30_000) * W - 4, H - h, W / 150, h); }
      g.fillStyle = '#4a9eff';
      g.fillRect(0, H - toScale(line.current) * H, W, 1);
    }, 200);
    return () => clearInterval(timer);
  }, []);
  return <canvas ref={canvas} className="motion-graph" role="img" aria-label={tx('motion_graph')} />;
}
function RecordingTab() {
  const tx = useT();
  const { s, set, saved } = useForm(), r = s.recording, m = s.motion;
  return <>
    <div className="form-col">
      <Row path="recording.mode" label={tx('method')} hint={r.mode === 'motion' ? tx('motion_hint') : tx('continuous_hint')}><RadioGroup label={tx('method')} value={r.mode} options={[{ value: 'motion', label: tx('motion') }, { value: 'continuous', label: tx('all_day') }]} onChange={(v) => set('recording.mode', v)} /></Row>
      <Row path="recording.pre_roll_seconds" label={tx('pre_roll')} hint={tx('pre_roll_hint')}><NumberField label={tx('pre_roll')} disabled={r.mode !== 'motion'} value={r.pre_roll_seconds} min={0} max={60} unit={tx('seconds_unit')} onChange={(v) => set('recording.pre_roll_seconds', Math.round(v))} /></Row>
      <Row path="recording.post_roll_seconds" label={tx('post_roll')} hint={tx('post_roll_hint')}><NumberField label={tx('post_roll')} disabled={r.mode !== 'motion'} value={r.post_roll_seconds} min={0} max={600} unit={tx('seconds_unit')} onChange={(v) => set('recording.post_roll_seconds', Math.round(v))} /></Row>
      <Row path="motion.threshold" label={tx('threshold')} hint={tx('threshold_hint')}><Slider label={tx('threshold')} min={0.01} max={1} step={0.005} value={toScale(m.threshold)} text={`${(m.threshold * 100).toFixed(2)}%`} onChange={(x) => set('motion.threshold', Number((x * x * 0.1).toFixed(5)))} /><span className="num right pct">{(m.threshold * 100).toFixed(2)}%</span></Row>
      <Row path="motion.hold_ms" label={tx('motion_hold')} hint={tx('motion_hold_hint')}><NumberField label={tx('motion_hold')} value={m.hold_ms / 1000} min={0} max={60} step={0.5} unit={tx('seconds_unit')} onChange={(v) => set('motion.hold_ms', Math.round(v * 1000))} /></Row>
      <h2 className="pane-title">{tx('motion_now')}<span className="grow" /><MotionMeter /></h2>
      <MotionGraph threshold={m.threshold} />
    </div>
    <div className="side-col">{saved.camera.device && <Preview width={s.camera.width} height={s.camera.height} />}<Capacity /></div>
  </>;
}
function VisionTab() {
  const tx = useT();
  const { s, set, saved, errors } = useForm(), v = s.vision, px = v.min_face_px;
  const [picked, pick] = useState<number | null>(null), selected = picked !== null && picked < v.ignore.length ? picked : null;
  const ignore = { value: v.ignore, onChange: (r: typeof v.ignore) => set('vision.ignore', r), selected, onSelect: pick };
  return <>
    <div className="form-col">
      <Row path="vision.enabled" label={tx('face_recognition')} hint={v.enabled ? undefined : tx('vision_hint')}><Checkbox checked={v.enabled} onChange={(x) => set('vision.enabled', x)}>{tx('enabled')}</Checkbox></Row>
      <Row path="vision.match_threshold" label={tx('match_level')} hint={tx('match_hint')}><Slider label={tx('match_level')} min={0.2} max={0.8} step={0.005} value={v.match_threshold} text={`${(v.match_threshold * 100).toFixed(1)}%`} onChange={(x) => set('vision.match_threshold', Number(x.toFixed(3)))} /><span className="num right pct">{(v.match_threshold * 100).toFixed(1)}%</span></Row>
      <Row path="vision.min_face_px" label={tx('min_face')} hint={tx('min_face_hint')}><NumberField label={tx('min_face')} value={px} min={16} max={400} step={4} unit="px" onChange={(x) => set('vision.min_face_px', Math.round(x))} /></Row>
      <Row path="vision.fps" label={tx('analysis_rate')} hint={tx('analysis_hint')}><NumberField label={tx('analysis_rate')} value={v.fps} min={1} max={30} unit="fps" onChange={(x) => set('vision.fps', Math.round(x))} /></Row>
      <Row path="vision.threads" label={tx('cpu_threads')}><NumberField label={tx('cpu_threads')} value={v.threads} min={1} max={64} onChange={(x) => set('vision.threads', Math.round(x))} /></Row>
      <Row path="vision.ignore" label={tx('ignore_areas')} hint={tx('ignore_hint')}><IgnoreTools {...ignore} /></Row>
      <Row path="vision.track_timeout_ms" label={tx('track_timeout')} hint={tx('track_timeout_hint')}><NumberField label={tx('track_timeout')} value={v.track_timeout_ms / 1000} min={0.2} max={60} step={0.5} unit={tx('seconds_unit')} onChange={(x) => set('vision.track_timeout_ms', Math.round(x * 1000))} /></Row>
    </div>
    <div className="side-col">{saved.camera.device && <Preview width={s.camera.width} height={s.camera.height}><DoorMark value={s.camera.door} /><IgnoreEditor {...ignore} wrong={(i) => !!errors[`vision.ignore.${i}`]} /><div className="min-face" style={{ width: `${(px / s.camera.width) * 100}%`, height: `${(px / s.camera.height) * 100}%` }}><span className="num">{px}px</span></div></Preview>}</div>
  </>;
}

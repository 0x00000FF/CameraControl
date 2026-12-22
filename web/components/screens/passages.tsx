'use client';
import { nameOf, type MessageKey, useT } from '@/lib/i18n';
import { useRouter, useSearchParams } from 'next/navigation';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { download } from '@/lib/api';
import { changes, useDirectory } from '@/lib/directory';
import { useEvent } from '@/lib/events';
import { usePaged } from '@/lib/query';
import { SegmentPlayer, type PlaybackState } from '@/lib/segment-player';
import { useStore } from '@/lib/store';
import { dayStart, fDate, fPct, fSpan, fStamp, fTime, fTimeMs, fWeekday, iso, ms, now } from '@/lib/time';
import { DIRECTION_KEY, KIND_KEY, kindOf, type Direction, type Kind, type Passage } from '@/lib/types';
import { PassageDetail } from '../passage-detail';
import { Face, Labels, useLabelOptions, usePersonOptions } from '../people-bits';
import { Button, cx, RadioGroup, Slider } from '../ui/controls';
import { DateTimeField } from '../ui/datetime';
import { Select } from '../ui/select';
import { toast, toastError } from '../ui/toast';
import { VirtualGrid } from '../ui/virtual';
import { passageId } from './live';

type Range = 'today' | 'yesterday' | '7d' | '31d' | 'all' | 'custom';
const RANGES = [['today', 'today'], ['yesterday', 'yesterday'], ['7d', 'days_7'], ['31d', 'days_31'], ['all', 'all'], ['custom', 'custom']] as const satisfies readonly (readonly [Range, MessageKey])[];
function rangeOf(r: Range): { from: number | null; to: number | null } {
  const t = now();
  return r === 'today' ? { from: dayStart(t), to: null } : r === 'yesterday' ? { from: dayStart(t, -1), to: dayStart(t) } : r === '7d' ? { from: dayStart(t, -6), to: null } : r === '31d' ? { from: dayStart(t, -30), to: null } : { from: null, to: null };
}

export function Passages() {
  const tx = useT();
  const params = useSearchParams(), router = useRouter();
  const [range, setRange] = useState<Range>('7d'), [span, setSpan] = useState(() => rangeOf('7d'));
  const [people, setPeople] = useState<number[]>(() => { const p = Number(params.get('person')); return p ? [p] : []; });
  const [labels, setLabels] = useState<number[]>([]), [direction, setDirection] = useState<Direction | ''>(''), [kind, setKind] = useState<Kind | ''>('');
  const [text, setText] = useState(''), [q, setQ] = useState('');
  const [pick, setPick] = useState<number | null>(null), [fresh, setFresh] = useState(0), [saving, setSaving] = useState(false);
  const personOptions = usePersonOptions(), labelOptions = useLabelOptions(), { byId } = useDirectory(), change = useStore(changes);
  useEffect(() => { const t = setTimeout(() => setQ(text.trim()), 250); return () => clearTimeout(t); }, [text]);

  const query = useMemo(() => ({ from: span.from && iso(span.from), to: span.to && iso(span.to), person_id: people, label_id: labels, direction, kind, q }), [span, people, labels, direction, kind, q]);
  const list = usePaged<Passage>('passages', query, 100);
  const { setItems, reload } = list;
  useEffect(() => { if (change) reload(); }, [change, reload]);
  useEvent('passage', () => { if (!span.to || span.to > now()) setFresh((n) => n + 1); });
  const chosen = useMemo(() => list.items.find((x) => x.id === pick), [list.items, pick]);
  const refresh = () => { setFresh(0); reload(); };
  const filtered = people.length || labels.length || direction || kind || text || range !== '7d';
  const update = useCallback((p: Passage) => setItems((l) => l.map((x) => (x.id === p.id ? p : x))), [setItems]);
  const csv = async () => { setSaving(true); try { await download('passages.csv', { ...query, lang: tx.locale }, tx('csv_name', { stamp: fStamp(now()) })); toast(tx('csv_saved')); } catch (e) { toastError(e); } finally { setSaving(false); } };
  const custom = span.from !== null || span.to !== null ? { from: span.from ?? dayStart(now(), -30), to: span.to ?? now() } : { from: dayStart(now()), to: now() };

  return (
    <div className="split passages-screen">
      <section className="pane">
        <div className="bar" role="search" aria-label={tx('filter_log')}>
          <RadioGroup<Range> label={tx('period')} value={range} options={RANGES.map(([value, k]) => ({ value, label: tx(k) }))} onChange={(r) => { setRange(r); setSpan(r === 'custom' ? custom : rangeOf(r)); }} />
          {range === 'custom' && <><DateTimeField label={tx('from')} value={custom.from} onChange={(from) => setSpan({ ...custom, from })} /><DateTimeField label={tx('to')} value={custom.to} onChange={(to) => setSpan({ ...custom, to })} />{custom.to <= custom.from && <span className="bad">{tx('range_invalid')}</span>}</>}
          <Select multiple label={tx('person')} search placeholder={tx('all_people')} options={personOptions} value={people} onChange={setPeople} />
          <Select multiple label={tx('label')} placeholder={tx('all_labels')} options={labelOptions} value={labels} onChange={setLabels} />
          <Select<Direction | ''> label={tx('direction')} value={direction} onChange={setDirection} options={[{ value: '', label: tx('all_directions') }, ...(['in', 'out', 'unknown'] as const).map((d) => ({ value: d, label: tx(DIRECTION_KEY[d]) }))]} />
          <Select<Kind | ''> label={tx('kind')} value={kind} onChange={setKind} options={[{ value: '', label: tx('all_kinds') }, ...(['registered', 'unregistered', 'noface'] as const).map((k) => ({ value: k, label: tx(KIND_KEY[k]) }))]} />
          <input className="find" type="text" aria-label={tx('search_text')} placeholder={tx('search_hint')} value={text} onChange={(e) => setText(e.target.value)} />
          {filtered && <Button kind="ghost" icon="reset" onClick={() => { setRange('7d'); setSpan(rangeOf('7d')); setPeople([]); setLabels([]); setDirection(''); setKind(''); setText(''); }}>{tx('reset')}</Button>}
          <span className="grow" />
          {fresh > 0 && <Button kind="primary" onClick={refresh}>{tx('show_new', { n: fresh })}</Button>}
          <Button icon="down" busy={saving} onClick={() => void csv()}>CSV</Button>
        </div>
        <VirtualGrid label="passages" className="h28 table" rowHeight={28} items={list.items} rowId={passageId} selected={pick} onSelect={(x) => setPick(x.id)} more={list.hasMore} onEnd={list.more}
          onOpen={(x) => router.push(`/recordings?t=${encodeURIComponent(x.started_at)}`)}
          empty={list.error ?? (list.loading ? tx('loading') : tx('no_match'))}
          head={[tx('time'), tx('direction'), tx('face'), tx('name'), tx('label'), tx('kind'), tx('similarity'), tx('quality'), tx('stay'), tx('note')].map((h) => <span role="columnheader" key={h}>{h}</span>)}
          row={(x) => { const t = ms(x.started_at), k = kindOf(x.person); return <>
            <span role="gridcell" className="num">{fDate(t)} <span className="dim">{fWeekday(t)}</span> {fTime(t)}</span>
            <span role="gridcell" className={cx('dir', x.direction)}>{tx(DIRECTION_KEY[x.direction])}</span>
            <span role="gridcell"><Face url={x.face_url} person={x.person} kind={k} /></span>
            <span role="gridcell" className="cut" title={x.person ? nameOf(x.person) : undefined}>{x.person ? nameOf(x.person) : '-'}</span>
            <span role="gridcell">{x.person && <Labels compact personId={x.person.id} labels={byId.get(x.person.id)?.labels ?? x.person.labels} />}</span>
            <span role="gridcell" className={k}>{tx(KIND_KEY[k])}</span>
            <span role="gridcell" className="num right">{fPct(x.similarity)}</span>
            <span role="gridcell" className="num right">{fPct(x.face_quality, 0)}</span>
            <span role="gridcell" className="num right">{fSpan(ms(x.ended_at) - t)}</span>
            <span role="gridcell" className="cut dim" title={x.note ?? undefined}>{x.note}</span>
          </>; }} />
        <p className="foot num">{tx('shown_count', { n: list.items.length, more: list.hasMore ? '+' : '' })}</p>
      </section>
      <aside className="side wide">
        {chosen ? <PassageDetail key={chosen.id} passage={chosen} onChange={update} onDelete={(id) => { setItems((l) => l.filter((x) => x.id !== id)); setPick(null); }}
          media={<Media passage={chosen} />} actions={<Button icon="film" onClick={() => router.push(`/recordings?t=${encodeURIComponent(chosen.started_at)}`)}>{tx('show_in_recording')}</Button>} />
          : <div className="empty">{tx('pick_passage')}</div>}
      </aside>
    </div>
  );
}

function Media({ passage: x }: { passage: Passage }) {
  const tx = useT();
  const [tab, setTab] = useState<'shot' | 'clip'>('shot');
  return (
    <div className="media">
      {tab === 'shot' ? <img className="shot" src={x.snapshot_url} alt={tx('passage_scene')} /> : <Clip from={ms(x.started_at) - 3000} to={ms(x.ended_at) + 3000} />}
      <RadioGroup label={tx('view')} value={tab} options={[{ value: 'shot', label: tx('picture') }, { value: 'clip', label: tx('video') }]} onChange={setTab} />
    </div>
  );
}
/** Playback of one passage, a few seconds either side. */
function Clip({ from, to }: { from: number; to: number }) {
  const tx = useT();
  const a = useRef<HTMLVideoElement>(null), b = useRef<HTMLVideoElement>(null), player = useRef<SegmentPlayer | null>(null);
  const [s, setS] = useState<PlaybackState | null>(null), [t, setT] = useState(from), [missing, setMissing] = useState(false);
  useEffect(() => {
    const p = (player.current = new SegmentPlayer(a.current!, b.current!, setS));
    let gone = false;
    const begin = async () => {
      // The passage itself matters; the lead-in may not have been recorded.
      const at = (await p.covers(from)) ? from : (await p.covers(from + 3000)) ? from + 3000 : null;
      if (gone) return;
      if (at === null) setMissing(true); else void p.seek(at, true);
    };
    void begin();
    const timer = setInterval(() => { const n = p.time(); if (n === null) return; setT(n); if (n >= to && p.state.playing) p.pause(); }, 100);
    return () => { gone = true; clearInterval(timer); p.destroy(); };
  }, [from, to]);
  const toggle = () => { if (t >= to - 50) void player.current?.seek(from, true); else player.current?.toggle(); };
  const at = Math.min(to, Math.max(from, t));
  return (
    <div className="clip">
      <div className="stage recorded" onClick={toggle}>
        <video ref={a} className="of-rec" data-front="1" muted playsInline /><video ref={b} className="of-rec" muted playsInline aria-hidden="true" />
        {(missing || s?.error) && <div className="message"><p>{missing ? tx('no_moment') : s?.error?.()}</p></div>}
      </div>
      <div className="clip-bar"><Button kind="ghost" icon={s?.playing ? 'pause' : 'play'} aria-label={s?.playing ? tx('pause') : tx('play')} disabled={missing} onClick={toggle} /><Slider label={tx('position')} min={0} max={to - from} step={100} value={at - from} text={fTimeMs(at)} onChange={(v) => void player.current?.seek(from + v)} /><span className="num">{fTimeMs(at)}</span></div>
    </div>
  );
}

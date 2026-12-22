'use client';
import { useRouter, useSearchParams } from 'next/navigation';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { download } from '@/lib/api';
import { changes, useDirectory } from '@/lib/directory';
import { useEvent } from '@/lib/events';
import { usePaged } from '@/lib/query';
import { SegmentPlayer, type PlaybackState } from '@/lib/segment-player';
import { useStore } from '@/lib/store';
import { dayStart, fDate, fPct, fSpan, fStamp, fTime, fTimeMs, fWeekday, iso, ms, now } from '@/lib/time';
import { DIRECTION_TEXT, KIND_TEXT, kindOf, type Direction, type Kind, type Passage } from '@/lib/types';
import { PassageDetail } from '../passage-detail';
import { Face, Labels, useLabelOptions, usePersonOptions } from '../people-bits';
import { Button, cx, RadioGroup, Slider } from '../ui/controls';
import { DateTimeField } from '../ui/datetime';
import { Select } from '../ui/select';
import { toast, toastError } from '../ui/toast';
import { VirtualGrid } from '../ui/virtual';
import { passageId } from './live';

type Range = 'today' | 'yesterday' | '7d' | '31d' | 'all' | 'custom';
const RANGES: { value: Range; label: string }[] = [{ value: 'today', label: '오늘' }, { value: 'yesterday', label: '어제' }, { value: '7d', label: '7일' }, { value: '31d', label: '31일' }, { value: 'all', label: '전체' }, { value: 'custom', label: '직접' }];
function rangeOf(r: Range): { from: number | null; to: number | null } {
  const t = now();
  return r === 'today' ? { from: dayStart(t), to: null } : r === 'yesterday' ? { from: dayStart(t, -1), to: dayStart(t) } : r === '7d' ? { from: dayStart(t, -6), to: null } : r === '31d' ? { from: dayStart(t, -30), to: null } : { from: null, to: null };
}

export function Passages() {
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
  const csv = async () => { setSaving(true); try { await download('passages.csv', query, `출입기록-${fStamp(now())}.csv`); toast('CSV 저장'); } catch (e) { toastError(e); } finally { setSaving(false); } };
  const custom = span.from !== null || span.to !== null ? { from: span.from ?? dayStart(now(), -30), to: span.to ?? now() } : { from: dayStart(now()), to: now() };

  return (
    <div className="split passages-screen">
      <section className="pane">
        <div className="bar" role="search" aria-label="출입 기록 거르기">
          <RadioGroup<Range> label="기간" value={range} options={RANGES} onChange={(r) => { setRange(r); setSpan(r === 'custom' ? custom : rangeOf(r)); }} />
          {range === 'custom' && <><DateTimeField label="시작" value={custom.from} onChange={(from) => setSpan({ ...custom, from })} /><DateTimeField label="끝" value={custom.to} onChange={(to) => setSpan({ ...custom, to })} />{custom.to <= custom.from && <span className="bad">끝이 시작보다 빠릅니다</span>}</>}
          <Select multiple label="인물" search placeholder="인물 전체" options={personOptions} value={people} onChange={setPeople} />
          <Select multiple label="라벨" placeholder="라벨 전체" options={labelOptions} value={labels} onChange={setLabels} />
          <Select<Direction | ''> label="방향" value={direction} onChange={setDirection} options={[{ value: '', label: '방향 전체' }, ...(['in', 'out', 'unknown'] as const).map((d) => ({ value: d, label: DIRECTION_TEXT[d] }))]} />
          <Select<Kind | ''> label="구분" value={kind} onChange={setKind} options={[{ value: '', label: '구분 전체' }, ...(['registered', 'unregistered', 'noface'] as const).map((k) => ({ value: k, label: KIND_TEXT[k] }))]} />
          <input className="find" type="text" aria-label="이름, 라벨, 메모 검색" placeholder="이름, 라벨, 메모" value={text} onChange={(e) => setText(e.target.value)} />
          {filtered && <Button kind="ghost" icon="reset" onClick={() => { setRange('7d'); setSpan(rangeOf('7d')); setPeople([]); setLabels([]); setDirection(''); setKind(''); setText(''); }}>초기화</Button>}
          <span className="grow" />
          {fresh > 0 && <Button kind="primary" onClick={refresh}>새 기록 {fresh}건 보기</Button>}
          <Button icon="down" busy={saving} onClick={() => void csv()}>CSV</Button>
        </div>
        <VirtualGrid label="passages" className="h28 table" rowHeight={28} items={list.items} rowId={passageId} selected={pick} onSelect={(x) => setPick(x.id)} more={list.hasMore} onEnd={list.more}
          onOpen={(x) => router.push(`/recordings?t=${encodeURIComponent(x.started_at)}`)}
          empty={list.error ?? (list.loading ? '불러오는 중' : '조건에 맞는 출입 기록이 없습니다')}
          head={['시각', '방향', '얼굴', '이름', '라벨', '구분', '유사도', '품질', '체류', '메모'].map((h) => <span role="columnheader" key={h}>{h}</span>)}
          row={(x) => { const t = ms(x.started_at), k = kindOf(x.person); return <>
            <span role="gridcell" className="num">{fDate(t)} <span className="dim">{fWeekday(t)}</span> {fTime(t)}</span>
            <span role="gridcell" className={cx('dir', x.direction)}>{DIRECTION_TEXT[x.direction]}</span>
            <span role="gridcell"><Face url={x.face_url} person={x.person} kind={k} /></span>
            <span role="gridcell" className="cut" title={x.person?.name}>{x.person?.name ?? '-'}</span>
            <span role="gridcell">{x.person && <Labels compact personId={x.person.id} labels={byId.get(x.person.id)?.labels ?? x.person.labels} />}</span>
            <span role="gridcell" className={k}>{KIND_TEXT[k]}</span>
            <span role="gridcell" className="num right">{fPct(x.similarity)}</span>
            <span role="gridcell" className="num right">{fPct(x.face_quality, 0)}</span>
            <span role="gridcell" className="num right">{fSpan(ms(x.ended_at) - t)}</span>
            <span role="gridcell" className="cut dim" title={x.note ?? undefined}>{x.note}</span>
          </>; }} />
        <p className="foot num">{list.items.length}{list.hasMore ? '+' : ''}건 표시</p>
      </section>
      <aside className="side wide">
        {chosen ? <PassageDetail key={chosen.id} passage={chosen} onChange={update} onDelete={(id) => { setItems((l) => l.filter((x) => x.id !== id)); setPick(null); }}
          media={<Media passage={chosen} />} actions={<Button icon="film" onClick={() => router.push(`/recordings?t=${encodeURIComponent(chosen.started_at)}`)}>녹화에서 보기</Button>} />
          : <div className="empty">기록을 고르면 사진과 영상이 여기에 나옵니다. 위아래 화살표로 넘길 수 있습니다.</div>}
      </aside>
    </div>
  );
}

function Media({ passage: x }: { passage: Passage }) {
  const [tab, setTab] = useState<'shot' | 'clip'>('shot');
  return (
    <div className="media">
      {tab === 'shot' ? <img className="shot" src={x.snapshot_url} alt="출입 순간 화면" /> : <Clip from={ms(x.started_at) - 3000} to={ms(x.ended_at) + 3000} />}
      <RadioGroup label="보기" value={tab} options={[{ value: 'shot', label: '사진' }, { value: 'clip', label: '영상' }]} onChange={setTab} />
    </div>
  );
}
/** Playback of one passage, a few seconds either side. */
function Clip({ from, to }: { from: number; to: number }) {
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
        {(missing || s?.error) && <div className="message"><p>{missing ? '이 순간의 녹화가 없습니다. 방금 전이라면 아직 저장 중일 수 있습니다.' : s?.error}</p></div>}
      </div>
      <div className="clip-bar"><Button kind="ghost" icon={s?.playing ? 'pause' : 'play'} aria-label={s?.playing ? '일시정지' : '재생'} disabled={missing} onClick={toggle} /><Slider label="재생 위치" min={0} max={to - from} step={100} value={at - from} text={fTimeMs(at)} onChange={(v) => void player.current?.seek(from + v)} /><span className="num">{fTimeMs(at)}</span></div>
    </div>
  );
}

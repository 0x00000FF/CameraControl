'use client';
import { nameOf, useT } from '@/lib/i18n';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useEvent } from '@/lib/events';
import { usePaged } from '@/lib/query';
import { Stage } from '@/lib/stage';
import { changes } from '@/lib/directory';
import { useStore } from '@/lib/store';
import { fDate, fMonthDay, fPct, fTime, ms, now } from '@/lib/time';
import { DIRECTION_KEY, kindOf, type Passage } from '@/lib/types';
import { PassageDetail } from '../passage-detail';
import { Chip, Face } from '../people-bits';
import { Player, type PlayerHandle } from '../player';
import { Button, cx } from '../ui/controls';
import { VirtualGrid } from '../ui/virtual';

const NONE = {};
export const passageId = (x: Passage) => x.id;

export function Live() {
  const tx = useT();
  const [stage] = useState(() => new Stage(true));
  const player = useRef<PlayerHandle>(null);
  const list = usePaged<Passage>('passages', NONE, 60);
  const change = useStore(changes);
  const [pick, setPick] = useState<number | null>(null), [unsaved, setUnsaved] = useState<number | null>(null);
  const { setItems, reload } = list;
  useEffect(() => { if (change) reload(); }, [change, reload]);
  useEvent('passage', ({ passage }) => setItems((l) => (l.some((x) => x.id === passage.id) ? l : [passage, ...l])));
  const chosen = useMemo(() => list.items.find((x) => x.id === pick), [list.items, pick]);
  const today = fDate(now());
  const play = async (x: Passage) => { const ok = await player.current?.goto(ms(x.started_at) - 2000, true); setUnsaved(ok ? null : x.id); };
  const change1 = useCallback((p: Passage) => setItems((l) => l.map((x) => (x.id === p.id ? p : x))), [setItems]);
  return (
    <div className="split live-screen">
      <Player ref={player} stage={stage} span={3 * 3_600_000} />
      <aside className="side">
        <h2 className="pane-title">{tx('latest_passages')}</h2>
        <VirtualGrid label="recent" className="h44 recent" rowHeight={44} items={list.items} rowId={passageId} selected={pick} more={list.hasMore} onEnd={list.more}
          onSelect={(x) => { setPick(x.id); void play(x); }} empty={list.error ?? (list.loading ? tx('loading') : tx('no_passages_yet'))}
          onKey={(e) => { if (e.key === 'Escape') { setPick(null); stage.goLive(); } }}
          row={(x) => { const t = ms(x.started_at), day = fDate(t); return <>
            <span role="gridcell"><Face url={x.face_url} person={x.person} kind={kindOf(x.person)} /></span>
            <span role="gridcell" className="grow two"><b className={cx('cut', kindOf(x.person))}>{x.person ? nameOf(x.person) : tx('no_face')}</b><span className="chips">{x.person?.labels.map((l) => <Chip key={l.id} label={l} />)}{x.note && <span className="dim cut">{x.note}</span>}</span></span>
            <span role="gridcell" className={cx('dir', x.direction)}>{tx(DIRECTION_KEY[x.direction])}</span>
            <span role="gridcell" className="two right num"><span>{day === today ? '' : `${fMonthDay(t)} `}{fTime(t)}</span><span className="dim">{x.similarity === null ? '' : `${fPct(x.similarity, 0)}%`}</span></span>
          </>; }} />
        {chosen && <PassageDetail key={chosen.id} passage={chosen} media={unsaved === chosen.id ? undefined : <></>} onChange={change1} onDelete={(id) => { setItems((l) => l.filter((x) => x.id !== id)); setPick(null); }}
          actions={<><Button icon="play" onClick={() => void play(chosen)}>{tx('replay')}</Button><Button icon="close" onClick={() => { setPick(null); stage.goLive(); }}>{tx('back_to_live')}</Button></>} />}
      </aside>
    </div>
  );
}

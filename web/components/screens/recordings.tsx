'use client';
import { nameOf, useT } from '@/lib/i18n';
import { useRouter, useSearchParams } from 'next/navigation';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useQuery } from '@/lib/query';
import { Stage } from '@/lib/stage';
import { fMonthDay, fTime, fWeekday, parseWall } from '@/lib/time';
import type { Layer, Mark } from '@/lib/timeline-data';
import { DIRECTION_KEY, type Passage } from '@/lib/types';
import { PassageDetail } from '../passage-detail';
import { Face } from '../people-bits';
import { Player, type PlayerHandle } from '../player';
import { cx } from '../ui/controls';
import { VirtualGrid } from '../ui/virtual';

const markId = (m: Mark) => m.id;

export function Recordings() {
  const tx = useT();
  const [stage] = useState(() => new Stage(false));
  const player = useRef<PlayerHandle>(null);
  const params = useSearchParams(), router = useRouter(), at = params.get('t');
  const [layer, setLayer] = useState<Layer | null>(null);
  const [pick, setPick] = useState<number | null>(null), [near, setNear] = useState<number | null>(null);
  const items = useMemo(() => (layer ? [...layer.passages].reverse() : []), [layer]);
  const detail = useQuery<Passage>(pick === null ? null : `passages/${pick}`);
  const start = useRef(false);

  useEffect(() => {
    if (!at) return;
    const t = Date.parse(at) || parseWall(at);
    if (t) { start.current = true; void player.current?.goto(t - 2000, true); }
    router.replace('/recordings');
  }, [at, router]);
  // Without a given moment, stand still at the start of the newest recording.
  useEffect(() => {
    if (start.current || !layer) return;
    start.current = true;
    const last = layer.recordings.at(-1);
    if (last) void player.current?.goto(Math.max(last.s, last.e - 60_000), false);
  }, [layer]);
  // Follow playback in the list.
  useEffect(() => {
    const timer = setInterval(() => { const t = stage.time(); if (t !== null) setNear(items.find((m) => m.s <= t + 2100)?.id ?? null); }, 500);
    return () => clearInterval(timer);
  }, [items, stage]);

  const x = detail.data?.id === pick ? detail.data : undefined;
  return (
    <div className="split">
      <Player ref={player} stage={stage} span={86_400_000} onData={setLayer} />
      <aside className="side">
        <h2 className="pane-title">{tx('passages')} <span className="num">{items.length}</span></h2>
        <VirtualGrid label="marks" className="h28 marks" rowHeight={28} items={items} rowId={markId} selected={pick ?? near} reveal={near} onSelect={(m) => { setPick(m.id); void player.current?.goto(m.s - 2000, true); }}
          empty={layer ? tx('no_passages_here') : tx('loading')}
          row={(m) => <>
            <span role="gridcell" className={cx('num', m.id === near && 'now')}>{fMonthDay(m.s)} {fWeekday(m.s)} {fTime(m.s)}</span>
            <span role="gridcell"><Face url={m.personId === null ? null : `/api/passages/${m.id}/face.jpg`} person={m.personId === null ? null : { id: m.personId, name: m.name, temp_no: m.temp_no }} kind={m.personId === null ? 'noface' : m.registered ? 'registered' : 'unregistered'} /></span>
            <span role="gridcell" className={cx('grow cut', m.personId === null ? 'noface' : m.registered ? 'registered' : 'unregistered')}>{m.personId === null ? tx('no_face') : nameOf(m)}</span>
            <span role="gridcell" className={cx('dir', m.direction)}>{tx(DIRECTION_KEY[m.direction])}</span>
          </>} />
        {x && <PassageDetail key={x.id} passage={x} media={<></>} onChange={(p) => detail.setData(() => p)} onDelete={() => setPick(null)} />}
      </aside>
    </div>
  );
}

'use client';
import { useRouter, useSearchParams } from 'next/navigation';
import { useMemo, useState } from 'react';
import { useDirectory } from '@/lib/directory';
import { fDate, fShort, fSpan, ms, now } from '@/lib/time';
import type { Person } from '@/lib/types';
import { Face, Labels, useLabelOptions, windows } from '../people-bits';
import { PersonDetail, RegisterModal } from '../person';
import { Button } from '../ui/controls';
import { Select } from '../ui/select';
import { VirtualGrid } from '../ui/virtual';

const id = (p: Person) => p.id;
type Sort = 'name' | 'recent' | 'count';

export function People() {
  const { people, loaded } = useDirectory();
  const params = useSearchParams(), router = useRouter(), pick = Number(params.get('id')) || null;
  const [q, setQ] = useState(''), [labels, setLabels] = useState<number[]>([]), [sort, setSort] = useState<Sort>('recent'), [adding, setAdding] = useState(false);
  const options = useLabelOptions();
  const go = (n: number | null) => router.replace(n ? `/people?id=${n}` : '/people', { scroll: false });
  const [known, unknown] = useMemo(() => {
    const s = q.trim().toLowerCase();
    const seen = (p: Person) => (p.last_seen_at ? ms(p.last_seen_at) : 0);
    const list = people
      .filter((p) => (!s || [p.name, p.note ?? '', ...p.labels.map((l) => l.name)].some((x) => x.toLowerCase().includes(s))) && (!labels.length || p.labels.some((l) => labels.includes(l.id))))
      .sort((a, b) => (sort === 'name' ? 0 : sort === 'recent' ? seen(b) - seen(a) : b.passage_count - a.passage_count) || a.name.localeCompare(b.name, 'ko', { numeric: true }));
    return [list.filter((p) => p.registered), list.filter((p) => !p.registered)];
  }, [people, q, labels, sort]);
  const none = (what: string) => (loaded ? (q || labels.length ? '조건에 맞는 인물이 없습니다' : what) : '불러오는 중');
  return (
    <div className="split people-screen">
      <section className="pane">
        <div className="bar">
          <input className="find" type="text" aria-label="이름, 라벨, 메모 검색" placeholder="이름, 라벨, 메모" value={q} onChange={(e) => setQ(e.target.value)} />
          <Select multiple label="라벨" placeholder="라벨 전체" options={options} value={labels} onChange={setLabels} />
          <Select<Sort> label="정렬" value={sort} onChange={setSort} options={[{ value: 'recent', label: '최근 출입순' }, { value: 'count', label: '출입 많은 순' }, { value: 'name', label: '이름순' }]} />
          <span className="grow" />
          <Button icon="search" onClick={() => windows.set({ kind: 'search' })}>사진으로 찾기</Button>
          <Button icon="tag" onClick={() => windows.set({ kind: 'labels' })}>라벨 관리</Button>
          <Button kind="primary" icon="plus" onClick={() => setAdding(true)}>인물 등록</Button>
        </div>
        <div className="two-lists">
          <section><h2 className="pane-title registered">등록 <span className="num">{known.length}</span></h2>
            <VirtualGrid label="registered" className="h36 people-table" rowHeight={36} items={known} rowId={id} selected={pick} reveal={pick} onSelect={(p) => go(p.id)} empty={none('등록된 인물이 없습니다')}
              head={['얼굴', '이름', '라벨', '얼굴수', '출입', '최근 출입', '등록일'].map((h) => <span role="columnheader" key={h}>{h}</span>)}
              row={(p) => <>
                <span role="gridcell"><Face url={p.face_url} person={p} kind="registered" onOpen={go} /></span>
                <span role="gridcell" className="two"><b className="cut" title={p.name}>{p.name}</b>{p.note && <span className="dim cut">{p.note}</span>}</span>
                <span role="gridcell"><Labels compact personId={p.id} labels={p.labels} /></span>
                <span role="gridcell" className="num right">{p.face_count}</span><span role="gridcell" className="num right">{p.passage_count}</span>
                <span role="gridcell" className="num">{p.last_seen_at ? fShort(ms(p.last_seen_at)) : '-'}</span><span role="gridcell" className="num dim">{fDate(ms(p.created_at))}</span>
              </>} /></section>
          <section><h2 className="pane-title unregistered">미등록 <span className="num">{unknown.length}</span></h2>
            <VirtualGrid label="unregistered" className="h36 unknown-table" rowHeight={36} items={unknown} rowId={id} selected={pick} reveal={pick} onSelect={(p) => go(p.id)} empty={none('미등록 인물이 없습니다')}
              head={['얼굴', '이름', '라벨', '출입', '최근 출입', '파기까지'].map((h) => <span role="columnheader" key={h}>{h}</span>)}
              row={(p) => <>
                <span role="gridcell"><Face url={p.face_url} person={p} kind="unregistered" onOpen={go} /></span><span role="gridcell" className="cut">{p.name}</span>
                <span role="gridcell"><Labels compact personId={p.id} labels={p.labels} /></span><span role="gridcell" className="num right">{p.passage_count}</span>
                <span role="gridcell" className="num">{p.last_seen_at ? fShort(ms(p.last_seen_at)) : '-'}</span><span role="gridcell" className="num dim">{p.expires_at ? fSpan(ms(p.expires_at) - now()) : '-'}</span>
              </>} /></section>
        </div>
      </section>
      <aside className="side wide">{pick ? <PersonDetail key={pick} id={pick} onOpen={go} onGone={(into) => go(into ?? null)} /> : <div className="empty">인물을 고르면 얼굴과 모든 출입 기록이 여기에 나옵니다.</div>}</aside>
      {adding && <RegisterModal onClose={() => setAdding(false)} onDone={go} />}
    </div>
  );
}

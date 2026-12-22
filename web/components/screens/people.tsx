'use client';
import { nameOf, useT } from '@/lib/i18n';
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
  const tx = useT();
  const { people, loaded } = useDirectory();
  const params = useSearchParams(), router = useRouter(), pick = Number(params.get('id')) || null;
  const [q, setQ] = useState(''), [labels, setLabels] = useState<number[]>([]), [sort, setSort] = useState<Sort>('recent'), [adding, setAdding] = useState(false);
  const options = useLabelOptions();
  const go = (n: number | null) => router.replace(n ? `/people?id=${n}` : '/people', { scroll: false });
  const [known, unknown] = useMemo(() => {
    const s = q.trim().toLowerCase();
    const seen = (p: Person) => (p.last_seen_at ? ms(p.last_seen_at) : 0);
    const list = people
      .filter((p) => (!s || [nameOf(p), p.note ?? '', ...p.labels.map((l) => l.name)].some((x) => x.toLowerCase().includes(s))) && (!labels.length || p.labels.some((l) => labels.includes(l.id))))
      .sort((a, b) => (sort === 'name' ? 0 : sort === 'recent' ? seen(b) - seen(a) : b.passage_count - a.passage_count) || nameOf(a).localeCompare(nameOf(b), tx.locale, { numeric: true }));
    return [list.filter((p) => p.registered), list.filter((p) => !p.registered)];
  }, [people, q, labels, sort, tx]);
  const none = (what: string) => (loaded ? (q || labels.length ? tx('no_people_match') : what) : tx('loading'));
  return (
    <div className="split people-screen">
      <section className="pane">
        <div className="bar">
          <input className="find" type="text" aria-label={tx('search_text')} placeholder={tx('search_hint')} value={q} onChange={(e) => setQ(e.target.value)} />
          <Select multiple label={tx('label')} placeholder={tx('all_labels')} options={options} value={labels} onChange={setLabels} />
          <Select<Sort> label={tx('sort')} value={sort} onChange={setSort} options={[{ value: 'recent', label: tx('by_recent') }, { value: 'count', label: tx('by_count') }, { value: 'name', label: tx('by_name') }]} />
          <span className="grow" />
          <Button icon="search" onClick={() => windows.set({ kind: 'search' })}>{tx('face_search')}</Button>
          <Button icon="tag" onClick={() => windows.set({ kind: 'labels' })}>{tx('manage_labels')}</Button>
          <Button kind="primary" icon="plus" onClick={() => setAdding(true)}>{tx('register_person')}</Button>
        </div>
        <div className="two-lists">
          <section><h2 className="pane-title registered">{tx('registered')} <span className="num">{known.length}</span></h2>
            <VirtualGrid label="registered" className="h36 people-table" rowHeight={36} items={known} rowId={id} selected={pick} reveal={pick} onSelect={(p) => go(p.id)} empty={none(tx('no_registered'))}
              head={[tx('face'), tx('name'), tx('label'), tx('face_count'), tx('passages'), tx('last_passage'), tx('registered_on')].map((h) => <span role="columnheader" key={h}>{h}</span>)}
              row={(p) => <>
                <span role="gridcell"><Face url={p.face_url} person={p} kind="registered" onOpen={go} /></span>
                <span role="gridcell" className="two"><b className="cut" title={nameOf(p)}>{nameOf(p)}</b>{p.note && <span className="dim cut">{p.note}</span>}</span>
                <span role="gridcell"><Labels compact personId={p.id} labels={p.labels} /></span>
                <span role="gridcell" className="num right">{p.face_count}</span><span role="gridcell" className="num right">{p.passage_count}</span>
                <span role="gridcell" className="num">{p.last_seen_at ? fShort(ms(p.last_seen_at)) : '-'}</span><span role="gridcell" className="num dim">{fDate(ms(p.created_at))}</span>
              </>} /></section>
          <section><h2 className="pane-title unregistered">{tx('unregistered')} <span className="num">{unknown.length}</span></h2>
            <VirtualGrid label="unregistered" className="h36 unknown-table" rowHeight={36} items={unknown} rowId={id} selected={pick} reveal={pick} onSelect={(p) => go(p.id)} empty={none(tx('no_unregistered'))}
              head={[tx('face'), tx('name'), tx('label'), tx('passages'), tx('last_passage'), tx('until_erased')].map((h) => <span role="columnheader" key={h}>{h}</span>)}
              row={(p) => <>
                <span role="gridcell"><Face url={p.face_url} person={p} kind="unregistered" onOpen={go} /></span><span role="gridcell" className="cut">{nameOf(p)}</span>
                <span role="gridcell"><Labels compact personId={p.id} labels={p.labels} /></span><span role="gridcell" className="num right">{p.passage_count}</span>
                <span role="gridcell" className="num">{p.last_seen_at ? fShort(ms(p.last_seen_at)) : '-'}</span><span role="gridcell" className="num dim">{p.expires_at ? fSpan(ms(p.expires_at) - now()) : '-'}</span>
              </>} /></section>
        </div>
      </section>
      <aside className="side wide">{pick ? <PersonDetail key={pick} id={pick} onOpen={go} onGone={(into) => go(into ?? null)} /> : <div className="empty">{tx('pick_person')}</div>}</aside>
      {adding && <RegisterModal onClose={() => setAdding(false)} onDone={go} />}
    </div>
  );
}

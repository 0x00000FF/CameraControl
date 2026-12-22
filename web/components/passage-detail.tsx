'use client';
import { nameOf, useT } from '@/lib/i18n';
import { useMemo, useState, type ReactNode } from 'react';
import { api } from '@/lib/api';
import { changed, useDirectory } from '@/lib/directory';
import { fDateTime, fPct, fSpan, fTimeMs, ms } from '@/lib/time';
import { DIRECTION_KEY, KIND_KEY, kindOf, type Direction, type Passage } from '@/lib/types';
import { integrityAt } from './integrity';
import { Face, Labels } from './people-bits';
import { Button, Checkbox, cx, RadioGroup } from './ui/controls';
import { Modal } from './ui/modal';
import { Select } from './ui/select';
import { toast, toastError } from './ui/toast';


/** One passage with its corrections. `media` replaces the snapshot, e.g. with playback. */
export function PassageDetail({ passage: x, onChange, onDelete, media, actions }: {
  passage: Passage; onChange: (p: Passage) => void; onDelete: (id: number) => void; media?: ReactNode; actions?: ReactNode;
}) {
  const tx = useT();
  const { people, byId } = useDirectory();
  const [note, setNote] = useState(x.note ?? '');
  const [asking, setAsking] = useState(false);
  const [move, setMove] = useState<number | null>(null);
  const [learn, setLearn] = useState(true);
  const patch = async (body: Record<string, unknown>) => {
    await api('PATCH', `passages/${x.id}`, { body });
    onChange(await api<Passage>('GET', `passages/${x.id}`));
    toast(tx('passage_updated'));
    void changed();
  };
  const kind = kindOf(x.person), target = move === null ? undefined : byId.get(move);
  const options = useMemo(() => [...people].sort((a, b) => Number(b.registered) - Number(a.registered) || nameOf(a).localeCompare(nameOf(b), tx.locale, { numeric: true })).map((p) => ({ value: p.id as number | null, label: nameOf(p), mark: <i className={cx('dot', p.registered ? 'registered' : 'unregistered')} /> })), [people, tx]);
  const labels = x.person ? (byId.get(x.person.id)?.labels ?? x.person.labels) : [];
  return (
    <section className="passage" aria-label={tx('passage_detail')}>
      {media ?? <img className="shot" src={x.snapshot_url} alt={tx('scene_at', { time: fDateTime(ms(x.started_at)) })} />}
      <header>
        <Face url={x.face_url} person={x.person} kind={kind} />
        <div className="grow">
          <h2 className="cut">{x.person ? nameOf(x.person) : tx('no_face')}</h2>
          <p><span className={`state ${kind}`}>{tx(KIND_KEY[kind])}</span>{x.person && <Labels personId={x.person.id} labels={labels} />}</p>
        </div>
        <span className={cx('dir big', x.direction)}>{tx(DIRECTION_KEY[x.direction])}</span>
      </header>
      <dl className="facts">
        <dt>{tx('time')}</dt><dd className="num">{fDateTime(ms(x.started_at))}</dd>
        <dt>{tx('ended')}</dt><dd className="num">{fTimeMs(ms(x.ended_at))} <span className="dim">({fSpan(ms(x.ended_at) - ms(x.started_at))})</span></dd>
        <dt>{tx('similarity')}</dt><dd className="num">{x.similarity === null ? '-' : `${fPct(x.similarity)}%`}</dd>
        <dt>{tx('face_quality')}</dt><dd className="num">{x.face_quality === null ? '-' : `${fPct(x.face_quality, 0)}%`}</dd>
      </dl>
      <div className="fix">
        <span>{tx('direction')}</span><RadioGroup<Direction> label={tx('direction')} value={x.direction} options={(['in', 'out', 'unknown'] as const).map((value) => ({ value, label: tx(DIRECTION_KEY[value]) }))} onChange={(d) => { if (d !== x.direction) patch({ direction: d }).catch(toastError); }} />
        <span>{tx('person')}</span><Select label={tx('person')} search options={options} value={x.person?.id ?? null} placeholder={tx('not_assigned')} onChange={(v) => { if (v !== null && v !== x.person?.id) { setLearn(!!x.face_url); setMove(v); } }} />
        <label htmlFor={`note${x.id}`}>{tx('note')}</label>
        <form className="input" onSubmit={(e) => { e.preventDefault(); patch({ note: note.trim() }).catch(toastError); }}><input id={`note${x.id}`} value={note} maxLength={500} placeholder={tx('no_note')} onChange={(e) => setNote(e.target.value)} />{note.trim() !== (x.note ?? '') && <Button type="submit" kind="primary">{tx('save')}</Button>}</form>
      </div>
      <footer>{actions}<Button icon="shield" onClick={() => { integrityAt(x.started_at).catch(toastError); }}>{tx('integrity')}</Button><span className="grow" /><Button kind="danger" icon="trash" onClick={() => setAsking(true)}>{tx('delete')}</Button></footer>
      {target && <Modal title={tx('fix_person')} submit={tx('change')} onClose={() => setMove(null)} onSubmit={async () => { await patch({ person_id: target.id, ...(learn && target.registered && x.face_url && { learn: true }) }); setMove(null); }}>
        <div className="merge"><div><Face url={x.face_url} person={null} kind={kind} /><b>{x.person ? nameOf(x.person) : tx('no_face')}</b></div><span aria-hidden="true">→</span><div><Face url={target.face_url} person={null} kind={target.registered ? 'registered' : 'unregistered'} /><b>{target.name}</b></div></div>
        {target.registered && x.face_url && <Checkbox checked={learn} onChange={setLearn}>{tx('learn_face', { name: nameOf(target) })}</Checkbox>}
      </Modal>}
      {asking && <Modal title={tx('delete_passage')} danger submit={tx('delete')} onClose={() => setAsking(false)} onSubmit={async () => { await api('DELETE', `passages/${x.id}`); setAsking(false); onDelete(x.id); toast(tx('passage_deleted')); void changed(); }}>
        <p>{tx.rich('delete_passage_text', { what: <b>{fDateTime(ms(x.started_at))} {x.person ? nameOf(x.person) : tx('no_face')} {tx(DIRECTION_KEY[x.direction])}</b> })}</p></Modal>}
    </section>
  );
}

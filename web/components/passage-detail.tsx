'use client';
import { useMemo, useState, type ReactNode } from 'react';
import { api } from '@/lib/api';
import { changed, useDirectory } from '@/lib/directory';
import { fDateTime, fPct, fSpan, fTimeMs, ms } from '@/lib/time';
import { DIRECTION_TEXT, KIND_TEXT, kindOf, type Direction, type Passage } from '@/lib/types';
import { integrityAt } from './integrity';
import { Face, Labels } from './people-bits';
import { Button, Checkbox, cx, RadioGroup } from './ui/controls';
import { Modal } from './ui/modal';
import { Select } from './ui/select';
import { toast, toastError } from './ui/toast';

const DIRECTIONS = (['in', 'out', 'unknown'] as const).map((value) => ({ value, label: DIRECTION_TEXT[value] }));

/** One passage with its corrections. `media` replaces the snapshot, e.g. with playback. */
export function PassageDetail({ passage: x, onChange, onDelete, media, actions }: {
  passage: Passage; onChange: (p: Passage) => void; onDelete: (id: number) => void; media?: ReactNode; actions?: ReactNode;
}) {
  const { people, byId } = useDirectory();
  const [note, setNote] = useState(x.note ?? '');
  const [asking, setAsking] = useState(false);
  const [move, setMove] = useState<number | null>(null);
  const [learn, setLearn] = useState(true);
  const patch = async (body: Record<string, unknown>) => {
    await api('PATCH', `passages/${x.id}`, { body });
    onChange(await api<Passage>('GET', `passages/${x.id}`));
    toast('출입 기록을 고쳤습니다');
    void changed();
  };
  const kind = kindOf(x.person), target = move === null ? undefined : byId.get(move);
  const options = useMemo(() => [...people].sort((a, b) => Number(b.registered) - Number(a.registered)).map((p) => ({ value: p.id as number | null, label: p.name, mark: <i className={cx('dot', p.registered ? 'registered' : 'unregistered')} /> })), [people]);
  const labels = x.person ? (byId.get(x.person.id)?.labels ?? x.person.labels) : [];
  return (
    <section className="passage" aria-label="출입 상세">
      {media ?? <img className="shot" src={x.snapshot_url} alt={`${fDateTime(ms(x.started_at))} 화면`} />}
      <header>
        <Face url={x.face_url} person={x.person} kind={kind} />
        <div className="grow">
          <h2 className="cut">{x.person?.name ?? '얼굴 없음'}</h2>
          <p><span className={`state ${kind}`}>{KIND_TEXT[kind]}</span>{x.person && <Labels personId={x.person.id} labels={labels} />}</p>
        </div>
        <span className={cx('dir big', x.direction)}>{DIRECTION_TEXT[x.direction]}</span>
      </header>
      <dl className="facts">
        <dt>시각</dt><dd className="num">{fDateTime(ms(x.started_at))}</dd>
        <dt>종료</dt><dd className="num">{fTimeMs(ms(x.ended_at))} <span className="dim">({fSpan(ms(x.ended_at) - ms(x.started_at))})</span></dd>
        <dt>유사도</dt><dd className="num">{x.similarity === null ? '-' : `${fPct(x.similarity)}%`}</dd>
        <dt>얼굴 품질</dt><dd className="num">{x.face_quality === null ? '-' : `${fPct(x.face_quality, 0)}%`}</dd>
      </dl>
      <div className="fix">
        <span>방향</span><RadioGroup<Direction> label="방향" value={x.direction} options={DIRECTIONS} onChange={(d) => { if (d !== x.direction) patch({ direction: d }).catch(toastError); }} />
        <span>인물</span><Select label="인물" search options={options} value={x.person?.id ?? null} placeholder="지정 안 됨" onChange={(v) => { if (v !== null && v !== x.person?.id) { setLearn(!!x.face_url); setMove(v); } }} />
        <label htmlFor={`note${x.id}`}>메모</label>
        <form className="input" onSubmit={(e) => { e.preventDefault(); patch({ note: note.trim() }).catch(toastError); }}><input id={`note${x.id}`} value={note} maxLength={500} placeholder="메모 없음" onChange={(e) => setNote(e.target.value)} />{note.trim() !== (x.note ?? '') && <Button type="submit" kind="primary">저장</Button>}</form>
      </div>
      <footer>{actions}<Button icon="shield" onClick={() => { integrityAt(x.started_at).catch(toastError); }}>무결성</Button><span className="grow" /><Button kind="danger" icon="trash" onClick={() => setAsking(true)}>삭제</Button></footer>
      {target && <Modal title="인물 바로잡기" submit="변경" onClose={() => setMove(null)} onSubmit={async () => { await patch({ person_id: target.id, ...(learn && target.registered && x.face_url && { learn: true }) }); setMove(null); }}>
        <div className="merge"><div><Face url={x.face_url} person={null} kind={kind} /><b>{x.person?.name ?? '얼굴 없음'}</b></div><span aria-hidden="true">→</span><div><Face url={target.face_url} person={null} kind={target.registered ? 'registered' : 'unregistered'} /><b>{target.name}</b></div></div>
        {target.registered && x.face_url && <Checkbox checked={learn} onChange={setLearn}>이 얼굴을 {target.name}의 얼굴로 추가해 다음부터 알아보게 합니다.</Checkbox>}
      </Modal>}
      {asking && <Modal title="출입 기록 삭제" danger submit="삭제" onClose={() => setAsking(false)} onSubmit={async () => { await api('DELETE', `passages/${x.id}`); setAsking(false); onDelete(x.id); toast('출입 기록을 삭제했습니다'); void changed(); }}>
        <p><span className="num">{fDateTime(ms(x.started_at))}</span> {x.person?.name ?? '얼굴 없음'} {DIRECTION_TEXT[x.direction]} 기록과 사진을 삭제합니다. 녹화 영상은 남습니다.</p></Modal>}
    </section>
  );
}

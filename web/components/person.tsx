'use client';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useRouter } from 'next/navigation';
import { api, ApiError, errorText } from '@/lib/api';
import { changed, changes, useDirectory } from '@/lib/directory';
import { usePaged, useQuery } from '@/lib/query';
import { useStore } from '@/lib/store';
import { fDate, fDateTime, fPct, fSpan, ms, now } from '@/lib/time';
import { DIRECTION_TEXT, type Face as FaceRow, type FaceMatch, type Label, type LabelColor, type Passage, type Person } from '@/lib/types';
import { Chip, ColorPick, Face, Labels, openPerson } from './people-bits';
import { Button, Checkbox, cx, Field, TextArea } from './ui/controls';
import { Modal } from './ui/modal';
import { Select } from './ui/select';
import { toast, toastError } from './ui/toast';
import { VirtualGrid } from './ui/virtual';

const CONSENT = '본인이 얼굴 정보의 수집과 이용에 동의했음을 확인했습니다.';

/** Registers a new person, or turns an unregistered group into one. */
export function RegisterModal({ person, onClose, onDone }: { person?: Person; onClose: () => void; onDone: (id: number) => void }) {
  const [name, setName] = useState(''), [note, setNote] = useState(person?.note ?? ''), [consent, setConsent] = useState(false);
  const save = async () => {
    const body = { name: name.trim(), note: note.trim(), consent: true };
    const p = await api<Person | undefined>('POST', person ? `people/${person.id}/register` : 'people', { body });
    await changed();
    toast(`${body.name} 등록 완료`);
    onDone(p?.id ?? person?.id ?? 0);
    onClose();
  };
  return (
    <Modal title={person ? `${person.name} → 등록 인물로 전환` : '새 인물 등록'} onClose={onClose} onSubmit={save} submit="등록" invalid={!name.trim() || !consent}>
      {person && <div className="who"><Face url={person.face_url} person={null} kind="unregistered" /><p>얼굴 {person.face_count}장, 출입 {person.passage_count}건이 이 인물로 이어집니다.</p></div>}
      <Field label="이름" value={name} maxLength={80} autoFocus required onChange={(e) => setName(e.target.value)} />
      <TextArea label="메모" value={note} maxLength={500} onChange={(e) => setNote(e.target.value)} />
      <Checkbox checked={consent} onChange={setConsent}>{CONSENT}</Checkbox>
      <p className="dim">동의 시각이 함께 기록됩니다. 인물을 삭제하면 얼굴 정보도 지워집니다.</p>
    </Modal>
  );
}

function MergeModal({ person, onClose, onDone }: { person: Person; onClose: () => void; onDone: (id: number) => void }) {
  const { people } = useDirectory();
  const [into, setInto] = useState<number | null>(null);
  const options = useMemo(() => people.filter((p) => p.id !== person.id).sort((a, b) => Number(b.registered) - Number(a.registered)).map((p) => ({ value: p.id as number | null, label: p.name, mark: <i className={cx('dot', p.registered ? 'registered' : 'unregistered')} />, hint: `얼굴 ${p.face_count}` })), [people, person.id]);
  const target = people.find((p) => p.id === into);
  return (
    <Modal title="인물 합치기" onClose={onClose} submit="합치기" invalid={!target} onSubmit={async () => {
      await api('POST', `people/${person.id}/merge`, { body: { into_id: into } });
      await changed();
      toast(`${person.name} → ${target!.name} 합침`);
      onDone(into!);
      onClose();
    }}>
      <div className="merge"><div><Face url={person.face_url} person={null} kind={person.registered ? 'registered' : 'unregistered'} /><b>{person.name}</b></div><span aria-hidden="true">→</span><div><Face url={target?.face_url ?? null} person={null} kind={target?.registered ? 'registered' : 'unregistered'} /><b>{target?.name ?? '대상 선택'}</b></div></div>
      <div className="field"><span>합칠 대상</span><Select label="합칠 대상" search options={options} value={into} onChange={setInto} placeholder="인물 선택" /></div>
      <p className="dim">{person.name}의 얼굴 {person.face_count}장과 출입 {person.passage_count}건이 대상으로 옮겨지고 {person.name} 항목은 사라집니다. 되돌릴 수 없습니다.</p>
    </Modal>
  );
}

const FACE_ERRORS: Record<string, string> = {
  no_face: '사진에서 얼굴을 찾지 못했습니다. 정면을 보고 얼굴이 크게 나온 사진을 쓰세요.',
  multiple_faces: '사진에 얼굴이 둘 이상 있습니다. 한 사람만 나온 사진을 쓰거나 잘라서 올리세요.',
  low_quality: '얼굴이 작거나 흐리거나 옆을 향해 인식에 쓸 수 없습니다. 밝고 선명한 정면 사진을 쓰세요.',
  http_413: '사진 파일이 너무 큽니다.',
};
const faceError = (e: unknown) => (e instanceof ApiError && FACE_ERRORS[e.code]) || errorText(e);
const imageForm = (f: File) => { const d = new FormData(); d.append('image', f); return d; };

/** Hidden file input behind our own button. */
function PickImage({ onFiles, multiple, busy, children }: { onFiles: (f: File[]) => void; multiple?: boolean; busy?: boolean; children: string }) {
  const ref = useRef<HTMLInputElement>(null);
  return <><input ref={ref} type="file" hidden accept="image/jpeg,image/png,image/webp" multiple={multiple} onChange={(e) => { onFiles([...(e.target.files ?? [])]); e.target.value = ''; }} /><Button icon="image" busy={busy} onClick={() => ref.current?.click()}>{children}</Button></>;
}

export function PersonDetail({ id, onGone, onOpen }: { id: number; onGone: (into?: number) => void; onOpen?: (id: number) => void }) {
  const router = useRouter();
  const change = useStore(changes);
  const { byId } = useDirectory();
  const fetched = useQuery<Person>(`people/${id}`, undefined, change);
  const faces = useQuery<FaceRow[]>(`people/${id}/faces`, undefined, change);
  const query = useMemo(() => ({ person_id: id }), [id]);
  const passages = usePaged<Passage>('passages', query);
  const [modal, setModal] = useState<'register' | 'merge' | 'delete' | 'edit' | null>(null);
  const [dropFace, setDropFace] = useState<FaceRow | null>(null);
  const [pick, setPick] = useState<number | null>(null);
  const [upload, setUpload] = useState<{ busy: boolean; errors: string[] }>({ busy: false, errors: [] });
  const p = byId.get(id) ?? (fetched.data?.id === id ? fetched.data : undefined);
  const { reload } = passages;
  useEffect(() => { if (change) reload(); }, [change, reload]);
  if (!p) return <div className="empty">{fetched.error ?? '불러오는 중'}</div>;
  const kind = p.registered ? 'registered' : 'unregistered';
  const add = async (files: File[]) => {
    setUpload({ busy: true, errors: [] });
    const errors: string[] = [];
    for (const f of files) { try { await api('POST', `people/${id}/faces`, { form: imageForm(f) }); } catch (e) { errors.push(`${f.name}: ${faceError(e)}`); } }
    setUpload({ busy: false, errors });
    if (errors.length < files.length) { toast(`얼굴 ${files.length - errors.length}장 추가`); void changed(); }
  };
  const goto = (x: Passage) => router.push(`/recordings?t=${encodeURIComponent(x.started_at)}`);
  return (
    <div className="person">
      <header>
        <Face url={p.face_url} person={null} kind={kind} />
        <div className="grow">
          <h2 className="cut" title={p.name}>{p.name}</h2>
          <p><span className={`state ${kind}`}>{p.registered ? '등록' : '미등록'}</span><Labels personId={p.id} labels={p.labels} /></p>
        </div>
      </header>
      <div className="actions">
        {!p.registered && <Button kind="primary" icon="user" onClick={() => setModal('register')}>등록</Button>}
        <Button icon="edit" onClick={() => setModal('edit')}>수정</Button>
        <Button icon="merge" onClick={() => setModal('merge')}>합치기</Button>
        {p.registered && <PickImage multiple busy={upload.busy} onFiles={(f) => void add(f)}>얼굴 추가</PickImage>}
        <span className="grow" />
        <Button kind="danger" icon="trash" onClick={() => setModal('delete')}>삭제</Button>
      </div>
      {upload.errors.length > 0 && <div role="alert" className="notice bad">{upload.errors.map((e) => <p key={e}>{e}</p>)}</div>}
      <dl className="facts">
        <dt>출입</dt><dd className="num">{p.passage_count}건</dd>
        <dt>최근</dt><dd className="num">{p.last_seen_at ? fDateTime(ms(p.last_seen_at)) : '-'}</dd>
        <dt>{p.registered ? '등록일' : '처음'}</dt><dd className="num">{fDate(ms(p.created_at))}</dd>
        <dt>{p.registered ? '동의' : '파기'}</dt><dd className="num">{p.registered ? (p.consent_at ? fDateTime(ms(p.consent_at)) : '기록 없음') : p.expires_at ? `${fSpan(ms(p.expires_at) - now())} 뒤` : '-'}</dd>
        {p.note && <><dt>메모</dt><dd className="wide">{p.note}</dd></>}
      </dl>
      <h3>얼굴 <span className="num">{faces.data?.length ?? p.face_count}</span></h3>
      <ul className="faces">
        {(faces.data ?? []).map((f) => (
          <li key={f.id}><img src={f.url} alt={`얼굴, 품질 ${fPct(f.quality, 0)}`} loading="lazy" /><span className="num">{fPct(f.quality, 0)}</span><Button icon="close" aria-label="이 얼굴 삭제" onClick={() => setDropFace(f)} /></li>
        ))}
        {faces.data?.length === 0 && <li className="dim none">저장된 얼굴이 없어 이 인물을 알아볼 수 없습니다. 사진을 추가하세요.</li>}
      </ul>
      <h3>출입 기록 <span className="num">{p.passage_count}</span></h3>
      <VirtualGrid label="person-passages" className="h26" rowHeight={26} items={passages.items} rowId={rowId} more={passages.hasMore} onEnd={passages.more} selected={pick} onSelect={(x) => setPick(x.id)} onOpen={goto}
        empty={passages.error ?? (passages.loading ? '불러오는 중' : '출입 기록 없음')}
        row={(x) => <>
          <span role="gridcell" className="num">{fDateTime(ms(x.started_at))}</span><span role="gridcell" className={cx('dir', x.direction)}>{DIRECTION_TEXT[x.direction]}</span><span role="gridcell" className="num dim">{fPct(x.similarity)}</span><span role="gridcell" className="grow cut dim">{x.note}</span>
          <span role="gridcell"><Button kind="ghost" icon="play" aria-label="녹화에서 보기" tabIndex={-1} onClick={(e) => { e.stopPropagation(); goto(x); }} /></span>
        </>} />
      {modal === 'register' && <RegisterModal person={p} onClose={() => setModal(null)} onDone={(n) => (onOpen ?? openPerson)(n)} />}
      {modal === 'merge' && <MergeModal person={p} onClose={() => setModal(null)} onDone={onGone} />}
      {modal === 'edit' && <EditModal person={p} onClose={() => setModal(null)} />}
      {modal === 'delete' && <Modal title={`${p.name} 삭제`} danger submit="삭제" onClose={() => setModal(null)} onSubmit={async () => { await api('DELETE', `people/${id}`); setModal(null); onGone(); toast(`${p.name} 삭제됨`); await changed(); }}>
        <p>얼굴 정보와 얼굴 사진 {p.face_count}장이 영구히 지워집니다.</p><p>출입 기록 {p.passage_count}건은 남지만 누구였는지는 알 수 없게 됩니다.</p></Modal>}
      {dropFace && <Modal title="얼굴 삭제" danger submit="삭제" onClose={() => setDropFace(null)} onSubmit={async () => { await api('DELETE', `people/${id}/faces/${dropFace.id}`); setDropFace(null); await changed(); }}>
        <div className="who"><Face url={dropFace.url} person={null} /><p>{p.name}을(를) 알아보는 데 이 얼굴을 더 쓰지 않습니다.</p></div></Modal>}
    </div>
  );
}
const rowId = (x: Passage) => x.id;

function EditModal({ person, onClose }: { person: Person; onClose: () => void }) {
  const [name, setName] = useState(person.name), [note, setNote] = useState(person.note ?? '');
  return (
    <Modal title="인물 수정" onClose={onClose} submit="저장" invalid={!name.trim()} onSubmit={async () => { await api('PATCH', `people/${person.id}`, { body: { name: name.trim(), note: note.trim() } }); await changed(); onClose(); }}>
      <Field label="이름" value={name} maxLength={80} autoFocus onChange={(e) => setName(e.target.value)} />
      <TextArea label="메모" value={note} maxLength={500} onChange={(e) => setNote(e.target.value)} />
    </Modal>
  );
}

export function PersonWindow({ id, onClose }: { id: number; onClose: () => void }) {
  return <Modal title="인물" className="person-window" onClose={onClose}><PersonDetail key={id} id={id} onGone={(into) => (into ? openPerson(into) : onClose())} /></Modal>;
}

export function FaceSearchModal({ onClose, onPick }: { onClose: () => void; onPick: (id: number) => void }) {
  const [photo, setPhoto] = useState<string | null>(null);
  const [state, setState] = useState<{ busy: boolean; error?: string; hits?: FaceMatch[] }>({ busy: false });
  const [over, setOver] = useState(false);
  useEffect(() => () => { if (photo) URL.revokeObjectURL(photo); }, [photo]);
  const run = async (f: File | undefined) => {
    if (!f) return;
    setPhoto(URL.createObjectURL(f));
    setState({ busy: true });
    try { setState({ busy: false, hits: await api<FaceMatch[]>('POST', 'faces/search', { form: imageForm(f) }) }); } catch (e) { setState({ busy: false, error: faceError(e) }); }
  };
  return (
    <Modal title="사진으로 찾기" onClose={onClose} className="face-search">
      <div className={cx('drop', over && 'over')} onPaste={(e) => void run([...e.clipboardData.files][0])} onDragOver={(e) => { e.preventDefault(); setOver(true); }} onDragLeave={() => setOver(false)} onDrop={(e) => { e.preventDefault(); setOver(false); void run([...e.dataTransfer.files][0]); }}>
        {photo && <img src={photo} alt="찾을 얼굴" />}
        <div><PickImage busy={state.busy} onFiles={(f) => void run(f[0])}>{photo ? '다른 사진' : '사진 선택'}</PickImage><p className="dim">끌어다 놓거나 붙여넣어도 됩니다. 사진은 서버에 저장되지 않습니다.</p></div>
      </div>
      {state.error && <p role="alert" className="notice bad">{state.error}</p>}
      {state.hits && <ul className="hits" aria-label="찾은 인물">
        {state.hits.map(({ person: p, similarity }) => (
          <li key={p.id}><button type="button" onClick={() => onPick(p.id)}><Face url={p.face_url} person={null} kind={p.registered ? 'registered' : 'unregistered'} /><span className="grow cut">{p.name}</span>{p.labels.map((l) => <Chip key={l.id} label={l} />)}<span className="dim num">{p.passage_count}건</span><b className="num">{fPct(similarity)}%</b></button></li>
        ))}
        {!state.hits.length && <li className="dim">닮은 인물이 없습니다.</li>}
      </ul>}
    </Modal>
  );
}

export function LabelsModal({ onClose }: { onClose: () => void }) {
  const { labels } = useDirectory();
  const [name, setName] = useState(''), [color, setColor] = useState<LabelColor>('teal');
  const [edit, setEdit] = useState<Label | null>(null), [drop, setDrop] = useState<(Label & { people_count: number }) | null>(null);
  const create = async () => { try { await api('POST', 'labels', { body: { name: name.trim(), color } }); setName(''); await changed(); } catch (e) { toastError(e); } };
  const save = async () => { if (!edit?.name.trim()) return; try { await api('PATCH', `labels/${edit.id}`, { body: { name: edit.name.trim(), color: edit.color } }); setEdit(null); await changed(); } catch (e) { toastError(e); } };
  return (
    <Modal title="라벨 관리" onClose={onClose} className="label-manager">
      <ul>
        {labels.map((l) => (
          <li key={l.id}>{edit?.id === l.id ? <>
            <Field bare label="라벨 이름" autoFocus value={edit.name} maxLength={40} onChange={(e) => setEdit({ ...edit, name: e.target.value })} onKeyDown={(e) => { if (e.key === 'Enter') void save(); if (e.key === 'Escape') { e.stopPropagation(); e.preventDefault(); setEdit(null); } }} />
            <ColorPick value={edit.color} onChange={(c) => setEdit({ ...edit, color: c })} /><Button kind="primary" onClick={() => void save()}>저장</Button><Button onClick={() => setEdit(null)}>취소</Button>
          </> : <><Chip label={l} /><span className="grow" /><span className="dim num">{l.people_count}명</span><Button kind="ghost" icon="edit" aria-label={`${l.name} 수정`} onClick={() => setEdit(l)} /><Button kind="ghost" icon="trash" aria-label={`${l.name} 삭제`} onClick={() => setDrop(l)} /></>}</li>
        ))}
        {!labels.length && <li className="dim">라벨이 없습니다.</li>}
      </ul>
      <div className="new"><Field bare label="새 라벨 이름" placeholder="새 라벨" value={name} maxLength={40} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter' && name.trim()) void create(); }} /><ColorPick value={color} onChange={setColor} /><Button kind="primary" icon="plus" disabled={!name.trim()} onClick={() => void create()}>추가</Button></div>
      {drop && <Modal title="라벨 삭제" danger submit="삭제" onClose={() => setDrop(null)} onSubmit={async () => { await api('DELETE', `labels/${drop.id}`); setDrop(null); await changed(); }}><p><Chip label={drop} /> 라벨을 {drop.people_count}명에게서 떼고 삭제합니다.</p></Modal>}
    </Modal>
  );
}

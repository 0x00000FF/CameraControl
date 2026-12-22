'use client';
import { nameOf, useT } from '@/lib/i18n';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useRouter } from 'next/navigation';
import { api, errorText } from '@/lib/api';
import { changed, changes, useDirectory } from '@/lib/directory';
import { usePaged, useQuery } from '@/lib/query';
import { useStore } from '@/lib/store';
import { fDate, fDateTime, fPct, fSpan, ms, now } from '@/lib/time';
import { DIRECTION_KEY, type Face as FaceRow, type FaceMatch, type Label, type LabelColor, type Passage, type Person } from '@/lib/types';
import { Chip, ColorPick, Face, Labels, openPerson } from './people-bits';
import { Button, Checkbox, cx, Field, TextArea } from './ui/controls';
import { Modal } from './ui/modal';
import { Select } from './ui/select';
import { toast, toastError } from './ui/toast';
import { VirtualGrid } from './ui/virtual';

/** Registers a new person, or turns an unregistered group into one. */
export function RegisterModal({ person, onClose, onDone }: { person?: Person; onClose: () => void; onDone: (id: number) => void }) {
  const tx = useT();
  const [name, setName] = useState(''), [note, setNote] = useState(person?.note ?? ''), [consent, setConsent] = useState(false);
  const save = async () => {
    const body = { name: name.trim(), note: note.trim(), consent: true };
    const p = await api<Person | undefined>('POST', person ? `people/${person.id}/register` : 'people', { body });
    await changed();
    toast(tx('registered_done', { name: body.name }));
    onDone(p?.id ?? person?.id ?? 0);
    onClose();
  };
  return (
    <Modal title={person ? tx('register_as', { name: nameOf(person) }) : tx('register_new')} onClose={onClose} onSubmit={save} submit={tx('register')} invalid={!name.trim() || !consent}>
      {person && <div className="who"><Face url={person.face_url} person={null} kind="unregistered" /><p>{tx('register_carries', { faces: person.face_count, passages: person.passage_count })}</p></div>}
      <Field label={tx('name')} value={name} maxLength={80} autoFocus required onChange={(e) => setName(e.target.value)} />
      <TextArea label={tx('note')} value={note} maxLength={500} onChange={(e) => setNote(e.target.value)} />
      <Checkbox checked={consent} onChange={setConsent}>{tx('consent_text')}</Checkbox>
      <p className="dim">{tx('consent_hint')}</p>
    </Modal>
  );
}

function MergeModal({ person, onClose, onDone }: { person: Person; onClose: () => void; onDone: (id: number) => void }) {
  const tx = useT();
  const { people } = useDirectory();
  const [into, setInto] = useState<number | null>(null);
  const options = useMemo(() => people.filter((p) => p.id !== person.id).sort((a, b) => Number(b.registered) - Number(a.registered)).map((p) => ({ value: p.id as number | null, label: nameOf(p), mark: <i className={cx('dot', p.registered ? 'registered' : 'unregistered')} />, hint: tx('faces_n', { n: p.face_count }) })), [people, person.id, tx]);
  const target = people.find((p) => p.id === into);
  return (
    <Modal title={tx('merge_people')} onClose={onClose} submit={tx('merge')} invalid={!target} onSubmit={async () => {
      await api('POST', `people/${person.id}/merge`, { body: { into_id: into } });
      await changed();
      toast(tx('merged_into', { from: nameOf(person), to: nameOf(target!) }));
      onDone(into!);
      onClose();
    }}>
      <div className="merge"><div><Face url={person.face_url} person={null} kind={person.registered ? 'registered' : 'unregistered'} /><b>{nameOf(person)}</b></div><span aria-hidden="true">→</span><div><Face url={target?.face_url ?? null} person={null} kind={target?.registered ? 'registered' : 'unregistered'} /><b>{target ? nameOf(target) : tx('no_target')}</b></div></div>
      <div className="field"><span>{tx('merge_target')}</span><Select label={tx('merge_target')} search options={options} value={into} onChange={setInto} placeholder={tx('choose_person')} /></div>
      <p className="dim">{tx('merge_text', { name: nameOf(person), faces: person.face_count, passages: person.passage_count })}</p>
    </Modal>
  );
}

const imageForm = (f: File) => { const d = new FormData(); d.append('image', f); return d; };

/** Hidden file input behind our own button. */
function PickImage({ onFiles, multiple, busy, children }: { onFiles: (f: File[]) => void; multiple?: boolean; busy?: boolean; children: string }) {
  const ref = useRef<HTMLInputElement>(null);
  return <><input ref={ref} type="file" hidden accept="image/jpeg,image/png,image/webp" multiple={multiple} onChange={(e) => { onFiles([...(e.target.files ?? [])]); e.target.value = ''; }} /><Button icon="image" busy={busy} onClick={() => ref.current?.click()}>{children}</Button></>;
}

export function PersonDetail({ id, onGone, onOpen }: { id: number; onGone: (into?: number) => void; onOpen?: (id: number) => void }) {
  const tx = useT();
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
  if (!p) return <div className="empty">{fetched.error ?? tx('loading')}</div>;
  const kind = p.registered ? 'registered' : 'unregistered';
  const add = async (files: File[]) => {
    setUpload({ busy: true, errors: [] });
    const errors: string[] = [];
    for (const f of files) { try { await api('POST', `people/${id}/faces`, { form: imageForm(f) }); } catch (e) { errors.push(`${f.name}: ${errorText(e)}`); } }
    setUpload({ busy: false, errors });
    if (errors.length < files.length) { toast(tx('faces_added', { n: files.length - errors.length })); void changed(); }
  };
  const goto = (x: Passage) => router.push(`/recordings?t=${encodeURIComponent(x.started_at)}`);
  return (
    <div className="person">
      <header>
        <Face url={p.face_url} person={null} kind={kind} />
        <div className="grow">
          <h2 className="cut" title={nameOf(p)}>{nameOf(p)}</h2>
          <p><span className={`state ${kind}`}>{p.registered ? tx('registered') : tx('unregistered')}</span><Labels personId={p.id} labels={p.labels} /></p>
        </div>
      </header>
      <div className="actions">
        {!p.registered && <Button kind="primary" icon="user" onClick={() => setModal('register')}>{tx('register')}</Button>}
        <Button icon="edit" onClick={() => setModal('edit')}>{tx('edit')}</Button>
        <Button icon="merge" onClick={() => setModal('merge')}>{tx('merge')}</Button>
        {p.registered && <PickImage multiple busy={upload.busy} onFiles={(f) => void add(f)}>{tx('add_faces')}</PickImage>}
        <span className="grow" />
        <Button kind="danger" icon="trash" onClick={() => setModal('delete')}>{tx('delete')}</Button>
      </div>
      {upload.errors.length > 0 && <div role="alert" className="notice bad">{upload.errors.map((e) => <p key={e}>{e}</p>)}</div>}
      <dl className="facts">
        <dt>{tx('passages')}</dt><dd className="num">{p.passage_count.toLocaleString(tx.locale)}</dd>
        <dt>{tx('last_seen')}</dt><dd className="num">{p.last_seen_at ? fDateTime(ms(p.last_seen_at)) : '-'}</dd>
        <dt>{p.registered ? tx('registered_on') : tx('first_seen')}</dt><dd className="num">{fDate(ms(p.created_at))}</dd>
        <dt>{p.registered ? tx('consent') : tx('erased')}</dt><dd className="num">{p.registered ? (p.consent_at ? fDateTime(ms(p.consent_at)) : tx('no_record')) : p.expires_at ? tx('in_span', { span: fSpan(ms(p.expires_at) - now()) }) : '-'}</dd>
        {p.note && <><dt>{tx('note')}</dt><dd className="wide">{p.note}</dd></>}
      </dl>
      <h3>{tx('face_count')} <span className="num">{faces.data?.length ?? p.face_count}</span></h3>
      <ul className="faces">
        {(faces.data ?? []).map((f) => (
          <li key={f.id}><img src={f.url} alt={tx('face_alt', { n: fPct(f.quality, 0) })} loading="lazy" /><span className="num">{fPct(f.quality, 0)}</span><Button icon="close" aria-label={tx('delete_this_face')} onClick={() => setDropFace(f)} /></li>
        ))}
        {faces.data?.length === 0 && <li className="dim none">{tx('no_faces_text')}</li>}
      </ul>
      <h3>{tx('entry_log')} <span className="num">{p.passage_count}</span></h3>
      <VirtualGrid label="person-passages" className="h26" rowHeight={26} items={passages.items} rowId={rowId} more={passages.hasMore} onEnd={passages.more} selected={pick} onSelect={(x) => setPick(x.id)} onOpen={goto}
        empty={passages.error ?? (passages.loading ? tx('loading') : tx('no_passages'))}
        row={(x) => <>
          <span role="gridcell" className="num">{fDateTime(ms(x.started_at))}</span><span role="gridcell" className={cx('dir', x.direction)}>{tx(DIRECTION_KEY[x.direction])}</span><span role="gridcell" className="num dim">{fPct(x.similarity)}</span><span role="gridcell" className="grow cut dim">{x.note}</span>
          <span role="gridcell"><Button kind="ghost" icon="play" aria-label={tx('show_in_recording')} tabIndex={-1} onClick={(e) => { e.stopPropagation(); goto(x); }} /></span>
        </>} />
      {modal === 'register' && <RegisterModal person={p} onClose={() => setModal(null)} onDone={(n) => (onOpen ?? openPerson)(n)} />}
      {modal === 'merge' && <MergeModal person={p} onClose={() => setModal(null)} onDone={onGone} />}
      {modal === 'edit' && <EditModal person={p} onClose={() => setModal(null)} />}
      {modal === 'delete' && <Modal title={tx('delete_named', { name: nameOf(p) })} danger submit={tx('delete')} onClose={() => setModal(null)} onSubmit={async () => { await api('DELETE', `people/${id}`); setModal(null); onGone(); toast(tx('deleted_named', { name: nameOf(p) })); await changed(); }}>
        <p>{tx('delete_person_faces', { n: p.face_count })}</p><p>{tx('delete_person_passages', { n: p.passage_count })}</p></Modal>}
      {dropFace && <Modal title={tx('delete_face')} danger submit={tx('delete')} onClose={() => setDropFace(null)} onSubmit={async () => { await api('DELETE', `people/${id}/faces/${dropFace.id}`); setDropFace(null); await changed(); }}>
        <div className="who"><Face url={dropFace.url} person={null} /><p>{tx('drop_face_text', { name: nameOf(p) })}</p></div></Modal>}
    </div>
  );
}
const rowId = (x: Passage) => x.id;

function EditModal({ person, onClose }: { person: Person; onClose: () => void }) {
  const tx = useT();
  const [name, setName] = useState(person.name ?? ''), [note, setNote] = useState(person.note ?? '');
  return (
    <Modal title={tx('edit_person')} onClose={onClose} submit={tx('save')} invalid={!name.trim()} onSubmit={async () => { await api('PATCH', `people/${person.id}`, { body: { name: name.trim(), note: note.trim() } }); await changed(); onClose(); }}>
      <Field label={tx('name')} value={name} maxLength={80} autoFocus onChange={(e) => setName(e.target.value)} />
      <TextArea label={tx('note')} value={note} maxLength={500} onChange={(e) => setNote(e.target.value)} />
    </Modal>
  );
}

export function PersonWindow({ id, onClose }: { id: number; onClose: () => void }) {
  const tx = useT();
  return <Modal title={tx('person')} className="person-window" onClose={onClose}><PersonDetail key={id} id={id} onGone={(into) => (into ? openPerson(into) : onClose())} /></Modal>;
}

export function FaceSearchModal({ onClose, onPick }: { onClose: () => void; onPick: (id: number) => void }) {
  const tx = useT();
  const [photo, setPhoto] = useState<string | null>(null);
  const [state, setState] = useState<{ busy: boolean; error?: string; hits?: FaceMatch[] }>({ busy: false });
  const [over, setOver] = useState(false);
  useEffect(() => () => { if (photo) URL.revokeObjectURL(photo); }, [photo]);
  const run = async (f: File | undefined) => {
    if (!f) return;
    setPhoto(URL.createObjectURL(f));
    setState({ busy: true });
    try { setState({ busy: false, hits: await api<FaceMatch[]>('POST', 'faces/search', { form: imageForm(f) }) }); } catch (e) { setState({ busy: false, error: errorText(e) }); }
  };
  return (
    <Modal title={tx('face_search')} onClose={onClose} className="face-search">
      <div className={cx('drop', over && 'over')} onPaste={(e) => void run([...e.clipboardData.files][0])} onDragOver={(e) => { e.preventDefault(); setOver(true); }} onDragLeave={() => setOver(false)} onDrop={(e) => { e.preventDefault(); setOver(false); void run([...e.dataTransfer.files][0]); }}>
        {photo && <img src={photo} alt={tx('face_to_find')} />}
        <div><PickImage busy={state.busy} onFiles={(f) => void run(f[0])}>{photo ? tx('other_photo') : tx('choose_photo')}</PickImage><p className="dim">{tx('face_drop_text')}</p></div>
      </div>
      {state.error && <p role="alert" className="notice bad">{state.error}</p>}
      {state.hits && <ul className="hits" aria-label={tx('found_people')}>
        {state.hits.map(({ person: p, similarity }) => (
          <li key={p.id}><button type="button" onClick={() => onPick(p.id)}><Face url={p.face_url} person={null} kind={p.registered ? 'registered' : 'unregistered'} /><span className="grow cut">{nameOf(p)}</span>{p.labels.map((l) => <Chip key={l.id} label={l} />)}<span className="dim num">{tx('passages_n', { n: p.passage_count })}</span><b className="num">{fPct(similarity)}%</b></button></li>
        ))}
        {!state.hits.length && <li className="dim">{tx('no_similar')}</li>}
      </ul>}
    </Modal>
  );
}

export function LabelsModal({ onClose }: { onClose: () => void }) {
  const tx = useT();
  const { labels } = useDirectory();
  const [name, setName] = useState(''), [color, setColor] = useState<LabelColor>('teal');
  const [edit, setEdit] = useState<Label | null>(null), [drop, setDrop] = useState<(Label & { people_count: number }) | null>(null);
  const create = async () => { try { await api('POST', 'labels', { body: { name: name.trim(), color } }); setName(''); await changed(); } catch (e) { toastError(e); } };
  const save = async () => { if (!edit?.name.trim()) return; try { await api('PATCH', `labels/${edit.id}`, { body: { name: edit.name.trim(), color: edit.color } }); setEdit(null); await changed(); } catch (e) { toastError(e); } };
  return (
    <Modal title={tx('manage_labels')} onClose={onClose} className="label-manager">
      <ul>
        {labels.map((l) => (
          <li key={l.id}>{edit?.id === l.id ? <>
            <Field bare label={tx('label_name')} autoFocus value={edit.name} maxLength={40} onChange={(e) => setEdit({ ...edit, name: e.target.value })} onKeyDown={(e) => { if (e.key === 'Enter') void save(); if (e.key === 'Escape') { e.stopPropagation(); e.preventDefault(); setEdit(null); } }} />
            <ColorPick value={edit.color} onChange={(c) => setEdit({ ...edit, color: c })} /><Button kind="primary" onClick={() => void save()}>{tx('save')}</Button><Button onClick={() => setEdit(null)}>{tx('cancel')}</Button>
          </> : <><Chip label={l} /><span className="grow" /><span className="dim num">{tx('people_n', { n: l.people_count })}</span><Button kind="ghost" icon="edit" aria-label={tx('edit_named', { name: l.name })} onClick={() => setEdit(l)} /><Button kind="ghost" icon="trash" aria-label={tx('delete_named', { name: l.name })} onClick={() => setDrop(l)} /></>}</li>
        ))}
        {!labels.length && <li className="dim">{tx('no_labels')}</li>}
      </ul>
      <div className="new"><Field bare label={tx('new_label_name')} placeholder={tx('new_label')} value={name} maxLength={40} onChange={(e) => setName(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter' && name.trim()) void create(); }} /><ColorPick value={color} onChange={setColor} /><Button kind="primary" icon="plus" disabled={!name.trim()} onClick={() => void create()}>{tx('add')}</Button></div>
      {drop && <Modal title={tx('delete_label')} danger submit={tx('delete')} onClose={() => setDrop(null)} onSubmit={async () => { await api('DELETE', `labels/${drop.id}`); setDrop(null); await changed(); }}><p>{tx.rich('delete_label_text', { label: <Chip label={drop} />, n: drop.people_count })}</p></Modal>}
    </Modal>
  );
}

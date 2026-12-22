export class ApiError extends Error {
  constructor(readonly status: number, readonly code: string, message: string, readonly retryAfter: number | null = null, readonly fields: Record<string, string> = {}) { super(message); }
}
/** The person closed a dialog the request depended on; not worth reporting. */
export class Cancelled extends Error { constructor() { super('취소했습니다.'); } }

type QueryValue = string | number | boolean | null | undefined | readonly (string | number)[];
export type Query = Record<string, QueryValue>;
export interface Options { keepalive?: boolean; query?: Query; body?: unknown; form?: FormData; signal?: AbortSignal; keepSession?: boolean }

const hooks = {
  unauthorized: () => {},
  reauth: (): Promise<void> => Promise.reject(new Cancelled()),
};
export const setApiHooks = (h: Partial<typeof hooks>) => { Object.assign(hooks, h); };

export function apiUrl(path: string, query: Query = {}) {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(query)) {
    if (Array.isArray(v)) v.forEach((x) => q.append(k, String(x)));
    else if (v !== null && v !== undefined && v !== '') q.set(k, String(v));
  }
  const s = q.toString();
  return `/api/${path}${s ? `?${s}` : ''}`;
}

/** Sends a request; 401 brings the sign-in modal, 403 `reauth_required` asks again and repeats once. */
export async function request(method: string, path: string, o: Options = {}, repeated = false): Promise<Response> {
  let res: Response;
  try {
    res = await fetch(apiUrl(path, o.query), {
      method,
      credentials: 'same-origin',
      signal: o.signal,
      keepalive: o.keepalive,
      headers: o.body === undefined ? undefined : { 'content-type': 'application/json' },
      body: o.form ?? (o.body === undefined ? undefined : JSON.stringify(o.body)),
    });
  } catch (e) {
    if (e instanceof DOMException && e.name === 'AbortError') throw e;
    throw new ApiError(0, 'network', '서버에 연결할 수 없습니다.');
  }
  if (res.ok) return res;
  let code = `http_${res.status}`, message = res.status >= 502 ? 'API 서버가 응답하지 않습니다.' : `요청이 실패했습니다 (HTTP ${res.status}).`;
  let fields: Record<string, string> | undefined;
  try {
    const { error } = (await res.json()) as { error?: { code?: string; message?: string; fields?: Record<string, string> } };
    fields = error?.fields;
    if (error?.code) code = error.code;
    if (error?.message) message = error.message;
  } catch { /* not a JSON error; the generic message stands */ }
  if (res.status === 403 && code === 'reauth_required' && !repeated) {
    await hooks.reauth();
    return request(method, path, o, true);
  }
  if (res.status === 401 && !o.keepSession) hooks.unauthorized();
  throw new ApiError(res.status, code, message, Number(res.headers.get('retry-after')) || null, fields);
}

export async function api<T = void>(method: string, path: string, o?: Options): Promise<T> {
  const text = await (await request(method, path, o)).text();
  return (text ? JSON.parse(text) : undefined) as T;
}

export const isAbort = (e: unknown) => e instanceof DOMException && e.name === 'AbortError';
export const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

export async function download(path: string, query: Query, filename: string) {
  const url = URL.createObjectURL(await (await request('GET', path, { query })).blob());
  saveUrl(url, filename);
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}
export function saveUrl(url: string, filename: string) {
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  a.click();
}

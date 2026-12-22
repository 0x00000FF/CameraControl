// WebAuthn JSON forms, converted by hand: the native helpers are missing from many iPhones still in use.
type Json = Record<string, unknown>;
export interface Challenge { challenge_id: string; options: Json }

const toBuf = (s: string) => {
  const b = atob(s.replace(/-/g, '+').replace(/_/g, '/'));
  return Uint8Array.from(b, (c) => c.charCodeAt(0));
};
const toText = (b: ArrayBuffer | null) => (b ? btoa(String.fromCharCode(...new Uint8Array(b))).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '') : undefined);
const inner = (o: Json) => (o.publicKey ?? o) as Json;
const ids = (list: unknown) => ((list ?? []) as { id: string }[]).map((c) => ({ ...c, id: toBuf(c.id) })) as unknown as PublicKeyCredentialDescriptor[];

export const passkeysSupported = () => typeof window !== 'undefined' && window.isSecureContext && 'PublicKeyCredential' in window;

export async function createPasskey(options: Json) {
  const o = inner(options), user = o.user as { id: string; name: string; displayName: string };
  const c = (await navigator.credentials.create({
    publicKey: { ...(o as unknown as PublicKeyCredentialCreationOptions), challenge: toBuf(o.challenge as string), user: { ...user, id: toBuf(user.id) }, excludeCredentials: ids(o.excludeCredentials) },
  })) as PublicKeyCredential;
  const r = c.response as AuthenticatorAttestationResponse;
  return { ...common(c), response: { clientDataJSON: toText(r.clientDataJSON), attestationObject: toText(r.attestationObject), transports: r.getTransports?.() ?? [] } };
}
export async function getPasskey(options: Json) {
  const o = inner(options);
  const c = (await navigator.credentials.get({
    publicKey: { ...(o as unknown as PublicKeyCredentialRequestOptions), challenge: toBuf(o.challenge as string), allowCredentials: ids(o.allowCredentials) },
  })) as PublicKeyCredential;
  const r = c.response as AuthenticatorAssertionResponse;
  return { ...common(c), response: { clientDataJSON: toText(r.clientDataJSON), authenticatorData: toText(r.authenticatorData), signature: toText(r.signature), userHandle: toText(r.userHandle) } };
}
const common = (c: PublicKeyCredential) => ({
  id: c.id, rawId: toText(c.rawId), type: c.type,
  authenticatorAttachment: c.authenticatorAttachment ?? undefined,
  clientExtensionResults: c.getClientExtensionResults(),
});

export function passkeyError(e: unknown) {
  if (!(e instanceof DOMException)) return e instanceof Error ? e.message : String(e);
  if (e.name === 'NotAllowedError') return '패스키 확인이 취소되었거나 시간이 지났습니다.';
  if (e.name === 'InvalidStateError') return '이 기기에는 이미 등록된 패스키가 있습니다.';
  if (e.name === 'SecurityError') return '이 주소에서는 패스키를 쓸 수 없습니다. 설정된 공개 주소(호스트 이름)로 접속하세요.';
  return `패스키 오류: ${e.message}`;
}

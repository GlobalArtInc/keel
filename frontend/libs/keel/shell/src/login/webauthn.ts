import type { PasskeyChallenge, VerifyPasskeyParams } from '@globalart/keel/client';

const CLOSED_BY_PERSON = 'NotAllowedError';

export function toBase64Url(buffer: ArrayBuffer): string {
  const binary = Array.from(new Uint8Array(buffer), (byte) => String.fromCharCode(byte)).join('');
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

export function fromBase64Url(text: string): Uint8Array<ArrayBuffer> {
  const binary = atob(text.replace(/-/g, '+').replace(/_/g, '/'));
  return Uint8Array.from(binary, (char) => char.charCodeAt(0));
}

export function available(): boolean {
  return typeof PublicKeyCredential === 'function' && 'credentials' in navigator;
}

export async function get(challenge: PasskeyChallenge): Promise<VerifyPasskeyParams | null> {
  let credential: Credential | null;
  try {
    credential = await navigator.credentials.get({
      publicKey: {
        challenge: fromBase64Url(challenge.challenge),
        rpId: challenge.rpId,
        timeout: challenge.timeout,
        allowCredentials: [],
        userVerification: 'required',
      },
    });
  } catch (error: unknown) {
    if (error instanceof DOMException && error.name === CLOSED_BY_PERSON) {
      return null;
    }
    throw error;
  }
  if (credential === null) {
    throw new TypeError('the browser answered no passkey');
  }
  const { rawId, response } = credential as PublicKeyCredential;
  const { clientDataJSON, authenticatorData, signature, userHandle } =
    response as AuthenticatorAssertionResponse;
  if (userHandle === null) {
    throw new TypeError('the passkey names no user');
  }
  return {
    id: toBase64Url(rawId),
    clientData: toBase64Url(clientDataJSON),
    authenticatorData: toBase64Url(authenticatorData),
    signature: toBase64Url(signature),
    userHandle: toBase64Url(userHandle),
  };
}

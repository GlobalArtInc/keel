import type {
  CreatedPasskey,
  PasskeyChallenge,
  PasskeyCreation,
  VerifyPasskeyParams,
} from '@globalart/keel/client';

const SILENT = ['NotAllowedError', 'AbortError'];
const ALREADY_THERE = 'InvalidStateError';
const NOT_ABLE = ['ConstraintError', 'NotSupportedError'];

export type PasskeyMade =
  | { state: 'created'; passkey: CreatedPasskey }
  | { state: 'cancelled' }
  | { state: 'exists' }
  | { state: 'unsupported' };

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

export async function get(
  challenge: PasskeyChallenge,
  signal?: AbortSignal,
): Promise<VerifyPasskeyParams | null> {
  let credential: Credential | null;
  try {
    credential = await navigator.credentials.get({
      signal,
      publicKey: {
        challenge: fromBase64Url(challenge.challenge),
        rpId: challenge.rpId,
        timeout: challenge.timeout,
        allowCredentials: [],
        userVerification: 'required',
      },
    });
  } catch (error: unknown) {
    if (error instanceof DOMException && SILENT.includes(error.name)) {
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

function readable(): boolean {
  return (
    typeof AuthenticatorAttestationResponse === 'function' &&
    'getAuthenticatorData' in AuthenticatorAttestationResponse.prototype
  );
}

export async function create(
  creation: PasskeyCreation,
  signal?: AbortSignal,
): Promise<PasskeyMade> {
  if (!readable()) {
    return { state: 'unsupported' };
  }
  let credential: Credential | null;
  try {
    credential = await navigator.credentials.create({
      signal,
      publicKey: {
        challenge: fromBase64Url(creation.challenge),
        rp: { id: creation.rpId, name: creation.rpName },
        user: {
          id: fromBase64Url(creation.user.id),
          name: creation.user.name,
          displayName: creation.user.name,
        },
        pubKeyCredParams: creation.algorithms.map((alg) => ({ type: 'public-key', alg })),
        excludeCredentials: creation.exclude.map((id) => ({
          type: 'public-key',
          id: fromBase64Url(id),
        })),
        authenticatorSelection: {
          residentKey: 'required',
          requireResidentKey: true,
          userVerification: 'required',
        },
        attestation: 'none',
        timeout: creation.timeout,
      },
    });
  } catch (error: unknown) {
    if (error instanceof DOMException && SILENT.includes(error.name)) {
      return { state: 'cancelled' };
    }
    if (error instanceof DOMException && error.name === ALREADY_THERE) {
      return { state: 'exists' };
    }
    if (error instanceof DOMException && NOT_ABLE.includes(error.name)) {
      return { state: 'unsupported' };
    }
    throw error;
  }
  if (credential === null) {
    throw new TypeError('the browser made no passkey');
  }
  const { rawId, response } = credential as PublicKeyCredential;
  const attestation = response as AuthenticatorAttestationResponse;
  return {
    state: 'created',
    passkey: {
      id: toBase64Url(rawId),
      clientData: toBase64Url(attestation.clientDataJSON),
      authenticatorData: toBase64Url(attestation.getAuthenticatorData()),
    },
  };
}

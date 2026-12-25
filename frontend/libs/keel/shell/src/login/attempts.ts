import { DOCUMENT } from '@angular/common';
import { Injectable, inject } from '@angular/core';
import { isObject } from '@globalart/keel/forms';

export const ATTEMPT_PREFIX = 'keel.signin.';
export const ATTEMPT_LIFETIME_MS = 10 * 60 * 1000;

export type AttemptPurpose = 'sign-in' | 'link';

export interface SignInAttempt {
  binder: string;
  purpose: AttemptPurpose;
  method: string;
  returnTo: string;
  until: number;
}

export type TakenAttempt =
  { found: 'live'; attempt: SignInAttempt } | { found: 'nothing' } | { found: 'no-storage' };

function isAttempt(value: unknown): value is SignInAttempt {
  return (
    isObject(value) &&
    typeof value['binder'] === 'string' &&
    (value['purpose'] === 'sign-in' || value['purpose'] === 'link') &&
    typeof value['method'] === 'string' &&
    typeof value['returnTo'] === 'string' &&
    typeof value['until'] === 'number'
  );
}

function liveAttempt(text: string | null): SignInAttempt | null {
  if (text === null) {
    return null;
  }
  try {
    const value: unknown = JSON.parse(text);
    return isAttempt(value) && value.until > Date.now() ? value : null;
  } catch {
    return null;
  }
}

@Injectable({ providedIn: 'root' })
export class KeelSignInAttempts {
  private readonly document = inject(DOCUMENT);

  save(state: string, attempt: SignInAttempt): boolean {
    try {
      this.storage().setItem(`${ATTEMPT_PREFIX}${state}`, JSON.stringify(attempt));
      return true;
    } catch {
      return false;
    }
  }

  take(state: string): TakenAttempt {
    const key = `${ATTEMPT_PREFIX}${state}`;
    let text: string | null;
    try {
      const storage = this.storage();
      text = storage.getItem(key);
      storage.removeItem(key);
    } catch {
      return { found: 'no-storage' };
    }
    const attempt = liveAttempt(text);
    return attempt === null ? { found: 'nothing' } : { found: 'live', attempt };
  }

  sweep(): void {
    try {
      const storage = this.storage();
      const keys = Array.from({ length: storage.length }, (_, index) => storage.key(index));
      for (const key of keys) {
        if (key?.startsWith(ATTEMPT_PREFIX) && liveAttempt(storage.getItem(key)) === null) {
          storage.removeItem(key);
        }
      }
    } catch {
      return;
    }
  }

  private storage(): Storage {
    const storage = this.document.defaultView?.localStorage;
    if (!storage) {
      throw new TypeError('this browser offers no local storage');
    }
    return storage;
  }
}

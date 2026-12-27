import { DOCUMENT } from '@angular/common';
import { InjectionToken, inject } from '@angular/core';

export interface PageAddress {
  origin: string;
  hostname: string;
}

export const KEEL_PAGE_ADDRESS = new InjectionToken<PageAddress>('KEEL_PAGE_ADDRESS', {
  providedIn: 'root',
  factory: () => inject(DOCUMENT).location,
});

const LOCAL_HOSTS = ['localhost', '127.0.0.1', '[::1]'];

function parsed(text: string): URL | null {
  try {
    return new URL(text);
  } catch {
    return null;
  }
}

export function trustedAddress(text: string, page: PageAddress): URL | null {
  const url = parsed(text);
  if (url === null || url.username !== '' || url.password !== '') {
    return null;
  }
  const local = url.protocol === 'http:' && LOCAL_HOSTS.includes(page.hostname);
  return url.protocol === 'https:' || local ? url : null;
}

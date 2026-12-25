import { InjectionToken } from '@angular/core';

export type WebSocketFactory = (url: string, protocols: string[]) => WebSocket;

export const KEEL_WEB_SOCKET = new InjectionToken<WebSocketFactory>('KEEL_WEB_SOCKET', {
  providedIn: 'root',
  factory: () => (url, protocols) => new WebSocket(url, protocols),
});

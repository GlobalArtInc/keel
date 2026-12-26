import { InjectionToken } from '@angular/core';

export interface KeelAsideContent {
  named(title: string): void;
}

export const KEEL_ASIDE_CONTENT = new InjectionToken<KeelAsideContent>('KEEL_ASIDE_CONTENT');

import { Injectable } from '@angular/core';
import { PRIMARY_OUTLET, type Navigation, type Router } from '@angular/router';
import { Subject } from 'rxjs';
import { SCREEN_PATH } from '../navigation';

export const RETURN_STATE = 'keelReturn';

export type Arrival = 'run' | 'wait' | 'leave';

@Injectable({ providedIn: 'root' })
export class KeelFollowedActions {
  private readonly funcs = new Set<string>();
  private readonly ended = new Subject<string>();

  readonly ended$ = this.ended.asObservable();

  finished(func: string): void {
    this.ended.next(func);
  }

  running(func: string): boolean {
    return this.funcs.has(func);
  }

  async during<T>(func: string, followed: Promise<T>): Promise<T> {
    this.funcs.add(func);
    try {
      return await followed;
    } finally {
      this.funcs.delete(func);
    }
  }
}

function pathOf(navigation: Navigation): string[] {
  const url = navigation.finalUrl ?? navigation.extractedUrl;
  return url.root.children[PRIMARY_OUTLET]?.segments.map((segment) => segment.path) ?? [];
}

function returned(navigation: Navigation): boolean {
  return navigation.trigger === 'imperative' && navigation.extras.state?.[RETURN_STATE] === true;
}

export function arrivalOf(router: Router, running: boolean): Arrival {
  const navigation = router.getCurrentNavigation() ?? router.lastSuccessfulNavigation;
  const before = navigation?.previousNavigation ?? null;
  if (navigation === null || before === null || navigation.trigger !== 'imperative') {
    return 'leave';
  }
  if (returned(navigation)) {
    return running ? 'leave' : 'wait';
  }
  const from = pathOf(before);
  const inside = from.length === 0 || from[0] === SCREEN_PATH;
  return inside && from.join('/') !== pathOf(navigation).join('/') ? 'run' : 'leave';
}

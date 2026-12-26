import { Location } from '@angular/common';
import { Injectable, inject } from '@angular/core';
import { Router } from '@angular/router';
import { PhxTabsService, type PhxTab } from '@globalart/phoenix-ui';
import { KEEL_WORKSPACE } from './workspace';

export const SCREEN_PATH = 'f';

export interface ScreenTarget {
  screen: string;
  params: Record<string, unknown>;
  state?: Record<string, unknown>;
  agreed?: boolean;
  fragment?: string;
}

export function objectTab(url: string, target: ScreenTarget, label: string): PhxTab {
  return { id: url, label, data: { func: target.screen, params: target.params } };
}

@Injectable({ providedIn: 'root' })
export class KeelNavigation {
  private readonly router = inject(Router);
  private readonly location = inject(Location);
  private readonly tabs = inject(PhxTabsService);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });

  url(target: ScreenTarget): string {
    const tree = this.router.createUrlTree([`/${SCREEN_PATH}`, target.screen], {
      queryParams: target.params,
      fragment: target.fragment,
    });
    return this.router.serializeUrl(tree);
  }

  screen(target: ScreenTarget): Promise<boolean> {
    if (target.agreed === true) {
      this.workspace?.agree?.();
    }
    return this.child(this.url(target), undefined, target.state);
  }

  object(target: ScreenTarget, label: string): Promise<boolean> {
    const url = this.url(target);
    if (this.workspace === null) {
      this.tabs.open(objectTab(url, target, label));
    }
    return this.child(url, label);
  }

  replace(target: ScreenTarget): Promise<boolean> {
    if (target.agreed === true) {
      this.workspace?.agree?.();
    }
    const url = this.url(target);
    return (
      this.workspace?.replace?.(url) ??
      this.router.navigateByUrl(this.workspace?.address?.(url) ?? url, {
        replaceUrl: true,
        state: target.state,
      })
    );
  }

  back(): void {
    this.location.back();
  }

  leave(): void {
    if (this.workspace === null) {
      this.location.back();
      return;
    }
    this.workspace.leaveChild();
  }

  private child(url: string, label?: string, state?: Record<string, unknown>): Promise<boolean> {
    const host = this.workspace;
    if (host !== null) {
      host.expectChild(host.activeId(), label);
    }
    const address = host?.address?.(url) ?? url;
    return state === undefined
      ? this.router.navigateByUrl(address)
      : this.router.navigateByUrl(address, { state });
  }
}

export function screenNavigation(
  navigation: KeelNavigation,
  parked: () => boolean,
  refused: () => void,
): KeelNavigation {
  const whileShown = <T>(run: () => T, otherwise: T): T => {
    if (!parked()) {
      return run();
    }
    refused();
    return otherwise;
  };
  return Object.assign(Object.create(navigation) as KeelNavigation, {
    screen: (target: ScreenTarget) =>
      whileShown(() => navigation.screen(target), Promise.resolve(false)),
    object: (target: ScreenTarget, label: string) =>
      whileShown(() => navigation.object(target, label), Promise.resolve(false)),
    replace: (target: ScreenTarget) =>
      whileShown(() => navigation.replace(target), Promise.resolve(false)),
    back: () => whileShown(() => navigation.back(), undefined),
    leave: () => whileShown(() => navigation.leave(), undefined),
  });
}

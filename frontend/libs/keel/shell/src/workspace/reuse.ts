import { Injectable, inject, type ComponentRef } from '@angular/core';
import {
  ChildrenOutletContexts,
  PRIMARY_OUTLET,
  UrlSerializer,
  type ActivatedRouteSnapshot,
  type DetachedRouteHandle,
  type RouteReuseStrategy,
} from '@angular/router';
import { AT_PARAM, KeelScreenComponent } from '@globalart/keel/renderer';

interface ScreenHandle {
  componentRef: ComponentRef<KeelScreenComponent>;
}

interface KeptScreen {
  url: string;
  handle: DetachedRouteHandle & ScreenHandle;
}

interface Departure {
  tab: string;
  url: string;
}

function screenOf(kept: KeptScreen): KeelScreenComponent {
  return kept.handle.componentRef.instance;
}

function isScreenRoute(route: ActivatedRouteSnapshot): boolean {
  return route.routeConfig?.component === KeelScreenComponent;
}

const PANEL_PARAMS: readonly string[] = ['selected', AT_PARAM];

@Injectable({ providedIn: 'root' })
export class KeelKeptScreens {
  private readonly contexts = inject(ChildrenOutletContexts);
  private readonly serializer = inject(UrlSerializer);
  private readonly screens = new Map<string, KeptScreen>();
  private departure: Departure | null = null;
  private arrival: string | null = null;

  current(): KeelScreenComponent | null {
    let context = this.contexts.getContext(PRIMARY_OUTLET);
    while (context !== null) {
      const component: unknown =
        context.outlet?.isActivated === true ? context.outlet.component : null;
      if (component instanceof KeelScreenComponent) {
        return component;
      }
      context = context.children.getContext(PRIMARY_OUTLET);
    }
    return null;
  }

  settle(): void {
    this.departure = null;
    this.arrival = null;
  }

  depart(tab: string, url: string): void {
    this.departure = { tab, url };
  }

  expect(tab: string, url: string): void {
    const kept = this.screens.get(tab);
    if (kept === undefined || !this.sameScreen(kept.url, url)) {
      return;
    }
    if (screenOf(kept).spent()) {
      this.discard(tab);
    } else {
      this.arrival = tab;
    }
  }

  private sameScreen(held: string, url: string): boolean {
    if (held === url) {
      return true;
    }
    const trees = [held, url].map((address) => this.serializer.parse(address));
    const panelled = trees.some((tree) => PANEL_PARAMS.some((key) => key in tree.queryParams));
    const [first, second] = trees.map((tree) => {
      tree.queryParams = Object.fromEntries(
        Object.entries(tree.queryParams)
          .filter(([key]) => !PANEL_PARAMS.includes(key))
          .sort(([a], [b]) => a.localeCompare(b)),
      );
      if (panelled) {
        tree.fragment = null;
      }
      return this.serializer.serialize(tree);
    });
    return first === second;
  }

  departing(): boolean {
    return this.departure !== null;
  }

  returning(): DetachedRouteHandle | null {
    return this.arrival === null ? null : (this.screens.get(this.arrival)?.handle ?? null);
  }

  keep(handle: DetachedRouteHandle): void {
    if (this.departure === null) {
      return;
    }
    const { tab, url } = this.departure;
    this.discard(tab);
    const kept = { url, handle: handle as DetachedRouteHandle & ScreenHandle };
    this.screens.set(tab, kept);
    screenOf(kept).park();
  }

  attached(): void {
    const kept = this.arrival === null ? undefined : this.screens.get(this.arrival);
    if (this.arrival === null || kept === undefined) {
      return;
    }
    this.screens.delete(this.arrival);
    this.arrival = null;
    screenOf(kept).resume();
  }

  urlOf(tab: string): string | null {
    return this.screens.get(tab)?.url ?? null;
  }

  unsaved(tab: string): boolean {
    const kept = this.screens.get(tab);
    return kept !== undefined && screenOf(kept).unsaved();
  }

  discard(tab: string): void {
    const kept = this.screens.get(tab);
    if (kept !== undefined) {
      this.screens.delete(tab);
      kept.handle.componentRef.destroy();
    }
  }

  retain(tabs: ReadonlySet<string>): void {
    for (const tab of [...this.screens.keys()]) {
      if (!tabs.has(tab)) {
        this.discard(tab);
      }
    }
  }

  clear(): void {
    this.retain(new Set());
  }
}

@Injectable()
export class KeelRouteReuse implements RouteReuseStrategy {
  private readonly kept = inject(KeelKeptScreens);

  shouldDetach(route: ActivatedRouteSnapshot): boolean {
    return isScreenRoute(route) && this.kept.departing();
  }

  store(route: ActivatedRouteSnapshot, handle: DetachedRouteHandle | null): void {
    if (!isScreenRoute(route)) {
      return;
    }
    if (handle === null) {
      this.kept.attached();
    } else {
      this.kept.keep(handle);
    }
  }

  shouldAttach(route: ActivatedRouteSnapshot): boolean {
    return this.retrieve(route) !== null;
  }

  retrieve(route: ActivatedRouteSnapshot): DetachedRouteHandle | null {
    return isScreenRoute(route) ? this.kept.returning() : null;
  }

  shouldReuseRoute(future: ActivatedRouteSnapshot, current: ActivatedRouteSnapshot): boolean {
    if (future.routeConfig !== current.routeConfig) {
      return false;
    }
    return !isScreenRoute(future) || (!this.kept.departing() && this.kept.returning() === null);
  }
}

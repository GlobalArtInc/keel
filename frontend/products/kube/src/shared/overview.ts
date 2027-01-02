import { Location } from '@angular/common';
import { DestroyRef, computed, inject, signal } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { KeelClient, KeelDescriptors, KeelEvents, KeelI18n } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  injectKeelViewContext,
  invalidations,
  opensElsewhere,
} from '@globalart/keel/renderer';
import type { PhxStatTilePick } from '@globalart/phoenix-ui/stat';
import { OBJECT_GET, type Refusal } from '../object/object';
import { callErrorOf } from './call';
import { Reader } from './reader';
import {
  elsewhereText,
  noneText,
  overviewParams,
  shownText,
  type NamespacesShown,
} from './showing';

export const OVERVIEW_MASKS: readonly string[] = ['kube.object.*', 'kube.cluster.*'];

const VIEW = 'kube.overview';

export const OVERVIEW_KEYS = {
  refresh: `${VIEW}.refresh`,
  shown: `${VIEW}.nodes.shown`,
  stale: 'kube.object.view.stale',
  deniedNamed: `${VIEW}.part.deniedNamed`,
  unreadNamed: `${VIEW}.part.unreadNamed`,
} as const;

export interface OverviewAnswer {
  cluster: { id: string; name: string };
  refusal: Refusal | null;
  namespaces: NamespacesShown;
  elsewhere: number;
  denied: string[];
  unread: string[];
}

export interface OverviewEntry {
  kind: string;
  name: string;
  namespace?: string | null;
  object: string | null;
}

export interface OverviewCount {
  kind: string;
  screen: string | null;
}

export class OverviewSource<T extends OverviewAnswer> {
  private readonly client = inject(KeelClient);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly navigation = inject(KeelNavigation);
  private readonly location = inject(Location);
  private readonly i18n = inject(KeelI18n);
  private readonly params = overviewParams(injectKeelViewContext().params);
  private readonly cluster = this.params.cluster;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);

  readonly reader = new Reader<T>(() => this.client.call<T>(this.func, this.params));
  readonly failed = signal<CallError | null>(null);
  private readonly functions = signal<ReadonlySet<string>>(new Set());
  readonly screens = this.functions.asReadonly();

  readonly page = this.reader.data.asReadonly();
  readonly content = computed(() => {
    const page = this.page();
    return page === null || page.refusal !== null ? null : page;
  });
  readonly narrowed = computed(() => {
    const page = this.content();
    return page === null ? null : shownText(page.namespaces, this.translate);
  });
  readonly linked = computed(() => this.can(OBJECT_GET));

  constructor(readonly func: string) {
    invalidations(inject(KeelEvents).dataInvalidate$, () => OVERVIEW_MASKS)
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.reader.refresh());
    inject(KEEL_WORKSPACE, { optional: true })
      ?.refreshes.pipe(takeUntilDestroyed())
      .subscribe(() => this.load());
    inject(DestroyRef).onDestroy(() => this.reader.close());
    this.load();
  }

  load(): void {
    void this.readFunctions();
    this.reader.load();
  }

  can(func: string): boolean {
    return this.functions().has(func);
  }

  others(count = 0): string | null {
    return elsewhereText(count, this.translate);
  }

  none(usual: string, elsewhere = 0): string {
    return noneText(elsewhere, usual, this.translate);
  }

  openObject(id: string): void {
    void this.navigation.screen({ screen: OBJECT_GET, params: { id, cluster: this.cluster } });
  }

  openScreen(screen: string): void {
    void this.navigation.screen(this.screenTarget(screen));
  }

  screenHref(screen: string | null): string | null {
    return screen !== null && this.can(screen)
      ? this.location.prepareExternalUrl(this.navigation.url(this.screenTarget(screen)))
      : null;
  }

  pickCount({ tile, event }: PhxStatTilePick, counts: readonly OverviewCount[]): void {
    const screen = counts.find((count) => count.kind === tile.id)?.screen;
    if (screen && !opensElsewhere(event)) {
      event.preventDefault();
      this.openScreen(screen);
    }
  }

  private screenTarget(screen: string) {
    return { screen, params: { cluster: this.cluster } };
  }

  private async readFunctions(): Promise<void> {
    try {
      const listed = await this.descriptors.list();
      this.functions.set(new Set(listed.map((entry) => entry.name)));
    } catch (error: unknown) {
      this.failed.set(callErrorOf(error));
    }
  }
}

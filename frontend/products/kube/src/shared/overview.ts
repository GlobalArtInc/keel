import { DestroyRef, computed, inject, signal } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { KeelClient, KeelDescriptors, KeelEvents } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  injectKeelViewContext,
  invalidations,
} from '@globalart/keel/renderer';
import { OBJECT_GET } from '../object/object';
import { callErrorOf } from './call';
import { Reader } from './reader';

export const OVERVIEW_MASKS: readonly string[] = ['kube.object.*', 'kube.cluster.*'];

const VIEW = 'kube.overview';

export const OVERVIEW_KEYS = {
  refresh: `${VIEW}.refresh`,
  shown: `${VIEW}.nodes.shown`,
  stale: 'kube.object.view.stale',
  deniedNamed: `${VIEW}.part.deniedNamed`,
  unreadNamed: `${VIEW}.part.unreadNamed`,
} as const;

export interface OverviewRefusal {
  reason: string;
  title: string;
  text: string;
}

export interface OverviewAnswer {
  cluster: { id: string; name: string };
  refusal: OverviewRefusal | null;
  denied: string[];
  unread: string[];
}

export interface OverviewEntry {
  kind: string;
  name: string;
  namespace?: string | null;
  object: string | null;
}

export class OverviewSource<T extends OverviewAnswer> {
  private readonly client = inject(KeelClient);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly navigation = inject(KeelNavigation);
  private readonly cluster = String(injectKeelViewContext().params['cluster'] ?? '');

  readonly reader = new Reader<T>(() => this.client.call<T>(this.func, { cluster: this.cluster }));
  readonly failed = signal<CallError | null>(null);
  private readonly functions = signal<ReadonlySet<string>>(new Set());

  readonly page = this.reader.data.asReadonly();
  readonly content = computed(() => {
    const page = this.page();
    return page === null || page.refusal !== null ? null : page;
  });
  readonly linked = computed(() => this.can(OBJECT_GET));

  constructor(private readonly func: string) {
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

  openObject(id: string): void {
    void this.navigation.screen({ screen: OBJECT_GET, params: { id, cluster: this.cluster } });
  }

  openScreen(screen: string): void {
    void this.navigation.screen({ screen, params: { cluster: this.cluster } });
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

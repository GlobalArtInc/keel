import { Injectable, computed, inject, signal } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import type { Boot, BootPrincipal } from '@globalart/keel/meta';
import { Subject, firstValueFrom, type Observable } from 'rxjs';
import { KeelCallError, KeelClient, SU_ENDED_KEY, type Fetched } from './client';
import { KeelI18n } from './i18n';

function actsForAnother(principal: BootPrincipal | null): boolean {
  return principal?.actor?.via === 'su';
}

@Injectable({ providedIn: 'root' })
export class KeelBoot {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly held = signal<Fetched<Boot> | null>(null);
  private readonly ends = new Subject<void>();
  private pending: Promise<Boot> | null = null;
  private again = false;
  private refused = false;
  private switches = 0;

  readonly suEnded: Observable<void> = this.ends.asObservable();
  readonly payload = computed(() => this.held()?.body ?? null);
  readonly loaded = computed(() => this.held() !== null);
  readonly principal = computed(() => this.payload()?.principal ?? null);
  readonly products = computed(() => this.payload()?.products ?? []);
  readonly brand = computed(() => this.payload()?.brand ?? null);
  readonly menu = computed(() => this.payload()?.menu ?? []);
  readonly views = computed(() => this.payload()?.views ?? []);
  readonly meta = computed(() => this.payload()?.meta ?? null);

  constructor() {
    this.client.metaChanged.pipe(takeUntilDestroyed()).subscribe(() => this.revalidate());
  }

  load(): Promise<Boot> {
    return this.pending ?? this.fetch(this.held()?.etag ?? null);
  }

  refresh(): Promise<Boot> {
    return this.fetch(null);
  }

  revalidate(): void {
    if (!this.loaded()) {
      return;
    }
    if (this.pending === null) {
      void this.load().catch(() => undefined);
    } else {
      this.again = true;
    }
  }

  async switching<T>(change: () => Promise<T>): Promise<T> {
    this.switches += 1;
    try {
      return await change();
    } finally {
      this.switches -= 1;
    }
  }

  keepZone(id: string, tz: string): void {
    const held = this.held();
    const principal = held?.body.principal;
    if (!held || principal?.id !== id || principal.tz) {
      return;
    }
    this.held.set({ ...held, body: { ...held.body, principal: { ...principal, tz } } });
  }

  drop(): void {
    this.pending = null;
    this.again = false;
    this.held.set(null);
  }

  private fetch(etag: string | null): Promise<Boot> {
    this.again = false;
    const pending = this.read(etag).then(async (fetched) => {
      const shown = this.held();
      const next = fetched ?? shown;
      if (next === null) {
        throw new TypeError('the boot answered not modified before any payload was held');
      }
      const lang = this.i18n.lang();
      if (shown !== null && shown.body.meta !== next.body.meta && lang !== null) {
        await this.i18n.load(lang);
      }
      if (this.pending === pending) {
        this.hold(next);
      }
      return next.body;
    });
    this.pending = pending;
    pending.then(
      () => this.settle(pending, this.again),
      () => this.settle(pending, false),
    );
    return pending;
  }

  private async read(etag: string | null): Promise<Fetched<Boot> | null> {
    try {
      return await firstValueFrom(this.client.boot(etag));
    } catch (error: unknown) {
      if (!(error instanceof KeelCallError) || error.error.key !== SU_ENDED_KEY) {
        throw error;
      }
      this.refused = true;
      this.again = false;
      return firstValueFrom(this.client.boot(null));
    }
  }

  private hold(next: Fetched<Boot>): void {
    const ended = this.refused || actsForAnother(this.principal());
    const after = next.body.principal ?? null;
    this.refused = false;
    this.held.set(next);
    if (ended && this.switches === 0 && after !== null && !actsForAnother(after)) {
      this.ends.next();
    }
  }

  private settle(pending: Promise<Boot>, again: boolean): void {
    if (this.pending !== pending) {
      return;
    }
    this.pending = null;
    this.again = false;
    if (again) {
      this.revalidate();
    }
  }
}

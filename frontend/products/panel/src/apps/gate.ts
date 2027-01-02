import { DOCUMENT } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import { DestroyRef, Injectable, InjectionToken, computed, inject, signal } from '@angular/core';
import {
  KeelClient,
  KeelDescriptors,
  TASK_GET,
  type CallOptions,
  type TaskDetail,
} from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { CallError, Envelope } from '@globalart/keel/meta';
import { KeelActionRunner, type ActionRequest } from '@globalart/keel/renderer';
import { firstValueFrom } from 'rxjs';
import {
  CONTAINERS_PRODUCT,
  ENABLE_ACTION,
  HOSTING_CATALOG,
  LIVE_POLL_MS,
  PRODUCT_LIST,
  SYSTEM_GET,
  type Containers,
  type HostingCatalog,
  type SystemInfo,
  type SystemSnapshot,
} from './apps';

export const PAGE_RELOAD = new InjectionToken<() => void>('PANEL_PAGE_RELOAD', {
  providedIn: 'root',
  factory: () => {
    const document = inject(DOCUMENT);
    return () => document.location.reload();
  },
});

export interface Answered<T> {
  envelope: Envelope<T>;
  silent: boolean;
}

const SILENT_STATUSES: readonly number[] = [0, 502, 503, 504];

export async function asked<T>(
  client: KeelClient,
  func: string,
  params: unknown,
  options: CallOptions = {},
): Promise<Answered<T>> {
  try {
    return { envelope: await firstValueFrom(client.call<T>(func, params, options)), silent: false };
  } catch (error: unknown) {
    const silent = error instanceof HttpErrorResponse && SILENT_STATUSES.includes(error.status);
    return { envelope: { ok: false, error: unreachable(error) }, silent };
  }
}

export async function readSystem(client: KeelClient): Promise<SystemInfo | null> {
  const { envelope } = await asked<SystemSnapshot>(client, SYSTEM_GET, {});
  return envelope.ok ? envelope.data.system : null;
}

@Injectable({ providedIn: 'root' })
export class AppsGate {
  private readonly reload = inject(PAGE_RELOAD);
  private unready = false;
  private reloading = false;

  sees(containers: Containers): void {
    if (containers !== 'on') {
      this.unready = true;
    } else if (this.unready && !this.reloading) {
      this.reloading = true;
      this.reload();
    }
  }
}

export interface ShelfLoading {
  phase: 'loading';
}

export interface ShelfFailed {
  phase: 'failed';
  error: CallError;
}

export interface ShelfReady {
  phase: 'ready';
  catalog: HostingCatalog;
}

export type ShelfState = ShelfLoading | ShelfFailed | ShelfReady;

@Injectable()
export class AppsShelf {
  private readonly client = inject(KeelClient);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly runner = inject(KeelActionRunner);
  private readonly gate = inject(AppsGate);
  private timer: ReturnType<typeof setTimeout> | null = null;
  private reading = 0;
  private ordered = false;
  private gone = false;

  private readonly held = signal<ShelfState>({ phase: 'loading' });
  private readonly task = signal<TaskDetail | null>(null);
  private readonly request = signal<ActionRequest | null>(null);
  private readonly running = signal(false);

  readonly state = this.held.asReadonly();
  readonly progress = this.task.asReadonly();
  readonly enabling = this.running.asReadonly();
  readonly enableable = computed(() => this.request() !== null);
  readonly catalog = computed(() => {
    const state = this.held();
    return state.phase === 'ready' ? state.catalog : null;
  });

  constructor() {
    inject(DestroyRef).onDestroy(() => {
      this.gone = true;
      this.stop();
    });
  }

  async load(): Promise<void> {
    this.stop();
    const reading = ++this.reading;
    const { envelope, silent } = await asked<HostingCatalog>(this.client, HOSTING_CATALOG, {});
    if (this.gone || reading !== this.reading) {
      return;
    }
    if (!envelope.ok) {
      if (silent && this.awaits(this.catalog())) {
        this.again();
      } else {
        this.held.set({ phase: 'failed', error: envelope.error });
      }
      return;
    }
    const catalog = envelope.data;
    this.held.set({ phase: 'ready', catalog });
    this.gate.sees(catalog.containers);
    if (catalog.containers === 'off' || catalog.containers === 'failed') {
      await this.prepare();
    }
    if (this.awaits(catalog)) {
      await this.follow(catalog, reading);
      if (!this.gone && reading === this.reading) {
        this.again();
      }
    }
  }

  async enable(): Promise<void> {
    const request = this.request();
    if (request === null || this.running()) {
      return;
    }
    this.running.set(true);
    try {
      const outcome = await this.runner.run(request);
      if (outcome?.ok) {
        this.ordered = true;
        await this.load();
      }
    } finally {
      this.running.set(false);
    }
  }

  private awaits(catalog: HostingCatalog | null): boolean {
    return catalog?.containers === 'enabling' || (this.ordered && catalog?.containers === 'off');
  }

  private async follow(catalog: HostingCatalog, reading: number): Promise<void> {
    const id = catalog.task?.id ?? null;
    if (id === null) {
      this.task.set(null);
      return;
    }
    const { envelope } = await asked<TaskDetail>(this.client, TASK_GET, { id });
    if (envelope.ok && !this.gone && reading === this.reading) {
      this.task.set(envelope.data);
    }
  }

  private async prepare(): Promise<void> {
    const descriptor = await this.descriptors.get(PRODUCT_LIST).catch(() => null);
    const action = descriptor?.ui?.actions?.find((entry) => entry.id === ENABLE_ACTION);
    this.request.set(
      descriptor === null || action === undefined
        ? null
        : { descriptor, action, rows: [{ id: CONTAINERS_PRODUCT }] },
    );
  }

  private again(): void {
    this.timer = setTimeout(() => void this.load(), LIVE_POLL_MS);
  }

  private stop(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }
}

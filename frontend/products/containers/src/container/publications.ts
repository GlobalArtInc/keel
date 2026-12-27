import { DestroyRef, effect, inject, signal, untracked } from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { NavigationEnd, Router } from '@angular/router';
import {
  KeelCallError,
  KeelClient,
  KeelDates,
  KeelDescriptors,
  KeelEvents,
  KeelI18n,
} from '@globalart/keel/client';
import type { Action, CallError, Descriptor, ListQuery, Page } from '@globalart/keel/meta';
import {
  KeelActionRunner,
  KeelNavigation,
  actionOf,
  iconOf,
  invalidations,
  isHidden,
  screenParamsOf,
} from '@globalart/keel/renderer';
import type { PhxIconName } from '@globalart/phoenix-ui';
import { filter, firstValueFrom } from 'rxjs';
import {
  KEYS,
  PUBLICATION_ACTIONS,
  PUBLICATION_LIST,
  PUBLICATION_MASKS,
  PUBLICATION_PAGE,
  callErrorOf,
  type PublicationRow,
} from './container';

export const LOOPBACK = '127.0.0.1';

const UNAVAILABLE: readonly string[] = ['not_found', 'forbidden'];

export const PUBLICATION_STYLES = `
  tbody td {
    vertical-align: middle;
  }
  .domain {
    display: inline-block;
  }
  a.domain {
    color: var(--phx-accent-text);
    text-decoration: none;
  }
  a.domain:hover,
  a.domain:focus-visible {
    text-decoration: underline;
  }
  a.domain phx-icon {
    margin-left: 4px;
    vertical-align: middle;
  }
  .detail {
    display: block;
    font: var(--phx-text-14);
    color: var(--phx-ink-muted);
  }
  .detail.warned {
    color: color-mix(in srgb, var(--phx-warning) 65%, var(--phx-ink));
  }
  .actions {
    width: 1%;
    white-space: nowrap;
  }
  .tools {
    --phx-control-height: 28px;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
  }
  .unread {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    color: color-mix(in srgb, var(--phx-warning) 65%, var(--phx-ink));
  }
`;

export interface ContainerScope {
  container: string;
}

export interface ProjectScope {
  server: string;
  project: string;
}

export type PublicationScope = ContainerScope | ProjectScope;

export interface Published {
  descriptor: Descriptor;
  rows: PublicationRow[];
}

export interface Offered {
  action: Action;
  label: string;
  icon: PhxIconName | null;
}

export interface Site {
  domain: string;
  url: string | null;
  detail: string;
  isWarning: boolean;
}

export interface ShownPublication {
  row: PublicationRow | null;
  site: Site | null;
  publish: Offered | null;
  menu: Offered[];
}

export interface ActedLine {
  key: string;
  row: PublicationRow | null;
}

export class Publications {
  private readonly client = inject(KeelClient);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly runner = inject(KeelActionRunner);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly navigation = inject(KeelNavigation);

  private turn = 0;
  private reading = false;
  private outdated = false;
  private gone = false;

  readonly published = signal<Published | null>(null);
  readonly failure = signal<CallError | null>(null);
  readonly acting = signal<string | null>(null);

  constructor(private readonly scope: () => PublicationScope) {
    effect(() => {
      this.scope();
      untracked(() => this.refresh());
    });
    invalidations(inject(KeelEvents).dataInvalidate$, () => PUBLICATION_MASKS)
      .pipe(takeUntilDestroyed())
      .subscribe(() => this.refresh());
    const router = inject(Router);
    const home = router.url;
    let away = false;
    router.events
      .pipe(
        filter((event): event is NavigationEnd => event instanceof NavigationEnd),
        takeUntilDestroyed(),
      )
      .subscribe((event) => {
        if (event.urlAfterRedirects !== home) {
          away = true;
        } else if (away) {
          away = false;
          this.load();
        }
      });
    inject(DestroyRef).onDestroy(() => (this.gone = true));
  }

  load(): void {
    if (this.gone) {
      return;
    }
    const turn = ++this.turn;
    this.reading = true;
    this.outdated = false;
    this.read().then(
      (published) => this.settle(turn, published, null),
      (error: unknown) => {
        const failure = callErrorOf(error);
        const isUnavailable = UNAVAILABLE.includes(failure.code);
        this.settle(turn, isUnavailable ? null : this.published(), isUnavailable ? null : failure);
      },
    );
  }

  refresh(): void {
    if (this.reading) {
      this.outdated = true;
    } else {
      this.load();
    }
  }

  async act(action: Action, { key, row }: ActedLine): Promise<void> {
    const published = this.published();
    if (published === null || row === null || this.acting() !== null) {
      return;
    }
    const { descriptor } = published;
    const scope = { ...this.scope() };
    const screen = action.screen ?? null;
    if (screen !== null) {
      const params = screenParamsOf(descriptor, action, scope, { ...row });
      void this.navigation.screen({ screen, params });
      return;
    }
    this.acting.set(key);
    try {
      await this.runner.run({ descriptor, action, rows: [{ ...row }], screen: scope });
      this.load();
    } finally {
      this.acting.set(null);
    }
  }

  shownOf(row: PublicationRow | null): ShownPublication {
    const offered = row === null ? [] : this.offeredOf(row);
    return {
      row,
      site: row === null ? null : this.siteOf(row),
      publish: offered.find((entry) => entry.action.id === 'publish') ?? null,
      menu: offered.filter((entry) => entry.action.id !== 'publish'),
    };
  }

  private async read(): Promise<Published> {
    const descriptor = await this.descriptors.get(PUBLICATION_LIST);
    const query: ListQuery = {
      page: 1,
      pageSize: PUBLICATION_PAGE,
      scope: { ...this.scope() },
    };
    const envelope = await firstValueFrom(
      this.client.call<Page<PublicationRow>>(PUBLICATION_LIST, query),
    );
    if (!envelope.ok) {
      throw new KeelCallError(envelope.error);
    }
    return { descriptor, rows: envelope.data.data };
  }

  private settle(turn: number, published: Published | null, failure: CallError | null): void {
    if (turn !== this.turn || this.gone) {
      return;
    }
    this.reading = false;
    this.published.set(published);
    this.failure.set(failure);
    if (this.outdated) {
      this.load();
    }
  }

  private offeredOf(row: PublicationRow): Offered[] {
    const descriptor = this.published()?.descriptor;
    if (descriptor === undefined) {
      return [];
    }
    const scope = { principal: null, params: { ...this.scope() } };
    return PUBLICATION_ACTIONS.flatMap(({ id, allowed }) => {
      const action = actionOf(descriptor, id);
      if (action === null || !row[allowed] || isHidden(action, { ...row }, scope)) {
        return [];
      }
      const label = this.runner.label({ descriptor, action });
      return [{ action, label, icon: iconOf(action) }];
    });
  }

  private siteOf(row: PublicationRow): Site | null {
    const { domain, url, note } = row;
    if (domain === null) {
      return null;
    }
    if (note !== null) {
      return { domain, url, detail: note, isWarning: true };
    }
    return {
      domain,
      url,
      detail: this.certificateOf(row),
      isWarning: row.certificate === 'failed',
    };
  }

  private certificateOf({ certificate, certificateUntil }: PublicationRow): string {
    switch (certificate) {
      case 'issued':
        return certificateUntil === null
          ? ''
          : this.i18n.t(KEYS.certificateUntil, {
              date: this.dates.format(certificateUntil, {
                month: 'short',
                day: 'numeric',
                year: 'numeric',
              }),
            });
      case 'pending':
        return this.i18n.t(KEYS.certificatePending);
      case 'none':
        return this.i18n.t(KEYS.certificateNone);
      case 'failed':
        return this.i18n.t(KEYS.certificateFailed);
      default:
        return '';
    }
  }
}

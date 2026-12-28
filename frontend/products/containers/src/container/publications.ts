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
  FILE_ACTIONS,
  FILE_ADD,
  FILE_LIST,
  KEYS,
  PORT_ADD,
  PORT_CHANGES,
  PORT_LIST,
  PORT_REMOVAL,
  PUBLICATION_ACTIONS,
  PUBLICATION_LIST,
  PUBLICATION_MASKS,
  PUBLICATION_PAGE,
  callErrorOf,
  type FileRow,
  type PortRow,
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
  @media (hover: hover) {
    a.domain:hover {
      text-decoration: underline;
    }
  }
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

export interface Listed<Row> {
  descriptor: Descriptor;
  rows: Row[];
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

export interface OfferedPorts {
  changes: Offered[];
  removal: Offered[];
}

export class Listing<Row> {
  private readonly client = inject(KeelClient);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly runner = inject(KeelActionRunner);
  private readonly navigation = inject(KeelNavigation);

  private turn = 0;
  private reading = false;
  private outdated = false;
  private gone = false;

  readonly listed = signal<Listed<Row> | null>(null);
  readonly failure = signal<CallError | null>(null);
  readonly acting = signal<string | null>(null);

  constructor(
    private readonly func: string,
    private readonly scope: () => PublicationScope | null,
  ) {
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
    this.outdated = false;
    const scope = this.scope();
    if (scope === null) {
      this.reading = false;
      this.listed.set(null);
      this.failure.set(null);
      return;
    }
    this.reading = true;
    this.read(scope).then(
      (listed) => this.settle(turn, listed, null),
      (error: unknown) => {
        const failure = callErrorOf(error);
        const isUnavailable = UNAVAILABLE.includes(failure.code);
        this.settle(turn, isUnavailable ? null : this.listed(), isUnavailable ? null : failure);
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

  protected async perform(
    action: Action,
    key: string,
    cells?: Record<string, unknown>,
  ): Promise<void> {
    const listed = this.listed();
    const current = this.scope();
    if (listed === null || current === null || this.acting() !== null) {
      return;
    }
    const { descriptor } = listed;
    const scope = { ...current };
    const screen = action.screen ?? null;
    if (screen !== null) {
      const params = screenParamsOf(descriptor, action, scope, cells);
      void this.navigation.screen({ screen, params });
      return;
    }
    this.acting.set(key);
    try {
      const rows = cells === undefined ? [] : [cells];
      await this.runner.run({ descriptor, action, rows, screen: scope });
      this.load();
    } finally {
      this.acting.set(null);
    }
  }

  protected offeredBy(cells: Record<string, unknown>, ids: readonly string[]): Offered[] {
    const context = { principal: null, params: { ...this.scope() } };
    return ids.flatMap((id) => {
      const entry = this.entryOf(id);
      return entry === null || isHidden(entry.action, cells, context) ? [] : [entry];
    });
  }

  protected entryOf(id: string): Offered | null {
    const descriptor = this.listed()?.descriptor;
    if (descriptor === undefined) {
      return null;
    }
    const action = actionOf(descriptor, id);
    if (action === null) {
      return null;
    }
    const label = this.runner.label({ descriptor, action });
    return { action, label, icon: iconOf(action) };
  }

  private async read(scope: PublicationScope): Promise<Listed<Row>> {
    const descriptor = await this.descriptors.get(this.func);
    const query: ListQuery = {
      page: 1,
      pageSize: PUBLICATION_PAGE,
      scope: { ...scope },
    };
    const envelope = await firstValueFrom(this.client.call<Page<Row>>(this.func, query));
    if (!envelope.ok) {
      throw new KeelCallError(envelope.error);
    }
    return { descriptor, rows: envelope.data.data };
  }

  private settle(turn: number, listed: Listed<Row> | null, failure: CallError | null): void {
    if (turn !== this.turn || this.gone) {
      return;
    }
    this.reading = false;
    this.listed.set(listed);
    this.failure.set(failure);
    if (this.outdated) {
      this.load();
    }
  }
}

export class Publications extends Listing<PublicationRow> {
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  readonly published = this.listed;

  constructor(scope: () => PublicationScope) {
    super(PUBLICATION_LIST, scope);
  }

  async act(action: Action, { key, row }: ActedLine): Promise<void> {
    if (row !== null) {
      await this.perform(action, key, { ...row });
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

  private offeredOf(row: PublicationRow): Offered[] {
    const allowed = PUBLICATION_ACTIONS.filter((entry) => row[entry.allowed]);
    return this.offeredBy(
      { ...row },
      allowed.map((entry) => entry.id),
    );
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

export class Ports extends Listing<PortRow> {
  constructor(scope: () => ContainerScope | null) {
    super(PORT_LIST, scope);
  }

  act(action: Action, key: string, row: PortRow): Promise<void> {
    return this.perform(action, key, { ...row });
  }

  offeredOn(row: PortRow): OfferedPorts {
    return {
      changes: this.offeredBy({ ...row }, PORT_CHANGES),
      removal: this.offeredBy({ ...row }, PORT_REMOVAL),
    };
  }

  addition(): Offered | null {
    return this.entryOf(PORT_ADD);
  }

  add(action: Action): Promise<void> {
    return this.perform(action, PORT_ADD);
  }
}

export class Files extends Listing<FileRow> {
  constructor(scope: () => ContainerScope) {
    super(FILE_LIST, scope);
  }

  act(action: Action, row: FileRow): Promise<void> {
    return this.perform(action, row.id, { ...row });
  }

  offeredOn(row: FileRow): Offered[] {
    return this.offeredBy({ ...row }, FILE_ACTIONS);
  }

  addition(): Offered | null {
    return this.entryOf(FILE_ADD);
  }

  add(action: Action): Promise<void> {
    return this.perform(action, FILE_ADD);
  }
}

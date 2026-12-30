import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  inject,
  signal,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { Router } from '@angular/router';
import { KeelClient, KeelDescriptors, KeelI18n } from '@globalart/keel/client';
import { unreachable } from '@globalart/keel/forms';
import type { Action, CallError, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelActionRunner,
  KeelNavigation,
  RETRY_KEY,
  actionOf,
  describeError,
  injectKeelViewContext,
  type ScreenTarget,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxClipboardComponent,
  PhxErrorComponent,
  PhxIconComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { MailKeyComponent } from './mail-key.component';
import { MailRecordComponent } from './mail-record.component';
import { MailValueComponent } from './mail-value.component';
import {
  ADDRESS_LIST,
  CHECK_BUSY,
  KEYS,
  MAIL_CHECK,
  MAIL_KEY,
  MAIL_LIST,
  MAIL_PUBLISH,
  MAIL_RECORDS,
  RECORD_KINDS,
  SKELETON_WIDTHS,
  ZONE_RECORDS,
  addressUnknown,
  administers,
  allPlaced,
  recordLines,
  shownKey,
  shownRow,
  summaryOf,
  type MailCheck,
  type MailKey,
  type MailKeys,
  type MailRecords,
  type Published,
  type Summary,
} from './mail-domain';

const COPY_LINK_ITEM = 'copy-link';
const COMPONENT_LIST: ScreenTarget = { screen: 'keel.component.list', params: {} };
const BUSY_WAIT = 2000;
const BUSY_TRIES = 10;

interface Publisher {
  descriptor: Descriptor;
  action: Action;
}

@Component({
  selector: 'panel-mail-domain',
  imports: [
    MailKeyComponent,
    MailRecordComponent,
    MailValueComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxClipboardComponent,
    PhxErrorComponent,
    PhxIconComponent,
    PhxLoaderComponent,
    PhxNotFoundComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
  ],
  template: `
    @if (domain(); as name) {
      <phx-page-header
        [title]="name"
        leading="back"
        [menuItems]="menu()"
        (leadingClick)="leave()"
        (menuSelect)="copyLink()"
      >
        @if (summary(); as summary) {
          <span phxTitleSuffix class="sum sum--narrow" [attr.data-tone]="summary.tone">
            {{ t(summary.key, summary.params) }}
          </span>
        }
        @if (summary(); as summary) {
          <span phxActions class="sum sum--wide" [attr.data-tone]="summary.tone">
            {{ t(summary.key, summary.params) }}
          </span>
        }
        <div phxToolbar class="tools">
          @if (zoneTarget(); as target) {
            <p class="lead">
              {{ t(keys.zoneHere) }}.
              <a class="zone" [href]="url(target)" (click)="open($event, target)">{{
                t(keys.zoneOpen)
              }}</a>
            </p>
          } @else if (!zoneHidden()) {
            <p class="lead">{{ t(keys.zoneElsewhere) }}</p>
          }
          <button
            phxButton
            rounded
            type="button"
            icon="rotate-cw"
            class="again"
            [disabled]="running()"
            (click)="load()"
          >
            {{ t(keys.again) }}
          </button>
        </div>
      </phx-page-header>

      @if (published() && (running() || missing() > 0)) {
        <phx-banner class="published" status="info" [title]="t(keys.publishedTitle)">
          {{ t(keys.publishedText) }}
        </phx-banner>
      } @else if (missing() > 0) {
        @if (zoneTarget()) {
          @if (publisher(); as publisher) {
            <phx-banner
              class="publish"
              status="info"
              [title]="t(keys.hereTitle, { count: missing() })"
            >
              {{ t(keys.hereText) }}
              <button
                phxBannerActions
                phxButton="primary"
                type="button"
                icon="upload"
                class="publish-records"
                [loading]="publishing()"
                [disabled]="publishing()"
                (click)="publish()"
              >
                {{ publishLabel() }}
              </button>
            </phx-banner>
          }
        } @else {
          <phx-banner
            class="elsewhere"
            status="info"
            [title]="t(zoneHidden() ? keys.hiddenTitle : keys.elsewhereTitle)"
          >
            @if (!zoneHidden()) {
              {{ t(keys.elsewhereText, { name }) }}
            }
            <button
              phxBannerActions
              phxButton
              type="button"
              icon="copy"
              class="copy-all"
              (click)="copyAll()"
            >
              {{ t(keys.copyAll) }}
            </button>
          </phx-banner>
        }
      }

      @if (hidden()) {
        @if (admin) {
          <phx-banner class="address" status="info">
            {{ t(keys.addressNote) }}
            <button
              phxBannerActions
              phxButton
              type="button"
              class="enter-address"
              (click)="enterAddress()"
            >
              {{ t(keys.addressOpen) }}
            </button>
          </phx-banner>
        } @else {
          <phx-banner class="address" status="info">
            {{ t(keys.addressNoteClient) }} {{ t(keys.byAdmin) }}.
          </phx-banner>
        }
      }

      <phx-panel padding="compact">
        <div class="caption">
          <h2>{{ t(keys.title) }}</h2>
          @if (running()) {
            <span class="asking">{{ t(keys.running) }}</span>
          }
        </div>
        @if (checkFailure(); as error) {
          <phx-error [text]="describe(error)" [retryLabel]="t(retry)" (retry)="load()" />
        } @else if (running()) {
          <ul class="checks">
            @for (kind of kinds; track kind) {
              <li class="check" [attr.data-record]="kind" data-status="running">
                <span class="check__icon"><phx-loader [size]="20" /></span>
                <div class="check__top">
                  <b
                    >{{ t('hosting.mail.check.what.' + kind)
                    }}<small>{{ kind.toUpperCase() }}</small></b
                  >
                </div>
                <div class="check__content">
                  <div class="skeleton" [style.width.%]="widths[kind]"></div>
                </div>
              </li>
            }
          </ul>
        } @else {
          <ul class="checks">
            @for (row of rows(); track row.record) {
              <li
                class="check"
                [attr.data-record]="row.record"
                [attr.data-status]="row.status"
                [attr.data-tone]="row.tone"
              >
                <span class="check__icon"><phx-icon [name]="row.icon" /></span>
                <div class="check__top">
                  <b
                    >{{ t('hosting.mail.check.what.' + row.record)
                    }}<small>{{ row.record.toUpperCase() }}</small></b
                  >
                  <span class="check__status">{{
                    t('hosting.mail.check.status.' + row.status)
                  }}</span>
                </div>
                <div class="check__content">
                  @if (!(published() && row.missing)) {
                    <p class="check__say">{{ t(row.say.key, row.say.params) }}</p>
                  }
                  @if (row.found !== null) {
                    <p class="check__found">
                      {{ t(keys.now) }}:
                      <span class="mono"><panel-mail-value [value]="row.found" /></span>
                    </p>
                  }
                  @if (row.add !== null) {
                    <div class="add">
                      <span class="add__label">{{ t(keys.add) }}</span>
                      <span class="add__row">
                        <span class="add__value">
                          <panel-mail-value [value]="row.add" />
                        </span>
                        <phx-clipboard [text]="row.add" />
                      </span>
                    </div>
                  }
                  @if (row.needed; as record) {
                    <panel-mail-record [record]="record" [domain]="name" />
                  }
                  @if (row.setup) {
                    <p class="check__setup">
                      <a class="zone" [href]="url(components)" (click)="open($event, components)">{{
                        t(keys.setupOpen)
                      }}</a>
                    </p>
                  }
                  @if (row.hint; as hint) {
                    <p class="check__hint">{{ t(hint.key, hint.params) }}</p>
                  }
                </div>
              </li>
            }
          </ul>
        }
      </phx-panel>

      <phx-panel padding="compact" class="signing">
        <h2 class="signing__title">{{ t(keys.keyTitle) }}</h2>
        @if (keyFailure(); as error) {
          <phx-error [text]="describe(error)" [retryLabel]="t(retry)" (retry)="retryKey()" />
        } @else if (signingKey(); as shown) {
          <panel-mail-key [shown]="shown" />
        } @else {
          <div class="loading"><phx-loader [size]="24" /></div>
        }
      </phx-panel>
    } @else {
      @if (failure(); as error) {
        @if (error.code === 'not_found') {
          <phx-not-found [title]="describe(error)" [actionLabel]="null" />
        } @else {
          <phx-panel>
            <phx-error [text]="describe(error)" [retryLabel]="t(retry)" (retry)="load()" />
          </phx-panel>
        }
      } @else {
        <phx-panel>
          <div class="loading"><phx-loader [size]="24" /></div>
        </phx-panel>
      }
    }
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-width: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink);
    }
    phx-banner {
      display: block;
    }
    .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
    .sum {
      display: inline-flex;
      align-items: center;
      gap: 8px;
      font: var(--phx-text-14);
      white-space: nowrap;
    }
    .sum::before {
      width: 8px;
      height: 8px;
      content: '';
      background-color: var(--phx-ink-muted);
      border-radius: var(--phx-radius-full);
    }
    .sum[data-tone='success']::before {
      background-color: var(--phx-success);
    }
    .sum[data-tone='warning']::before {
      background-color: var(--phx-warning);
    }
    .sum[data-tone='danger']::before {
      background-color: var(--phx-danger);
    }
    .sum[data-tone='info']::before {
      background-color: var(--phx-info);
    }
    .sum--wide {
      min-height: var(--phx-control-height);
    }
    .sum--narrow {
      display: none;
    }
    .tools {
      display: flex;
      flex-direction: column;
      align-items: flex-start;
      gap: 16px;
      min-width: 0;
    }
    .lead {
      margin: 0;
      color: var(--phx-ink-muted);
    }
    .zone {
      color: var(--phx-accent-text);
    }
    .caption {
      display: flex;
      align-items: center;
      gap: 12px;
      margin-bottom: 8px;
    }
    h2 {
      flex: 1;
      margin: 0;
      font: var(--phx-heading-18);
    }
    .asking {
      color: var(--phx-ink-muted);
    }
    .signing__title {
      margin-bottom: 16px;
    }
    .checks {
      margin: 0;
      padding: 0;
      list-style: none;
    }
    .check {
      display: grid;
      grid-template-columns: 20px 210px minmax(0, 1fr);
      gap: 0 14px;
      padding: 16px 0;
      border-top: 1px solid var(--phx-line);
    }
    .check:last-child {
      padding-bottom: 4px;
    }
    .check__icon {
      display: flex;
      align-items: flex-start;
      color: var(--phx-ink-muted);
    }
    .check[data-tone='ok'] .check__icon {
      color: var(--phx-success);
    }
    .check[data-tone='warning'] .check__icon {
      color: var(--phx-warning);
    }
    .check[data-tone='error'] .check__icon {
      color: var(--phx-danger);
    }
    b {
      display: block;
      font-weight: 500;
    }
    small {
      margin-left: 6px;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
    }
    .check__status {
      display: block;
      color: var(--phx-ink-muted);
    }
    .check[data-tone='warning'] .check__status {
      color: var(--phx-warning);
    }
    .check[data-tone='error'] .check__status {
      color: var(--phx-danger);
    }
    .check__content {
      min-width: 0;
    }
    .check__say,
    .check__found,
    .check__hint,
    .check__setup {
      margin: 0;
      overflow-wrap: anywhere;
    }
    .check__found {
      margin-top: 2px;
      color: var(--phx-ink-muted);
    }
    .check__hint {
      margin-top: 8px;
      color: var(--phx-ink-muted);
    }
    .check__setup {
      margin-top: 8px;
    }
    .mono,
    .add__value {
      font: var(--phx-mono-14);
    }
    .add,
    panel-mail-record {
      margin-top: 10px;
    }
    .add {
      padding: 10px 8px 10px 16px;
      border-radius: var(--phx-radius-medium);
      background-color: var(--phx-selected);
    }
    .add__label {
      display: block;
      color: var(--phx-ink-muted);
    }
    .add__row {
      display: flex;
      align-items: flex-start;
      gap: 4px;
    }
    .add__value {
      min-width: 0;
      padding-top: 6px;
      overflow-wrap: anywhere;
    }
    .skeleton {
      height: 14px;
      margin: 3px 0;
      border-radius: var(--phx-radius-tiny);
      background-color: var(--phx-tonal);
    }
    @media (max-width: 640px) {
      phx-page-header ::ng-deep .heading {
        flex-wrap: wrap;
      }
      .sum--wide,
      .asking {
        display: none;
      }
      .sum--narrow {
        display: inline-flex;
        flex-basis: 100%;
      }
      .check {
        grid-template-columns: 20px minmax(0, 1fr);
        gap: 0 12px;
      }
      .check__top {
        display: flex;
        flex-wrap: wrap;
        justify-content: space-between;
        gap: 0 12px;
      }
      .check__content {
        grid-column: 1 / -1;
        padding-top: 8px;
      }
      .add__value {
        flex: 1 1 auto;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class MailDomainComponent {
  private readonly client = inject(KeelClient);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly runner = inject(KeelActionRunner);
  private readonly i18n = inject(KeelI18n);
  private readonly navigation = inject(KeelNavigation);
  private readonly router = inject(Router);
  private readonly toasts = inject(PhxToastService);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly context = injectKeelViewContext();
  private readonly id = String(this.context.params['id'] ?? '');

  private turn = 0;
  private gone = false;
  private again: ReturnType<typeof setTimeout> | undefined;

  private readonly records = signal<MailRecords | null>(null);
  private readonly check = signal<MailCheck | null>(null);
  private readonly signingKeys = signal<readonly MailKey[] | null>(null);
  protected readonly keyFailure = signal<CallError | null>(null);
  protected readonly failure = signal<CallError | null>(null);
  protected readonly checkFailure = signal<CallError | null>(null);
  protected readonly publisher = signal<Publisher | null>(null);
  protected readonly publishing = signal(false);
  protected readonly published = signal(false);

  protected readonly admin = administers(this.context.principal?.level);
  protected readonly keys = KEYS;
  protected readonly components = COMPONENT_LIST;
  protected readonly retry = RETRY_KEY;
  protected readonly kinds = RECORD_KINDS;
  protected readonly widths = SKELETON_WIDTHS;

  protected readonly domain = computed(
    () => this.records()?.records.find((record) => record.type === 'MX')?.name ?? null,
  );
  protected readonly running = computed(
    () => this.check() === null && this.checkFailure() === null,
  );
  protected readonly zoneHidden = computed(() => this.records()?.zoneHidden === true);
  protected readonly zoneTarget = computed<ScreenTarget | null>(() => {
    const zone = this.records()?.zone ?? null;
    return zone === null
      ? null
      : { screen: ZONE_RECORDS, params: { zone_id: zone, nameservers: '1' } };
  });
  protected readonly rows = computed(() => {
    const context = {
      admin: this.admin,
      publishable: this.zoneTarget() !== null && this.publisher() !== null,
      records: this.records()?.records ?? [],
    };
    return (this.check()?.rows ?? []).map((row) => shownRow(row, context));
  });
  protected readonly signingKey = computed(() => {
    const keys = this.signingKeys();
    return keys === null ? null : shownKey(keys, this.check()?.rows ?? []);
  });
  protected readonly missing = computed(() => this.rows().filter((row) => row.missing).length);
  protected readonly hidden = computed(() => addressUnknown(this.check()?.rows ?? []));
  protected readonly summary = computed<Summary | null>(() => {
    if (this.running()) {
      return { tone: 'info', key: KEYS.checking };
    }
    return this.check() === null ? null : summaryOf(this.rows());
  });
  protected readonly menu = computed(() => [
    { id: COPY_LINK_ITEM, label: this.i18n.t(KEYS.copyLink) },
  ]);
  protected readonly publishLabel = computed(() => {
    const publisher = this.publisher();
    return publisher === null ? '' : this.runner.label(publisher);
  });

  constructor() {
    this.load();
    this.workspace?.refreshes.pipe(takeUntilDestroyed()).subscribe(() => this.reload());
    inject(DestroyRef).onDestroy(() => {
      this.gone = true;
      clearTimeout(this.again);
    });
  }

  load(): void {
    const turn = ++this.turn;
    clearTimeout(this.again);
    this.failure.set(null);
    this.check.set(null);
    this.checkFailure.set(null);
    this.describeList();
    this.client.call<MailRecords>(MAIL_RECORDS, { id: this.id }).subscribe({
      next: (envelope) => this.listed(turn, envelope),
      error: (error: unknown) => this.listed(turn, { ok: false, error: unreachable(error) }),
    });
    this.askKey(turn);
    this.ask(turn, BUSY_TRIES);
  }

  async publish(): Promise<void> {
    const publisher = this.publisher();
    const name = this.domain();
    if (publisher === null || name === null || this.publishing()) {
      return;
    }
    this.publishing.set(true);
    try {
      const outcome = await this.runner.run<Published>({
        ...publisher,
        rows: [{ id: this.id, name }],
      });
      if (outcome?.ok) {
        this.published.set(allPlaced(outcome.data as Published));
        this.reload();
      }
    } finally {
      this.publishing.set(false);
    }
  }

  protected retryKey(): void {
    this.askKey(this.turn);
  }

  protected url(target: ScreenTarget): string {
    return this.navigation.url(target);
  }

  protected open(event: MouseEvent, target: ScreenTarget): void {
    if (event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey) {
      return;
    }
    event.preventDefault();
    void this.navigation.screen(target);
  }

  protected enterAddress(): void {
    void this.navigation.screen({ screen: ADDRESS_LIST, params: {} });
  }

  protected leave(): void {
    if (this.workspace !== null && !this.workspace.canLeave()) {
      void this.navigation.replace({ screen: MAIL_LIST, params: {} });
      return;
    }
    this.navigation.leave();
  }

  protected copyAll(): void {
    const missing = this.rows().flatMap((row) =>
      row.missing && row.needed !== null ? [row.needed] : [],
    );
    this.write(recordLines(missing), KEYS.copied, KEYS.copyFailed);
  }

  protected copyLink(): void {
    const link = this.navigation.url({ screen: MAIL_CHECK, params: { id: this.id } });
    this.write(new URL(link, location.href).href, KEYS.linkCopied, KEYS.linkFailed);
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  private reload(): void {
    if (!this.running()) {
      this.load();
    }
  }

  private ask(turn: number, tries: number): void {
    this.client.call<MailCheck>(MAIL_CHECK, { id: this.id }).subscribe({
      next: (envelope) => this.checked(turn, tries, envelope),
      error: (error: unknown) =>
        this.checked(turn, tries, { ok: false, error: unreachable(error) }),
    });
  }

  private askKey(turn: number): void {
    this.keyFailure.set(null);
    this.client.call<MailKeys>(MAIL_KEY, { id: this.id }).subscribe({
      next: (envelope) => this.keyed(turn, envelope),
      error: (error: unknown) => this.keyed(turn, { ok: false, error: unreachable(error) }),
    });
  }

  private keyed(turn: number, envelope: Envelope<MailKeys>): void {
    if (turn !== this.turn || this.gone) {
      return;
    }
    if (envelope.ok) {
      this.signingKeys.set(envelope.data.keys);
    } else {
      this.signingKeys.set(null);
      this.keyFailure.set(envelope.error);
    }
  }

  private write(text: string, done: string, failed: string): void {
    void navigator.clipboard.writeText(text).then(
      () => this.toasts.success(this.i18n.t(done)),
      () => this.toasts.danger(this.i18n.t(failed)),
    );
  }

  private describeList(): void {
    this.descriptors.get(MAIL_LIST).then(
      (descriptor) => {
        const action = actionOf(descriptor, MAIL_PUBLISH);
        this.publisher.set(action === null ? null : { descriptor, action });
      },
      (error: unknown) => {
        this.publisher.set(null);
        this.toasts.danger(describeError(this.i18n, unreachable(error)));
      },
    );
  }

  private listed(turn: number, envelope: Envelope<MailRecords>): void {
    if (turn !== this.turn || this.gone) {
      return;
    }
    if (!envelope.ok) {
      this.records.set(null);
      this.failure.set(envelope.error);
      return;
    }
    this.records.set(envelope.data);
    this.nameTab();
  }

  private checked(turn: number, tries: number, envelope: Envelope<MailCheck>): void {
    if (turn !== this.turn || this.gone) {
      return;
    }
    if (envelope.ok) {
      this.check.set(envelope.data);
    } else if (envelope.error.key === CHECK_BUSY && tries > 0) {
      this.again = setTimeout(() => this.ask(turn, tries - 1), BUSY_WAIT);
    } else {
      this.checkFailure.set(envelope.error);
    }
  }

  private nameTab(): void {
    const name = this.domain();
    if (name !== null && this.router.parseUrl(this.router.url).queryParams['id'] === this.id) {
      this.workspace?.retitle(MAIL_CHECK, name, false, true);
    }
  }
}

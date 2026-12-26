import { Clipboard } from '@angular/cdk/clipboard';
import { DOCUMENT } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  Injector,
  afterNextRender,
  computed,
  effect,
  inject,
  input,
  signal,
  untracked,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { KeelClient, KeelDates, KeelEvents, KeelI18n } from '@globalart/keel/client';
import type { CallError, Envelope } from '@globalart/keel/meta';
import { describeError } from '@globalart/keel/renderer';
import { PhxBannerComponent, PhxButtonComponent, PhxToastService } from '@globalart/phoenix-ui';
import { filter, fromEvent, type Subscription } from 'rxjs';
import { sizeText } from '../object/format';
import { OBJECT_KEYS, type DataKey, type Offer } from '../object/object';
import { injectAside } from '../shared/aside';
import { callErrorOf } from '../shared/call';
import {
  REVEAL_MS,
  SECRET_KEYS,
  SECRET_REVEAL,
  changes,
  type RevealFailure,
  type Revealed,
  type ShownValue,
} from './secret';

const CLOSED_ID = 'keel-kube-secret-closed';

@Component({
  selector: 'keel-kube-secret-keys',
  imports: [PhxBannerComponent, PhxButtonComponent],
  template: `
    @if (!reveal().allowed && reveal().reason; as reason) {
      <p class="none closed" [id]="closedId">{{ t(reason) }}</p>
    }
    @if (entries().length) {
      <table>
        <thead>
          <tr>
            <th scope="col">{{ t(columns.key) }}</th>
            <th scope="col" class="number">{{ t(columns.size) }}</th>
            <th scope="col" class="number">{{ t(columns.value) }}</th>
          </tr>
        </thead>
        <tbody>
          @for (entry of entries(); track entry.name) {
            @let held = shownFor(entry.name);
            <tr [attr.data-row]="entry.name">
              <td class="mono">{{ entry.name }}</td>
              <td class="number">{{ size(entry.bytes) }}</td>
              <td class="number">
                @if (entry.binary) {
                  <span class="binary">{{ t(columns.binary) }}</span>
                } @else {
                  <button
                    phxButton
                    type="button"
                    [class.show]="!held"
                    [class.hide]="!!held"
                    [attr.aria-label]="t(held ? words.hideKey : words.showKey, { key: entry.name })"
                    [attr.aria-expanded]="!!held"
                    [attr.aria-describedby]="!reveal().allowed && reveal().reason ? closedId : null"
                    [disabled]="!reveal().allowed"
                    [loading]="pending() === entry.name"
                    (click)="toggle(entry.name, $event)"
                  >
                    {{ t(held ? words.hide : words.show) }}
                  </button>
                }
              </td>
            </tr>
            @if (held) {
              <tr class="revealed">
                <td colspan="3">
                  @if (held.value !== null) {
                    <textarea
                      readonly
                      rows="6"
                      spellcheck="false"
                      autocomplete="off"
                      [attr.aria-label]="t(words.valueOf, { key: entry.name })"
                      [value]="held.value"
                    ></textarea>
                  } @else {
                    <p class="none binary">{{ t(columns.binary) }}</p>
                  }
                  @if (held.value !== null) {
                    <div class="actions">
                      <button phxButton type="button" icon="copy" class="copy" (click)="copy()">
                        {{ t(words.copy) }}
                      </button>
                    </div>
                  }
                </td>
              </tr>
            }
            @if (failureFor(entry.name); as error) {
              <tr>
                <td colspan="3">
                  <phx-banner class="reveal-failed" status="danger" role="alert">{{
                    describe(error)
                  }}</phx-banner>
                </td>
              </tr>
            }
          }
        </tbody>
      </table>
    } @else {
      <p class="none">{{ t(words.noKeys) }}</p>
    }
  `,
  styleUrl: '../shared/table.css',
  styles: `
    .mono {
      font-family: var(--phx-font-mono);
    }
    .closed {
      margin-bottom: 12px;
    }
    textarea {
      box-sizing: border-box;
      width: 100%;
      padding: 8px 10px;
      font: var(--phx-mono-14);
      color: var(--phx-ink);
      overflow-wrap: anywhere;
      white-space: pre-wrap;
      resize: vertical;
      background: transparent;
      border: 1px solid var(--phx-line);
      border-radius: var(--phx-radius-small);
    }
    textarea:focus-visible {
      outline: var(--phx-focus-ring);
    }
    .actions {
      display: flex;
      margin-top: 8px;
    }
    phx-banner {
      display: block;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeSecretKeysComponent {
  readonly secret = input.required<string>();
  readonly object = input.required<string>();
  readonly entries = input.required<readonly DataKey[]>();
  readonly reveal = input.required<Offer>();

  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly clipboard = inject(Clipboard);
  private readonly toasts = inject(PhxToastService);
  private readonly document = inject(DOCUMENT);
  private readonly injector = inject(Injector);
  private readonly aside = injectAside();

  readonly shown = signal<ShownValue | null>(null);
  readonly pending = signal<string | null>(null);
  private readonly failure = signal<RevealFailure | null>(null);
  private request: Subscription | null = null;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private focused: HTMLElement | null = null;
  private readonly basis = computed(() =>
    JSON.stringify([
      this.aside?.row(),
      this.secret(),
      this.reveal().allowed,
      this.entries().map(({ name, bytes, binary }) => [name, bytes, binary]),
    ]),
  );

  protected readonly words = SECRET_KEYS;
  protected readonly columns = OBJECT_KEYS;
  protected readonly closedId = CLOSED_ID;

  constructor() {
    fromEvent(this.document, 'visibilitychange')
      .pipe(takeUntilDestroyed())
      .subscribe(() => {
        if (this.document.visibilityState === 'hidden') {
          this.hide();
        }
      });
    inject(KeelEvents)
      .dataInvalidate$.pipe(
        filter((event) => changes(event, this.object())),
        takeUntilDestroyed(),
      )
      .subscribe(() => this.hide());
    effect(() => {
      this.basis();
      untracked(() => this.hide());
    });
    inject(DestroyRef).onDestroy(() => this.hide());
  }

  show(key: string): void {
    if (!this.reveal().allowed) {
      return;
    }
    this.hide();
    this.pending.set(key);
    this.request = this.client.call<Revealed>(SECRET_REVEAL, { id: this.secret(), key }).subscribe({
      next: (envelope) => this.settle(key, envelope),
      error: (error: unknown) => this.settle(key, { ok: false, error: callErrorOf(error) }),
    });
  }

  hide(): void {
    this.request?.unsubscribe();
    this.request = null;
    clearTimeout(this.timer);
    this.pending.set(null);
    this.shown.set(null);
    this.failure.set(null);
  }

  protected toggle(key: string, event: Event): void {
    if (this.shown()?.key === key) {
      this.hide();
      return;
    }
    const button = event.currentTarget as HTMLElement;
    this.focused = this.document.activeElement === button ? button : null;
    this.show(key);
  }

  protected copy(): void {
    const value = this.shown()?.value;
    if (typeof value !== 'string') {
      return;
    }
    if (this.clipboard.copy(value)) {
      this.toasts.success(this.t(SECRET_KEYS.copied));
    } else {
      this.toasts.danger(this.t(SECRET_KEYS.copyFailed));
    }
  }

  protected shownFor(key: string): ShownValue | null {
    const shown = this.shown();
    return shown?.key === key ? shown : null;
  }

  protected failureFor(key: string): CallError | null {
    const failure = this.failure();
    return failure?.key === key ? failure.error : null;
  }

  protected size(bytes: number): string {
    return sizeText(bytes, this.dates.locale());
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  private settle(key: string, envelope: Envelope<Revealed>): void {
    this.pending.set(null);
    this.keepFocus();
    if (!envelope.ok) {
      this.failure.set({ key, error: envelope.error });
      return;
    }
    const { value, binary } = envelope.data;
    this.shown.set({ key, value: binary ? null : value });
    this.timer = setTimeout(() => this.hide(), REVEAL_MS);
  }

  private keepFocus(): void {
    const button = this.focused;
    if (button === null) {
      return;
    }
    this.focused = null;
    afterNextRender(
      () => {
        if (this.document.activeElement === this.document.body) {
          button.focus();
        }
      },
      { injector: this.injector },
    );
  }
}

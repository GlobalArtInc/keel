import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  computed,
  effect,
  inject,
  signal,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { FormControl } from '@angular/forms';
import { KeelClient, KeelDescriptors, KeelI18n, keyedOptions } from '@globalart/keel/client';
import { newIdempotencyKey } from '@globalart/keel/forms';
import type { CallError, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  RETRY_KEY,
  describeError,
  injectKeelViewContext,
} from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxErrorComponent,
  PhxLoaderComponent,
  PhxNotFoundComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
  PhxToastService,
} from '@globalart/phoenix-ui';
import { firstValueFrom } from 'rxjs';
import { KubeCommandComponent } from '../cluster-connect/command.component';
import { KEYS as CONNECT_KEYS } from '../cluster-connect/connect';
import { KubeManifestComponent } from '../cluster-connect/manifest.component';
import { CLUSTER_RECHECK } from '../cluster/cluster';
import { callErrorOf } from '../shared/call';
import { KubeCardComponent } from '../shared/card.component';
import { Reader } from '../shared/reader';
import { CLUSTER_RIGHTS, RIGHTS_KEYS, type ClusterRights, type Rechecked } from './rights';

@Component({
  selector: 'keel-kube-rights',
  imports: [
    KubeCardComponent,
    KubeCommandComponent,
    KubeManifestComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxErrorComponent,
    PhxLoaderComponent,
    PhxNotFoundComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
  ],
  template: `
    @if (reader.data(); as rights) {
      <div class="page">
        <phx-page-header compact [title]="t(keys.title)" leading="close" (leadingClick)="leave()">
          <span phxTitleSuffix class="place">{{ rights.name }}</span>
          @if (recheckable()) {
            <div phxToolbar class="buttons">
              <button
                phxButton="primary"
                type="button"
                icon="refresh-cw"
                class="recheck"
                [loading]="checking()"
                [disabled]="checking()"
                (click)="recheck()"
              >
                {{ t(connect.checkAgain) }}
              </button>
            </div>
          }
        </phx-page-header>

        @if (failed(); as error) {
          <phx-banner class="failed" status="danger" role="alert">{{ describe(error) }}</phx-banner>
        }
        @for (notice of unanswered(); track $index) {
          <phx-banner class="unanswered" status="warning" role="alert">{{ notice }}</phx-banner>
        }
        @if (reader.failure(); as error) {
          <phx-banner class="stale" status="warning">
            {{ describe(error) }}
            <button phxBannerActions phxButton type="button" class="reload" (click)="load()">
              {{ t(retry) }}
            </button>
          </phx-banner>
        }

        @if (rights.own) {
          <phx-panel>
            <p class="why">{{ t(keys.why) }}</p>
          </phx-panel>
          @if (!rights.customKnown) {
            <phx-banner class="custom-unknown" status="warning">
              {{ t(keys.customUnknown) }}
            </phx-banner>
          }
          @if (rights.cleanupCommand; as command) {
            <keel-kube-card class="cleanup" [heading]="t(keys.cleanup)">
              <p class="why hint">{{ t(keys.cleanupHint) }}</p>
              <keel-kube-command
                class="cleanup-command"
                [text]="command"
                [label]="t(keys.cleanup)"
                [copyLabel]="t(connect.copyCommand)"
              />
            </keel-kube-card>
          }
          <keel-kube-card class="file" [heading]="t(connect.file)">
            <keel-kube-manifest [control]="manifest" [fresh]="true" />
          </keel-kube-card>
          <keel-kube-card class="apply" [heading]="t(connect.apply)">
            <keel-kube-command
              class="apply-command"
              [text]="rights.applyCommand ?? ''"
              [label]="t(connect.apply)"
              [copyLabel]="t(connect.copyCommand)"
            />
          </keel-kube-card>
        } @else {
          <phx-panel>
            <p class="why foreign">{{ t(keys.foreign) }}</p>
          </phx-panel>
        }
      </div>
    } @else {
      @if (reader.failure(); as error) {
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
  styleUrl: '../shared/page.css',
  styles: `
    keel-kube-manifest {
      align-self: stretch;
    }
    .why {
      margin: 0;
      font: var(--phx-text-14);
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeRightsComponent {
  private readonly client = inject(KeelClient);
  private readonly i18n = inject(KeelI18n);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly navigation = inject(KeelNavigation);
  private readonly toasts = inject(PhxToastService);
  private readonly cluster = String(injectKeelViewContext().params['cluster'] ?? '');

  protected readonly reader = new Reader<ClusterRights>(() =>
    this.client.call<ClusterRights>(CLUSTER_RIGHTS, { cluster: this.cluster }),
  );
  private readonly functions = signal<ReadonlyMap<string, Descriptor>>(new Map());
  readonly checking = signal(false);
  readonly failed = signal<CallError | null>(null);
  readonly unanswered = signal<readonly string[]>([]);
  readonly manifest = new FormControl('', { nonNullable: true });

  protected readonly keys = RIGHTS_KEYS;
  protected readonly connect = CONNECT_KEYS;
  protected readonly retry = RETRY_KEY;
  protected readonly recheckable = computed(() => this.functions().has(CLUSTER_RECHECK));

  constructor() {
    effect(() => this.manifest.setValue(this.reader.data()?.manifest ?? ''));
    this.load();
    inject(KEEL_WORKSPACE, { optional: true })
      ?.refreshes.pipe(takeUntilDestroyed())
      .subscribe(() => this.load());
    inject(DestroyRef).onDestroy(() => this.reader.close());
  }

  load(): void {
    void this.readFunctions();
    this.reader.load();
  }

  async recheck(): Promise<void> {
    if (this.checking()) {
      return;
    }
    this.checking.set(true);
    this.failed.set(null);
    this.unanswered.set([]);
    try {
      const callee = this.functions().get(CLUSTER_RECHECK) ?? null;
      const envelope = await firstValueFrom(
        this.client.call<Rechecked>(
          CLUSTER_RECHECK,
          { id: this.cluster },
          keyedOptions(callee, newIdempotencyKey()),
        ),
      ).catch((error: unknown): Envelope<Rechecked> => ({ ok: false, error: callErrorOf(error) }));
      if (!envelope.ok) {
        this.failed.set(envelope.error);
      } else if (envelope.data.answered) {
        this.toasts.success(this.i18n.t(RIGHTS_KEYS.checked));
      } else {
        this.unanswered.set(envelope.data.notices);
      }
      this.load();
    } finally {
      this.checking.set(false);
    }
  }

  leave(): void {
    this.navigation.leave();
  }

  protected t(key: string): string {
    return this.i18n.t(key);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  private async readFunctions(): Promise<void> {
    try {
      const listed = await this.descriptors.list();
      this.functions.set(new Map(listed.map((entry) => [entry.name, entry])));
    } catch (error: unknown) {
      this.failed.set(callErrorOf(error));
    }
  }
}

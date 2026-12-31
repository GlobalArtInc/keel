import { DOCUMENT } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  Injector,
  afterNextRender,
  computed,
  inject,
} from '@angular/core';
import { takeUntilDestroyed } from '@angular/core/rxjs-interop';
import { ReactiveFormsModule } from '@angular/forms';
import { KeelI18n } from '@globalart/keel/client';
import type { CallError } from '@globalart/keel/meta';
import { KEEL_WORKSPACE, KeelNavigation, RETRY_KEY, describeError } from '@globalart/keel/renderer';
import {
  PhxBannerComponent,
  PhxButtonComponent,
  PhxErrorComponent,
  PhxPageHeaderComponent,
  PhxPanelComponent,
  PhxSelectComponent,
} from '@globalart/phoenix-ui';
import { PhxCodeEditorComponent } from '@globalart/phoenix-ui/code';
import { CLUSTER_LIST, CLUSTER_OVERVIEW } from '../cluster/cluster';
import type { Opening } from '../object/object';
import { KubeCardComponent } from '../shared/card.component';
import { KubePendingComponent } from '../shared/pending.component';
import { KubeRefusalComponent } from '../shared/refusal.component';
import { YAML_KEYS, unseen } from '../workload/yaml';
import {
  CREATE,
  CREATE_KEYS,
  blockedBanner,
  isAllCreated,
  passedText,
  summaryBanner,
} from './create';
import { KubeCreateStore } from './create.store';
import { KubeCreateObjectsComponent } from './objects.component';
import { KubeCreateResultComponent } from './result.component';

const EDITOR_HEIGHT = 632;
const EDITOR_HEIGHT_TOLD = 572;

@Component({
  selector: 'keel-kube-create',
  imports: [
    ReactiveFormsModule,
    KubeCardComponent,
    KubeCreateObjectsComponent,
    KubeCreateResultComponent,
    KubePendingComponent,
    KubeRefusalComponent,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxCodeEditorComponent,
    PhxErrorComponent,
    PhxPageHeaderComponent,
    PhxPanelComponent,
    PhxSelectComponent,
  ],
  providers: [KubeCreateStore],
  template: `
    <div class="page">
      <phx-page-header compact [title]="t(keys.title)" leading="close" (leadingClick)="leave()">
        @if (store.started(); as started) {
          <span phxTitleSuffix class="place">{{ started.cluster.name }}</span>
        }
        @if (store.result()) {
          <div phxToolbar class="actions">
            @if (rest()) {
              <button
                phxButton="primary"
                type="button"
                icon="pencil"
                class="edit-rest"
                (click)="store.editRest()"
              >
                {{ t(keys.editRest) }}
              </button>
            }
            <button phxButton type="button" class="close" (click)="leave()">
              {{ t(keys.close) }}
            </button>
          </div>
        } @else if (store.ready()) {
          <div phxToolbar class="actions">
            <button
              phxButton="primary"
              type="button"
              icon="circle-check"
              class="check"
              [loading]="store.checking()"
              [disabled]="!store.checkable()"
              (click)="check($event)"
            >
              {{ t(store.checked() || store.problem() ? keys.checkAgain : keys.check) }}
            </button>
            <button
              phxButton
              type="button"
              icon="undo-2"
              class="clear"
              [disabled]="store.creating()"
              (click)="store.clear()"
            >
              {{ t(keys.clear) }}
            </button>
          </div>
        }
      </phx-page-header>

      <p class="announce" role="status">{{ announced() }}</p>

      @if (store.unlisted(); as error) {
        <phx-banner class="unlisted" status="danger" role="alert">{{ describe(error) }}</phx-banner>
      }

      @if (store.result(); as made) {
        @if (summary(); as told) {
          <phx-banner class="summary" [status]="told.status" role="status">
            <strong>{{ told.bold }}</strong> {{ told.text }}
          </phx-banner>
        }
        <phx-panel padding="compact">
          <keel-kube-create-result [objects]="made.objects" (opened)="open($event)" />
        </phx-panel>
      } @else if (store.started()) {
        @if (store.started(); as started) {
          @if (started.refusal; as refusal) {
            @if (store.failure(); as error) {
              <phx-banner class="failed-again" status="danger" role="alert">
                {{ describe(error) }}
              </phx-banner>
            }
            <phx-panel>
              <keel-kube-refusal
                [refusal]="refusal"
                [cluster]="started.cluster.id"
                [screens]="store.screens()"
                (retried)="store.open()"
              />
            </phx-panel>
          } @else {
            @if (store.problem(); as problem) {
              @if (problem.kind === 'lost') {
                <phx-banner class="lost" status="warning" role="alert">
                  <strong>{{ t(keys.lost) }}</strong> {{ t(keys.lostText) }}
                </phx-banner>
              } @else {
                <phx-banner class="failed" status="danger" role="alert">
                  {{ describe(problem.error) }}
                </phx-banner>
              }
            }
            @if (invisible(); as warning) {
              <phx-banner class="unseen" status="warning">{{ warning }}</phx-banner>
            }
            @if (blocked(); as stopped) {
              <phx-banner class="blocked" status="danger" role="alert">
                <div class="told">
                  <span
                    ><strong>{{ stopped.bold }}</strong> {{ stopped.text }}</span
                  >
                  @if (stopped.open; as target) {
                    <button
                      phxButton
                      type="button"
                      icon="external-link"
                      class="open-existing"
                      (click)="open(target)"
                    >
                      {{ t(keys.openNamed, { name: stopped.name }) }}
                    </button>
                  }
                </div>
              </phx-banner>
            }
            <div class="board">
              <div class="columns">
                <keel-kube-card class="source" [heading]="t(keys.yaml)">
                  <phx-code-editor
                    language="yaml"
                    [label]="t(keys.editor)"
                    [height]="height()"
                    [readonly]="store.creating()"
                    [formControl]="store.editor"
                  />
                </keel-kube-card>
                <div class="side">
                  @if (store.checked(); as made) {
                    <keel-kube-create-objects
                      [made]="made"
                      [agreed]="store.agreed()"
                      [creating]="store.creating()"
                      (agreedChange)="store.agreed.set($event)"
                      (confirmed)="create()"
                      (opened)="open($event)"
                    />
                  }
                  <keel-kube-card class="home" [heading]="t(keys.namespace)">
                    <phx-select
                      class="namespaces"
                      clearable
                      [placeholder]="t(keys.namespace)"
                      [formControl]="store.home"
                      [options]="store.namespaceOptions()"
                      [remote]="store.namespaces()?.partial() ?? false"
                      [loading]="store.namespaces()?.busy() ?? false"
                      (searchChange)="store.namespaces()?.seek($event)"
                      width="full"
                    />
                    @if (store.namespaces()?.failure(); as error) {
                      <p class="unread" role="alert">
                        {{ t(keys.namespacesUnread, { reason: describe(error) }) }}
                      </p>
                    }
                    <p class="help">{{ t(keys.namespaceHint) }}</p>
                  </keel-kube-card>
                  @if (!store.checked()) {
                    <keel-kube-card class="several" [heading]="t(keys.several)">
                      <p class="help">
                        {{
                          t(keys.severalText, {
                            objects: started.limits.objects,
                            kib: started.limits.kib,
                          })
                        }}
                      </p>
                    </keel-kube-card>
                  }
                </div>
              </div>
            </div>
          }
        }
      } @else if (store.cluster() === '') {
        <keel-kube-card class="pick" [heading]="t(keys.cluster)">
          <phx-select
            class="clusters"
            [placeholder]="t(keys.chooseCluster)"
            [formControl]="store.picked"
            [options]="store.clusters()"
            [remote]="store.clustersPartial()"
            [loading]="store.clustersBusy()"
            (searchChange)="store.seekClusters($event)"
            width="full"
          />
          @if (store.clustersFailure(); as error) {
            <phx-error
              class="clusters-unread"
              [text]="t(keys.clustersUnread, { reason: describe(error) })"
              [retryLabel]="t(retry)"
              (retry)="store.seekClusters('')"
            />
          }
        </keel-kube-card>
      } @else {
        <keel-kube-pending [failure]="store.failure()" (retried)="store.open()" />
      }
    </div>
  `,
  styleUrls: ['../shared/page.css', '../shared/header.css'],
  styles: `
    .actions {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
    }
    .told {
      display: flex;
      flex-wrap: wrap;
      gap: 8px 16px;
      align-items: flex-start;
      justify-content: space-between;
    }
    .told span {
      flex: 1 1 320px;
      min-width: 0;
      overflow-wrap: anywhere;
    }
    strong {
      font-weight: 600;
    }
    .board {
      container-type: inline-size;
    }
    .columns {
      display: grid;
      grid-template-columns: minmax(0, 1fr);
      gap: 16px;
      align-items: start;
    }
    @container (min-width: 800px) {
      .columns {
        grid-template-columns: minmax(0, 1fr) clamp(320px, 38cqi, 456px);
      }
    }
    .side {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-width: 0;
    }
    phx-code-editor,
    phx-error,
    phx-select {
      align-self: stretch;
      min-width: 0;
    }
    .help,
    .unread {
      margin: 0;
      color: var(--phx-ink-muted);
    }
    .pick {
      max-width: 560px;
    }
    .announce {
      position: absolute;
      width: 1px;
      height: 1px;
      margin: 0;
      overflow: hidden;
      clip-path: inset(50%);
      white-space: nowrap;
    }
  `,
  host: {
    'data-view': CREATE,
    '(window:beforeunload)': 'holdUnload($event)',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeCreateComponent {
  protected readonly store = inject(KubeCreateStore);
  private readonly i18n = inject(KeelI18n);
  private readonly navigation = inject(KeelNavigation);
  private readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly element = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly injector = inject(Injector);
  private readonly document = inject(DOCUMENT);

  private gone = false;

  protected readonly keys = CREATE_KEYS;
  protected readonly retry = RETRY_KEY;

  protected readonly blocked = computed(() => {
    const checked = this.store.checked();
    return checked === null
      ? null
      : blockedBanner(checked, this.store.wasSent(), (key, params) => this.i18n.t(key, params));
  });
  protected readonly announced = computed(() => {
    const checked = this.store.checked();
    return checked === null ? '' : passedText(checked, (key, params) => this.i18n.t(key, params));
  });
  protected readonly summary = computed(() => {
    const result = this.store.result();
    return result === null
      ? null
      : summaryBanner(result, (key, params) => this.i18n.t(key, params));
  });
  protected readonly rest = computed(() => {
    const result = this.store.result();
    return result !== null && !isAllCreated(result);
  });
  protected readonly invisible = computed(() => {
    const found = unseen(this.store.text());
    return found.count > 0 ? this.i18n.t(YAML_KEYS.unseen, { ...found }) : null;
  });
  protected readonly height = computed(() =>
    this.blocked() || this.store.problem() ? EDITOR_HEIGHT_TOLD : EDITOR_HEIGHT,
  );

  constructor() {
    this.workspace?.refreshes.pipe(takeUntilDestroyed()).subscribe(() => void this.store.open());
    inject(DestroyRef).onDestroy(() => (this.gone = true));
  }

  unsaved(): boolean {
    return this.store.unsaved();
  }

  holdUnload(event: Event): void {
    if (this.unsaved()) {
      event.preventDefault();
    }
  }

  async leave(): Promise<void> {
    if (!(await this.store.mayLeave())) {
      return;
    }
    if (this.workspace !== null && !this.workspace.canLeave()) {
      const cluster = this.store.cluster();
      void this.navigation.screen(
        cluster === ''
          ? { screen: CLUSTER_LIST, params: {}, agreed: true }
          : { screen: CLUSTER_OVERVIEW, params: { cluster }, agreed: true },
      );
      return;
    }
    this.navigation.leave();
  }

  protected async check(event: Event): Promise<void> {
    const held = this.document.activeElement === event.currentTarget;
    await this.store.check();
    if (held) {
      this.restoreFocus('button.check');
    }
  }

  protected async create(): Promise<void> {
    await this.store.create();
    this.restoreFocus(
      this.store.result() === null ? 'button.check' : '.actions .edit-rest, .actions .close',
    );
  }

  protected open(target: Opening): void {
    void this.navigation.screen(target);
  }

  protected t(key: string, params?: Record<string, unknown>): string {
    return this.i18n.t(key, params);
  }

  protected describe(error: CallError): string {
    return describeError(this.i18n, error);
  }

  private restoreFocus(selector: string): void {
    if (this.gone) {
      return;
    }
    afterNextRender(
      () => {
        const active = this.document.activeElement;
        if (active === null || active === this.document.body) {
          this.element.nativeElement.querySelector<HTMLElement>(selector)?.focus();
        }
      },
      { injector: this.injector },
    );
  }
}

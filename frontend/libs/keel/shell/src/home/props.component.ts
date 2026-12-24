import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelBoot, KeelI18n } from '@globalart/keel/client';
import { isObject } from '@globalart/keel/forms';
import type { Action, Descriptor } from '@globalart/keel/meta';
import {
  KeelActionRunner,
  KeelNavigation,
  KeelPropsComponent,
  appearanceOf,
  iconOf,
  isHidden,
  labelKeyOf,
  lacksScreenParams,
  screenParamsOf,
  toolbarActionsOf,
  type RowScope,
} from '@globalart/keel/renderer';
import { PhxButtonComponent } from '@globalart/phoenix-ui';

const NO_ROW: Record<string, unknown> = {};
const NO_PARAMS: Record<string, unknown> = {};

@Component({
  selector: 'keel-home-props',
  imports: [KeelPropsComponent, PhxButtonComponent],
  template: `
    <keel-props
      [descriptor]="descriptor()"
      [data]="data()"
      [bulleted]="true"
      [stacked]="stacked()"
    />
    @if (actions().length > 0) {
      <div class="actions">
        @for (action of actions(); track action.id) {
          <button
            [phxButton]="appearanceOf(action)"
            type="button"
            [icon]="iconOf(action)"
            [disabled]="unresolved(action)"
            [attr.data-action]="action.id"
            (click)="run(action)"
          >
            {{ labelOf(action) }}
          </button>
        }
      </div>
    }
  `,
  styles: `
    :host {
      display: block;
    }
    keel-props ::ng-deep phx-prop:not(.stacked) {
      --phx-prop-label-width: 36%;
    }
    @media (max-width: 640px) {
      keel-props ::ng-deep phx-prop:not(.stacked) {
        grid-template-columns: 36% minmax(0, 1fr);
        gap: 10px;
        padding: 0;
      }
    }
    keel-props ::ng-deep .value-text {
      overflow-wrap: anywhere;
      text-overflow: clip;
      white-space: normal;
    }
    .actions {
      display: flex;
      flex-wrap: wrap;
      gap: 10px;
      margin-top: 12px;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelHomePropsComponent {
  readonly descriptor = input.required<Descriptor>();
  readonly data = input.required<unknown>();
  readonly stacked = input(false);

  readonly done = output<void>();

  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly runner = inject(KeelActionRunner);
  private readonly navigation = inject(KeelNavigation);

  protected readonly appearanceOf = appearanceOf;
  protected readonly iconOf = iconOf;

  private readonly scope = computed<RowScope>(() => {
    const principal = this.boot.principal();
    return {
      principal: principal === null ? null : { level: principal.level },
      params: NO_PARAMS,
    };
  });

  protected readonly actions = computed(() => {
    const data = this.data();
    const row = isObject(data) ? data : NO_ROW;
    const scope = this.scope();
    return toolbarActionsOf(this.descriptor()).filter((action) => !isHidden(action, row, scope));
  });

  protected labelOf(action: Action): string {
    return this.i18n.t(labelKeyOf(this.descriptor(), action));
  }

  protected unresolved(action: Action): boolean {
    return lacksScreenParams(action, NO_PARAMS);
  }

  protected run(action: Action): void {
    const screen = action.screen ?? null;
    if (screen !== null) {
      void this.navigation.screen({
        screen,
        params: screenParamsOf(this.descriptor(), action, NO_PARAMS),
      });
      return;
    }
    if (action.function) {
      void this.runner
        .run({ descriptor: this.descriptor(), action, screen: NO_PARAMS })
        .then((outcome) => {
          if (outcome?.ok) {
            this.done.emit();
          }
        });
    }
  }
}

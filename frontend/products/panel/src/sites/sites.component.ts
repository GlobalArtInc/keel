import { ChangeDetectionStrategy, Component, inject } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import {
  KeelListComponent,
  KeelListEmptyDirective,
  KeelNavigation,
  injectKeelViewContext,
} from '@globalart/keel/renderer';
import type { Descriptor } from '@globalart/keel/meta';
import { PhxButtonComponent, PhxIconComponent } from '@globalart/phoenix-ui';
import { HOSTING_CATALOG, KEYS, SITE_CREATE, SITE_LIST } from '../apps/apps';
import { AppIconComponent } from '../apps/icon.component';
import { administers } from '../mail-domain/mail-domain';

const READY_APPS: readonly string[] = ['wordpress', 'nextcloud', 'gitea'];

function described(descriptor: Descriptor | undefined): Descriptor {
  if (descriptor === undefined) {
    throw new TypeError(`${SITE_LIST} has no descriptor`);
  }
  return descriptor;
}

@Component({
  selector: 'panel-sites',
  imports: [
    AppIconComponent,
    KeelListComponent,
    KeelListEmptyDirective,
    PhxButtonComponent,
    PhxIconComponent,
  ],
  template: `
    <keel-list [descriptor]="descriptor" [params]="params">
      @if (admin) {
        <ng-template keelListEmpty>
          <div class="ways">
            <article class="way" data-way="app">
              <div class="pictures">
                @for (app of apps; track app) {
                  <panel-app-icon [app]="app" />
                }
              </div>
              <h2>{{ t(keys.waysApp) }}</h2>
              <p>{{ t(keys.waysAppText) }}</p>
              <button phxButton="primary" type="button" class="choose" (click)="chooseApp()">
                {{ t(keys.waysAppGo) }}
              </button>
            </article>
            <article class="way" data-way="own">
              <div class="pictures">
                <phx-icon name="code" [size]="24" />
              </div>
              <h2>{{ t(keys.waysOwn) }}</h2>
              <p>{{ t(keys.waysOwnText) }}</p>
              <button phxButton type="button" class="create" (click)="createSite()">
                {{ t(keys.siteCreate) }}
              </button>
            </article>
          </div>
        </ng-template>
      }
    </keel-list>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
    }
    .ways {
      display: grid;
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 16px;
      width: 100%;
      padding: 16px;
      text-align: left;
      white-space: normal;
    }
    .way {
      display: flex;
      flex-direction: column;
      gap: 12px;
      align-items: flex-start;
      padding: 20px;
      font: var(--phx-text-14);
      border: 1px solid var(--phx-line);
      border-radius: var(--phx-radius-large);
    }
    .pictures {
      display: flex;
      gap: 8px;
      align-items: center;
      min-height: 44px;
    }
    h2 {
      margin: 0;
      font: var(--phx-heading-18);
    }
    p {
      flex: 1;
      margin: 0;
      color: var(--phx-ink-muted);
    }
    @media (max-width: 640px) {
      .ways {
        grid-template-columns: minmax(0, 1fr);
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class SitesComponent {
  private readonly context = injectKeelViewContext();
  private readonly i18n = inject(KeelI18n);
  private readonly navigation = inject(KeelNavigation);

  protected readonly descriptor = described(this.context.descriptor);
  protected readonly params = this.context.params;
  protected readonly admin = administers(this.context.principal?.level);
  protected readonly keys = KEYS;
  protected readonly apps = READY_APPS;

  t(key: string): string {
    return this.i18n.t(key);
  }

  chooseApp(): void {
    void this.navigation.screen({ screen: HOSTING_CATALOG, params: {} });
  }

  createSite(): void {
    void this.navigation.screen({ screen: SITE_CREATE, params: {} });
  }
}

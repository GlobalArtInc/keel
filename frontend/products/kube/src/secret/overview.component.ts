import { ChangeDetectionStrategy, Component, computed, inject, input, output } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { factLines, type Linked } from '../object/format';
import { OBJECT_KEYS, type Fact, type Opening } from '../object/object';
import { KubeAboutComponent } from '../shared/about.component';
import { KubeCardComponent } from '../shared/card.component';
import { KubeSecretKeysComponent } from './keys.component';
import { SECRET_KEYS, type SecretPage } from './secret';

@Component({
  selector: 'keel-kube-secret-overview',
  imports: [KubeAboutComponent, KubeCardComponent, KubeSecretKeysComponent],
  template: `
    <div class="columns">
      <div class="column">
        <keel-kube-card data-section="keys" [heading]="t(object.keys)" (openChange)="held.hide()">
          <keel-kube-secret-keys
            #held
            [secret]="page().id"
            [object]="page().object"
            [entries]="page().keys"
            [reveal]="page().actions.reveal"
          />
        </keel-kube-card>
      </div>
      <keel-kube-about
        class="column"
        [lines]="facts()"
        [labels]="page().labels"
        (opened)="opened.emit($event)"
      />
    </div>
  `,
  styles: `
    :host {
      display: block;
      container: kube-secret / inline-size;
    }
    :host .columns {
      column-gap: 32px;
    }
  `,
  styleUrl: '../shared/columns.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeSecretOverviewComponent {
  readonly page = input.required<SecretPage>();
  readonly screens = input.required<ReadonlySet<string>>();

  readonly opened = output<Opening>();

  private readonly i18n = inject(KeelI18n);

  protected readonly object = OBJECT_KEYS;

  private readonly translate = (key: string, params?: Record<string, unknown>): string =>
    this.i18n.t(key, params);
  private readonly can: Linked = (screen) => this.screens().has(screen);

  protected readonly facts = computed(() => {
    const { managed, owner, denied, unread, type, immutable } = this.page();
    const own: Fact[] = [
      { key: SECRET_KEYS.type, value: type ?? '—', mono: true, open: null },
      {
        key: SECRET_KEYS.immutable,
        value: this.i18n.t(immutable ? SECRET_KEYS.yes : SECRET_KEYS.no),
        mono: false,
        open: null,
      },
    ];
    return factLines(
      { status: null, managed, owner, facts: own, denied, unread },
      this.can,
      this.translate,
    );
  });

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}

import { ChangeDetectionStrategy, Component, computed, inject, input } from '@angular/core';
import { KeelI18n } from '@globalart/keel/client';
import { SEARCH_PARAM, type ScreenTarget } from '@globalart/keel/renderer';
import { KEYS, volumeKey } from './apps';
import { AppLinkComponent } from './link.component';
import { VOLUME_LIST } from './show';

export interface VolumeLine {
  name: string;
  what: string;
  target: ScreenTarget;
}

@Component({
  selector: 'panel-app-volumes',
  imports: [AppLinkComponent],
  template: `
    <table>
      <thead>
        <tr>
          <th scope="col">{{ t(keys.cardInside) }}</th>
          <th scope="col">{{ t(keys.cardVolume) }}</th>
        </tr>
      </thead>
      <tbody>
        @for (line of lines(); track line.name) {
          <tr [attr.data-volume]="line.name">
            <td>{{ line.what }}</td>
            <td>
              <panel-app-link [target]="line.target">{{ line.name }}</panel-app-link>
            </td>
          </tr>
        }
      </tbody>
    </table>
  `,
  styles: `
    :host {
      display: block;
    }
    table {
      width: 100%;
      border-collapse: collapse;
    }
    th,
    td {
      padding: 10px 12px 10px 0;
      text-align: left;
      vertical-align: top;
      overflow-wrap: anywhere;
      border-top: 1px solid var(--phx-line);
    }
    th {
      padding-top: 0;
      font-weight: 400;
      color: var(--phx-ink-muted);
      border-top: 0;
    }
    @media (max-width: 640px) {
      thead {
        display: none;
      }
      tr {
        display: block;
        padding: 8px 0;
        border-top: 1px solid var(--phx-line);
      }
      tr:first-child {
        padding-top: 0;
        border-top: 0;
      }
      td {
        display: block;
        padding: 1px 0;
        border: 0;
      }
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AppVolumesComponent {
  private readonly i18n = inject(KeelI18n);

  readonly app = input.required<string>();
  readonly volumes = input.required<readonly string[]>();

  protected readonly keys = KEYS;
  protected readonly lines = computed<VolumeLine[]>(() =>
    this.volumes().map((name) => ({
      name,
      what: this.t(volumeKey(this.app(), name)),
      target: { screen: VOLUME_LIST, params: { [SEARCH_PARAM]: name } },
    })),
  );

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}

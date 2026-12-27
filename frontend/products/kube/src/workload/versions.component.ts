import {
  ChangeDetectionStrategy,
  Component,
  booleanAttribute,
  computed,
  inject,
  input,
  output,
} from '@angular/core';
import { KeelDates, KeelI18n } from '@globalart/keel/client';
import { PhxButtonComponent } from '@globalart/phoenix-ui';
import { moment } from './format';
import { KEYS, type VersionView } from './workload';

@Component({
  selector: 'keel-kube-versions',
  imports: [PhxButtonComponent],
  template: `
    @if (rows().length) {
      <table>
        <thead>
          <tr>
            <th scope="col">{{ t(keys.number) }}</th>
            <th scope="col">{{ t(keys.image) }}</th>
            <th scope="col" class="wide">{{ t(keys.made) }}</th>
            <td></td>
          </tr>
        </thead>
        <tbody>
          @for (row of rows(); track row.version.number) {
            <tr [attr.data-version]="row.version.number">
              <td>{{ row.version.number }}</td>
              <td>{{ row.image }}</td>
              <td class="wide when">{{ row.made }}</td>
              <td class="number">
                @if (row.version.current) {
                  <span class="state" data-tone="success">{{ t(keys.runsNow) }}</span>
                } @else if (returnable()) {
                  <button
                    phxButton
                    type="button"
                    icon="undo-2"
                    class="return"
                    [disabled]="busy()"
                    (click)="returned.emit(row.version)"
                  >
                    {{ t(keys.goBack) }}
                  </button>
                }
              </td>
            </tr>
          }
        </tbody>
      </table>
    } @else {
      <p class="none">{{ t(keys.noVersions) }}</p>
    }
  `,
  styleUrl: '../shared/table.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KubeVersionsComponent {
  readonly versions = input.required<readonly VersionView[]>();
  readonly returnable = input(false, { transform: booleanAttribute });
  readonly busy = input(false, { transform: booleanAttribute });

  readonly returned = output<VersionView>();

  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);

  protected readonly keys = KEYS;

  protected readonly rows = computed(() =>
    this.versions().map((version) => ({
      version,
      image: version.images.map((image) => image.image).join(', '),
      made: version.createdAt === null ? '' : moment(version.createdAt, this.dates),
    })),
  );

  protected t(key: string): string {
    return this.i18n.t(key);
  }
}

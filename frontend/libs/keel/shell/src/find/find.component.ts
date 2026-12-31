import {
  ChangeDetectionStrategy,
  Component,
  computed,
  effect,
  inject,
  model,
  output,
  signal,
  untracked,
} from '@angular/core';
import { Router } from '@angular/router';
import { KeelBoot, KeelI18n } from '@globalart/keel/client';
import { isIconName } from '@globalart/keel/forms';
import { SCREEN_PATH } from '@globalart/keel/renderer';
import {
  PhxCommandPaletteComponent,
  PhxTabsService,
  type PhxPaletteChoice,
  type PhxPaletteGroup,
  type PhxPaletteItem,
  type PhxTab,
} from '@globalart/phoenix-ui';
import type { MenuHit } from '../layout/area-view';
import { KeelProductMenu } from '../layout/product-menu.service';
import { blockOf } from '../workspace/blocks';
import { isTabData } from '../workspace/state';
import { KeelTabAreas } from '../workspace/tab-areas';
import { KeelWorkspace } from '../workspace/workspace';
import {
  FIND_ACTIONS_KEY,
  FIND_CLOSED_KEY,
  FIND_GO_KEY,
  FIND_IGNORE,
  FIND_OPEN_KEY,
  FIND_PLACEHOLDER_KEY,
  FIND_SECTIONS_KEY,
  FIND_TABS_KEY,
  isFindRun,
  placeOf,
  type FindRun,
} from './find';

function usedAt(tab: PhxTab): number {
  return isTabData(tab.data) ? tab.data.lastActive : 0;
}

@Component({
  selector: 'keel-find',
  imports: [PhxCommandPaletteComponent],
  template: `
    <phx-command-palette
      [(open)]="open"
      [(query)]="query"
      [label]="label()"
      [placeholder]="placeholder()"
      [shortcutIgnore]="ignored"
      [groups]="groups()"
      (choose)="choose($event)"
    />
  `,
  styles: `
    :host {
      display: contents;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelFindComponent {
  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly router = inject(Router);
  private readonly tabs = inject(PhxTabsService);
  private readonly tabAreas = inject(KeelTabAreas);
  private readonly workspace = inject(KeelWorkspace);
  private readonly product = inject(KeelProductMenu);

  readonly open = model(false);
  readonly chosen = output<void>();

  protected readonly ignored = FIND_IGNORE;
  protected readonly query = signal('');
  protected readonly label = computed(() => this.i18n.t(FIND_OPEN_KEY));
  protected readonly placeholder = computed(() => this.i18n.t(FIND_PLACEHOLDER_KEY));
  protected readonly groups = computed((): PhxPaletteGroup[] => {
    if (!this.open()) {
      return [];
    }
    const query = this.query().trim();
    return [
      { id: 'tabs', label: this.i18n.t(FIND_TABS_KEY), items: this.tabItems(query === '') },
      { id: 'closed', label: this.i18n.t(FIND_CLOSED_KEY), items: this.closedItems() },
      {
        id: 'sections',
        label: this.i18n.t(FIND_SECTIONS_KEY),
        filtered: true,
        items: this.product.find(query).map((hit) => this.sectionItem(hit)),
      },
      { id: 'actions', label: this.i18n.t(FIND_ACTIONS_KEY), items: this.actionItems() },
    ];
  });

  constructor() {
    effect(() => {
      if (this.open()) {
        untracked(() => this.product.prepareSearch());
      }
    });
  }

  protected choose({ item, newTab }: PhxPaletteChoice): void {
    if (isFindRun(item.data)) {
      this.product.interrupt();
      item.data(newTab);
      this.chosen.emit();
    }
  }

  private tabItems(recent: boolean): PhxPaletteItem[] {
    const tabs = this.workspace.detailed(this.tabs.tabs());
    const active = this.tabs.activeId();
    const hint = this.i18n.t(FIND_GO_KEY);
    return tabs
      .filter((tab) => !recent || tab.id !== active)
      .sort((left, right) => usedAt(right) - usedAt(left))
      .map((tab): PhxPaletteItem => {
        const block = blockOf(tabs, tab.id);
        const openers = block.slice(
          0,
          block.findIndex((item) => item.id === tab.id),
        );
        const area = this.areaName(this.tabAreas.of(tab.id));
        const run: FindRun = () => void this.workspace.activate(tab);
        return {
          id: tab.id,
          label: tab.label,
          icon: tab.icon ?? block[0]?.icon,
          place: placeOf([
            area,
            ...openers.map((opener) => opener.label).filter((name) => name !== area),
            tab.detail,
          ]),
          hint,
          data: run,
        };
      });
  }

  private closedItems(): PhxPaletteItem[] {
    return this.workspace.closedTabs().map((tab): PhxPaletteItem => {
      const run: FindRun = () => void this.workspace.restore(tab.id);
      return {
        id: tab.id,
        label: tab.label,
        icon: tab.icon,
        place: placeOf([tab.place, tab.detail]),
        data: run,
      };
    });
  }

  private sectionItem(hit: MenuHit): PhxPaletteItem {
    const label = hit.parts.map((part) => part.text).join('');
    const run: FindRun = (newTab) => {
      if (newTab) {
        const { func, url, icon } = hit;
        void this.workspace.openInNewTab({ func, url, label, icon, problem: null, tabs: [] });
      } else {
        void this.product.openHit(hit);
      }
    };
    return {
      id: `${hit.area}|${hit.key}`,
      label,
      icon: hit.icon ?? undefined,
      place: placeOf([hit.place]),
      newTab: true,
      data: run,
    };
  }

  private actionItems(): PhxPaletteItem[] {
    return (this.boot.payload()?.shortcuts ?? []).map((tile): PhxPaletteItem => {
      const run: FindRun = () => void this.router.navigateByUrl(`/${SCREEN_PATH}/${tile.screen}`);
      return {
        id: tile.screen,
        label: this.i18n.t(tile.label),
        icon: isIconName(tile.icon) ? tile.icon : undefined,
        place: placeOf([this.areaName(this.tabAreas.ofFunc(tile.screen))]),
        data: run,
      };
    });
  }

  private areaName(id: string | null): string | null {
    const areas = this.tabAreas.areas();
    const area = areas.length > 1 ? areas.find((item) => item.id === id) : undefined;
    return area === undefined ? null : this.i18n.t(area.label);
  }
}

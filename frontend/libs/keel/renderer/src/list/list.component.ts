import { BreakpointObserver } from '@angular/cdk/layout';
import { DOCUMENT, Location, NgTemplateOutlet } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  DestroyRef,
  ElementRef,
  Injector,
  booleanAttribute,
  afterNextRender,
  afterRenderEffect,
  computed,
  contentChild,
  contentChildren,
  effect,
  inject,
  input,
  linkedSignal,
  output,
  signal,
  untracked,
  viewChild,
  type TemplateRef,
} from '@angular/core';
import { takeUntilDestroyed, toObservable, toSignal } from '@angular/core/rxjs-interop';
import {
  KeelBoot,
  KeelCallError,
  KeelClient,
  KeelDates,
  KeelDescriptors,
  KeelEvents,
  KeelI18n,
  listFetch,
  type KeelListFetch,
} from '@globalart/keel/client';
import { RemoteOptions, isObject, newIdempotencyKey, unreachable } from '@globalart/keel/forms';
import {
  entityPrefix,
  type Action,
  type CallError,
  type Column,
  type Descriptor,
  type Envelope,
  type ExportFormat,
  type Filter,
  type InlineEdit,
  type Link,
  type Notice,
  type PageColumns,
} from '@globalart/keel/meta';
import {
  PHX_LABELS,
  PhxBannerComponent,
  PhxButtonComponent,
  PhxColumnFilterComponent,
  PhxDataTableComponent,
  PhxDropdownComponent,
  PhxFilterChipListComponent,
  PhxIconButtonComponent,
  PhxIconComponent,
  PhxListTableComponent,
  PhxModalService,
  PhxPageHeaderComponent,
  type PhxPageHeaderLeading,
  type PhxPageHeaderMenuItem,
  PhxSearchbarComponent,
  PhxSortButtonComponent,
  PhxTableCellDirective,
  PhxTableEmptyDirective,
  PhxToastService,
  PhxToggleComponent,
  PhxToolbarButtonComponent,
  PhxToolbarComponent,
  PhxToolbarDividerComponent,
  type PhxCellChange,
  type PhxColumn,
  type PhxColumnFilter,
  type PhxDataTablePage,
  type PhxButtonAppearance,
  type PhxFilterChip,
  type PhxIconName,
  type PhxCellContext,
  type PhxRowAction,
  type PhxRowActionEvent,
  type PhxRowEvent,
  type PhxSort,
  type PhxSortField,
  type PhxStatusValue,
} from '@globalart/phoenix-ui';
import {
  EMPTY,
  Subject,
  catchError,
  combineLatest,
  filter,
  firstValueFrom,
  from,
  fromEvent,
  groupBy,
  map,
  merge,
  mergeMap,
  of,
  startWith,
  switchMap,
  take,
  tap,
  timer,
  type Observable,
} from 'rxjs';
import { KeelFollowedActions } from '../action/arrival';
import { withFacts } from '../action/facts';
import {
  KeelActionRunner,
  idsLimitOf,
  idsOf,
  keyOf,
  labelKeyOf,
  lacksScreenParams,
  type Row,
} from '../action/runner';
import { KeelAside, type KeelAsideRows } from '../aside/aside';
import {
  ACTIONS_WIDTH,
  MOBILE_QUERY,
  MOMENT_FORMAT,
  NO_STATUS,
  SELECT_WIDTH,
  columnsOf,
  emptyWordOf,
  alsoHidden,
  blankColumnsOf,
  hiddenInMaster,
  hiddenToFit,
  needsOf,
  ownWordOf,
  pageColumnOf,
  remoteOf,
  statusOf,
  totalsOf,
  wrapsOf,
  type ColumnScope,
  type ColumnTotal,
} from '../columns';
import { dateFormatter, numberFormatter, usableZone } from '../intl';
import { ROW_HEIGHT_KEY, describeError } from '../messages';
import { MULTI_TITLE_KEY, isMultiForm, openMultiForm } from '../multi/multi-form.component';
import { KeelMethodIconComponent } from '../icon/method-icon.component';
import { KeelNavigation, type ScreenTarget } from '../navigation';
import { KEEL_SCREEN_DEPTH } from '../depth';
import { keelPagePath } from '../path';
import { selectedFieldsOf, selectionTarget } from '../selected';
import { KEEL_WORKSPACE, TAB_PARAM, type WorkspaceListState } from '../workspace';
import {
  EXPORT_FUNCTION,
  actionOf,
  actionsOf,
  appearanceOf,
  defaultActionOf,
  emptyActionOf,
  iconOf,
  isFixed,
  isHidden,
  isSelectionBulk,
  rowActionsOf,
  screenParamsOf,
  selectionActionsOf,
  toolbarActionsOf,
  type RowScope,
} from './actions';
import { bytesText } from './bytes';
import { chipsOf, namedColumns, type ChipOptions } from './chips';
import { NO_COUNTS, countsOf } from './counts';
import { CARD_STATE_KEY, LONG_WORD_LENGTH, partsOf, stateColumnOf, stateOf } from './cells';
import { markClosedRows, markCurrentRow, rowElementAt, rowIndexOf } from './current';
import { KeelTableDensity } from './density';
import { withDot } from './dot';
import { compactColumnsOf, type CompactColumn, type CompactData } from './compact';
import { KeelCompactTableComponent, type CompactAct } from './compact.component';
import { markFixedRows } from './fixed';
import { KeelExports, exportQueryOf, formatKeyOf, formatsOf } from './export';
import { concerns, invalidations } from './invalidate';
import {
  hasAlternatives,
  linkOf,
  mayBePlain,
  opensElsewhere,
  resolvedLink,
  screenTargetOf,
} from './links';
import {
  CARD_NEST_INDENT,
  CELL_ICON_GAP,
  CELL_ICON_SIZE,
  CELL_NEST_INDENT,
  iconKindOf,
  isBlankCell,
  isDressed,
  isNested,
  nests,
} from './dressed';
import { KeelAgeComponent } from './age.component';
import { RemoteLabels, answersOf, remoteColumnsOf, valuesOf, type LabelAnswers } from './labels';
import { KeelListNoticeComponent } from './notice.component';
import { type ColumnPref, KeelColumnOrders, reordered } from './order';
import {
  declaredPlacements,
  hiddenWithPage,
  movedPlacements,
  withPageColumns,
  woven,
  type PageChoice,
} from './page-columns';
import { pickRows } from './pick';
import {
  KeelListCellDirective,
  KeelListEmptyDirective,
  withRowItems,
  type KeelListCellContext,
  type KeelRowItem,
} from './slots';
import { pillsOf, type PinnedPill } from './pinned';
import { dateOf, isRelative, relativeClock, relativeText } from './relative';
import { offeredFilter, scopeOf, searchOf } from './scope';
import { tagSlotOf, tagTextOf, tagTokensCss, TAG_HEIGHT, TAG_MIN_WIDTH } from './tag';
import { grownTexts, roomyColumns, sizedColumns, textsOf, type CellTexts } from './widths';

export interface ReadonlyToggle {
  key: string;
  label: string;
}

type RowKey = string | number;

type Depth = 'parent' | 'nested';

interface SelectionButton {
  key: string;
  action: Action;
}

interface PrefSave {
  name: string;
  pref: ColumnPref;
  wait: number;
}

interface MeasuredTexts {
  held: string;
  seen: CellTexts;
}

function sameNeeds(left: Record<string, number>, right: Record<string, number>): boolean {
  const keys = Object.keys(left);
  return keys.length === Object.keys(right).length && keys.every((key) => left[key] === right[key]);
}

function sameKeys(left: string[] | null, right: string[] | null): boolean {
  if (left === null || right === null) {
    return left === right;
  }
  return left.length === right.length && left.every((key, index) => key === right[index]);
}

export type CompactRows =
  | { phase: 'loading' }
  | { phase: 'loaded'; rows: Row[]; total: number; notice: Notice | null }
  | { phase: 'failed'; error: CallError };

const COMPACT_LOADING: CompactRows = { phase: 'loading' };
const COMPACT_ACTION_KEY = '__action';
const TABLE_ACTIONS_WIDTH = 100;
const COMPACT_ACTION_WIDTH = 120;
const REFRESH_ITEM = 'refresh';
const COPY_LINK_ITEM = 'copy-link';
const REFRESH_KEY = 'keel.action.refresh';
const COPY_LINK_KEY = 'keel.list.copyLink';
const LINK_COPIED_KEY = 'keel.list.linkCopied';
const LINK_FAILED_KEY = 'keel.list.linkFailed';
const CHIP_OPTIONS: ChipOptions = { separator: ', ' };
const OWN_CLICK_TARGETS = 'a, button, input, label';
const ROW_CONTROLS = `${OWN_CLICK_TARGETS}, .cell_check, .cell_actions`;
const SCROLL_STEP = 200;
const WIDTH_SAVE_WAIT = 400;
const SCROLL_LIMIT = 1000;
const TRUNCATED_KEY = 'keel.list.truncated';
const SELECTED_OF_KEY = 'keel.list.selectedOf';
const SEARCH_SHORTCUT = '/';
const TYPING_TARGETS =
  'input:not([type="checkbox"]):not([type="radio"]), textarea, select, ' +
  '[contenteditable]:not([contenteditable="false"]), [role="textbox"], [role="combobox"]';
const OPEN_WINDOWS =
  '[aria-modal="true"], dialog[open], phx-drawer, ' +
  '.cdk-overlay-container [role="dialog"], .cdk-overlay-container [role="menu"]';
const OUT_OF_REACH = '[hidden], [inert]';
const LIST_TABLE = 'phx-data-table [role="table"]';

export interface Moment {
  age: string;
  full: string;
}

export interface BesideTag {
  key: string;
  label: string;
  tone: string | null;
  value: unknown;
}

function rowKeyOf(row: Row, field: string): RowKey {
  const value = row[field];
  return typeof value === 'number' ? value : String(value);
}

function selectingClick(event: Event): MouseEvent | null {
  if (!(event instanceof MouseEvent) || ('pointerType' in event && event.pointerType === 'touch')) {
    return null;
  }
  const target = event.target;
  return target instanceof Element && target.closest(ROW_CONTROLS) !== null ? null : event;
}

@Component({
  selector: 'keel-list',
  imports: [
    NgTemplateOutlet,
    PhxBannerComponent,
    PhxButtonComponent,
    PhxPageHeaderComponent,
    PhxDataTableComponent,
    PhxFilterChipListComponent,
    PhxButtonComponent,
    PhxColumnFilterComponent,
    PhxDropdownComponent,
    PhxIconButtonComponent,
    PhxIconComponent,
    PhxListTableComponent,
    KeelAgeComponent,
    KeelCompactTableComponent,
    KeelListNoticeComponent,
    PhxSearchbarComponent,
    PhxSortButtonComponent,
    PhxTableCellDirective,
    PhxTableEmptyDirective,
    PhxToggleComponent,
    PhxToolbarComponent,
    PhxToolbarButtonComponent,
    PhxToolbarDividerComponent,
    KeelMethodIconComponent,
  ],
  template: `
    @if (compact() !== null) {
      <ng-template #actionCell let-row="row">
        @let single = compactAction();
        @if (single !== null && !(single.hidden?.(row) ?? false)) {
          <button
            phxButton
            type="button"
            class="compact-action"
            (click)="runCompactAction($event, single, row)"
          >
            {{ single.label }}
          </button>
        }
      </ng-template>
      @if (compactNotice(); as shownNotice) {
        <keel-list-notice
          [notice]="shownNotice"
          [actions]="actionIds()"
          (act)="runNoticed($event)"
        />
      }
      @if (compactLoaded()) {
        <keel-compact-table
          class="compact"
          [columns]="compactTable()"
          [rows]="firstRowsOf(compactRows())"
          [rowKey]="key()"
          [dotFirst]="compactDot()"
          [action]="compactButton()"
          [clickable]="clickable()"
          [label]="title()"
          [slotOf]="tagSlotOf"
          (rowClick)="activate($event)"
          (act)="onCompactAct($event)"
        />
      } @else if (compactNotice() === null) {
        <phx-list-table
          class="compact"
          appearance="sheet"
          [mode]="narrow() ? 'auto' : 'desktop'"
          [columns]="compactColumns()"
          [hiddenColumns]="shownHidden()"
          [rows]="firstRowsOf(compactRows())"
          [rowKey]="key()"
          [loading]="compactRows().phase === 'loading'"
          [skeletonRows]="compact() ?? 1"
          [footer]="false"
          [rowActions]="compactAction() === null ? rowActions() : []"
          (rowAction)="onRowAction($event)"
          (filterSearchChange)="searchFilter($event.column.key, $event.query)"
          (filterLoadMore)="loadFilter($event.key)"
          [label]="title()"
          [emptyTitle]="emptyTitle()"
          [clickable]="clickable()"
          (rowClick)="onRowClick($event)"
        >
          <ng-template phxTableEmpty>
            <ng-container *ngTemplateOutlet="bareEmpty; context: { $implicit: null }" />
          </ng-template>
        </phx-list-table>
      }
    } @else {
      <phx-page-header
        compact
        [title]="heading()"
        [prefix]="leading() === null ? path() : null"
        [count]="rowCount()"
        [leading]="leading()"
        [menuItems]="menuItems()"
        (leadingClick)="goBack()"
        (menuSelect)="runMenu($event)"
      >
        <div phxToolbar class="header-tools">
          <ng-content select="[keelListLead]" />
          @if (searchable()) {
            <phx-searchbar
              [collapsible]="!scrolls()"
              [block]="scrolls() && narrow()"
              [value]="tableSearch()"
              (search)="searchTable($event)"
              (cancel)="leaveSearch()"
            />
          }
          @if (sortFields().length > 0) {
            <phx-sort-button
              [fields]="sortFields()"
              [sort]="sortList()"
              (change)="sortTable($event)"
            />
          }
          @if (pills().length > 0) {
            <div class="pins">
              @for (pinned of pills(); track pinned.key) {
                <button
                  phxButton
                  rounded
                  type="button"
                  class="pinned"
                  aria-haspopup="dialog"
                  [attr.aria-expanded]="pinnedKey() === pinned.key"
                  [attr.data-pinned]="pinned.key"
                  (click)="togglePinned(pinned.key, $event)"
                >
                  <span class="pinned__text"
                    ><span class="pinned__label">{{ pinned.label }}: </span>{{ pinned.words }}</span
                  >
                  <phx-icon name="chevron-down" />
                </button>
              }
            </div>
          }
          @if (tableFilters().length > 0) {
            <button
              phxIconButton
              type="button"
              icon="funnel-x"
              [label]="labels.resetFilters"
              [title]="labels.resetFilters"
              [badge]="tableFilters().length"
              (click)="clearFilters()"
            ></button>
          }
          @if (hasPill()) {
            <phx-toolbar class="pill">
              @for (action of newActions(); track action.id) {
                <button
                  phxToolbarButton
                  type="button"
                  [primary]="$first"
                  [icon]="iconOf(action)"
                  [disabled]="unresolved(action)"
                  [attr.data-action]="action.id"
                  (click)="run(action)"
                >
                  {{ labelOf(action) }}
                  @if (countOf(action) !== null) {
                    <span class="count">{{ countOf(action) }}</span>
                  }
                </button>
              }
              @if (newActions().length > 0 && selectionActions().length > 0) {
                <phx-toolbar-divider />
              }
              @for (button of selectionButtons(); track button.key) {
                @let action = button.action;
                @if (iconOf(action) === null) {
                  <button
                    phxToolbarButton
                    type="button"
                    [disabled]="!selectionEnabled(action)"
                    [attr.data-action]="action.id"
                    (click)="runSelection(action)"
                  >
                    {{ labelOf(action) }}
                  </button>
                } @else {
                  <button
                    phxToolbarButton
                    type="button"
                    [icon]="iconOf(action)"
                    [label]="labelOf(action)"
                    [title]="labelOf(action)"
                    [disabled]="!selectionEnabled(action)"
                    [attr.data-action]="action.id"
                    (click)="runSelection(action)"
                  ></button>
                }
              }
              @if (
                otherActions().length > 0 && newActions().length + selectionActions().length > 0
              ) {
                <phx-toolbar-divider />
              }
              @for (action of otherActions(); track action.id) {
                <button
                  phxToolbarButton
                  type="button"
                  [primary]="newActions().length === 0 && takesSelected(action)"
                  [icon]="iconOf(action)"
                  [disabled]="blocked(action)"
                  [attr.data-action]="action.id"
                  (click)="runOther(action)"
                >
                  {{ captionOf(action) }}
                  @if (countOf(action) !== null) {
                    <span class="count">{{ countOf(action) }}</span>
                  }
                </button>
              }
            </phx-toolbar>
          }
        </div>
        @if (chips().length > 0) {
          <phx-filter-chip-list
            phxFilters
            delimiter="="
            [filters]="chips()"
            (remove)="removeChip($event)"
            (reset)="clearFilters()"
          />
        }
      </phx-page-header>
      <phx-dropdown
        #pinnedPopup
        trapFocus
        mobileSheet
        role="dialog"
        align="start"
        [label]="pinnedColumn()?.label ?? null"
        (closed)="pinnedKey.set(null)"
      >
        @if (pinnedColumn(); as column) {
          <phx-column-filter
            [column]="column"
            [value]="filterValueOf(column.key)"
            [remote]="!!column.filterRemote"
            [options]="column.filterRemote ? (column.filterOptions ?? []) : null"
            [loading]="!!column.filterLoading"
            [more]="!!column.filterMore"
            [applyLabel]="labels.apply"
            (searchChange)="searchFilter(column.key, $event)"
            (loadMore)="loadFilter(column.key)"
            (apply)="choose(column.key, $event); pinnedPopup.hide('select')"
            (reset)="choose(column.key, []); pinnedPopup.hide('select')"
          />
        }
      </phx-dropdown>
      <ng-content select="[keelListAbove]" />
      @for (fetch of [fetch()]; track fetch) {
        @if (noteLines().length > 0 && !emptyNotes()) {
          <phx-banner class="notes" status="info" role="note">
            @for (line of noteLines(); track $index) {
              <p class="note">{{ line }}</p>
            }
          </phx-banner>
        }
        @if (notice(); as shownNotice) {
          <keel-list-notice
            [notice]="shownNotice"
            [actions]="actionIds()"
            (act)="runNoticed($event)"
          />
        }
        <phx-data-table
          [class.table_gone]="tableGone()"
          columnsMenu
          densityToggle
          [density]="density.value()"
          (densityChange)="density.set($event)"
          [densityLabel]="densityLabel()"
          [columns]="tableColumns()"
          [fetch]="fetch"
          [paging]="scrolls() ? 'scroll' : 'pages'"
          [scrollStep]="scrollStep"
          [scrollLimit]="scrollLimit"
          [rowKey]="key()"
          [label]="title()"
          [searchable]="false"
          [(search)]="tableSearch"
          [(sort)]="tableSort"
          [(filters)]="tableFilters"
          [hiddenColumns]="shownHidden()"
          (hiddenColumnsChange)="hideColumns($event)"
          [columnOrder]="tableOrder()"
          (columnOrderChange)="reorder($event)"
          [columnWidths]="widths()"
          (columnWidthsChange)="resizeColumns($event)"
          [selectable]="selectable()"
          [selection]="selection()"
          (selectionChange)="onSelection($event)"
          [rowActions]="rowActions()"
          [clickable]="clickable()"
          [reload]="reload"
          [emptyTitle]="emptyTitle()"
          [emptyText]="emptyText()"
          (rowClick)="onRowClick($event)"
          (rowDblClick)="onRowDblClick($event)"
          (filterSearchChange)="searchFilter($event.column.key, $event.query)"
          (filterLoadMore)="loadFilter($event.key)"
          (contextMenu)="onContextMenu($event)"
          (rowAction)="onRowAction($event)"
          (cellChange)="onCellChange($event)"
          (failed)="onFailed()"
          (loaded)="remember($event)"
        >
          @if (loadFailed()) {
            <ng-template phxTableEmpty>
              <ng-container *ngTemplateOutlet="failedLoad" />
            </ng-template>
          } @else if (bareEmptyShown()) {
            <ng-template phxTableEmpty>
              @if (ownEmpty(); as own) {
                <ng-container *ngTemplateOutlet="own.template" />
              } @else {
                <ng-container
                  *ngTemplateOutlet="bareEmpty; context: { $implicit: emptyButton() }"
                />
              }
            </ng-template>
          }
          @for (cell of ownCells(); track cell.key()) {
            <ng-template [phxTableCell]="cell.key()" let-value let-row="row">
              <ng-container
                *ngTemplateOutlet="cell.template; context: { $implicit: value, row: row }"
              />
            </ng-template>
          }
          @for (key of remoteKeys(); track key) {
            <ng-template [phxTableCell]="key" let-value let-row="row">
              <span class="remote" [attr.title]="rawOf(row, key)">{{ value }}</span>
            </ng-template>
          }
          @for (key of wrappedKeys(); track key) {
            <ng-template [phxTableCell]="key" let-value>
              <ng-container
                *ngTemplateOutlet="
                  wrappedText;
                  context: { $implicit: value, title: value, lines: linesOf(key) }
                "
              />
            </ng-template>
          }
          @for (key of tagKeys(); track key) {
            <ng-template [phxTableCell]="key" let-value>
              @let text = tagText(value);
              @if (emptyOf(key, value); as word) {
                <span class="empty">{{ word }}</span>
              } @else if (text !== '') {
                <span
                  class="tag"
                  [attr.data-hue]="tagSlot(key, value)"
                  [style.color]="tagInk(key, value)"
                  [style.background-color]="tagGround(key, value)"
                  [attr.title]="text"
                  >{{ text }}</span
                >
              } @else {
                <span class="blank"></span>
              }
            </ng-template>
          }
          @for (key of linkedKeys(); track key) {
            <ng-template [phxTableCell]="key" let-value let-row="row">
              @if (linkHref(key, row); as href) {
                <a
                  class="link"
                  [attr.href]="href"
                  [attr.title]="value"
                  (click)="followLink($event, key, row, value)"
                  >{{ value }}</a
                >
              } @else {
                <span class="plain" [attr.title]="value">{{ value }}</span>
              }
            </ng-template>
          }
          @for (key of linkedStateKeys(); track key) {
            <ng-template [phxTableCell]="key" let-value let-row="row">
              @let state = stateOfCell(value);
              @if (state.label) {
                <span class="linked-state">
                  <span
                    class="card-state__mark"
                    [attr.data-status]="state.status"
                    aria-hidden="true"
                  ></span>
                  @if (linkHref(key, row); as href) {
                    <a
                      class="link"
                      [attr.href]="href"
                      [attr.title]="state.label"
                      (click)="followLink($event, key, row, state.label)"
                      >{{ state.label }}</a
                    >
                  } @else {
                    <span class="plain" [attr.title]="state.label">{{ state.label }}</span>
                  }
                </span>
              }
            </ng-template>
          }
          @for (key of bytesKeys(); track key) {
            <ng-template [phxTableCell]="key" let-value>
              @if (emptyOf(key, value); as word) {
                <span class="empty">{{ word }}</span>
              } @else {
                <span class="bytes" [attr.title]="value">{{ bytesOf(value) }}</span>
              }
            </ng-template>
          }
          @for (column of dressedColumns(); track column.key) {
            <ng-template [phxTableCell]="column.key" let-value let-row="row">
              @let depth = depthOf(column, row);
              <span
                class="dressed"
                [class.dressed_beside]="column.key === besideKey()"
                [class.dressed_parent]="depth === 'parent'"
                [class.dressed_nested]="depth === 'nested'"
              >
                @if (iconOfCell(column, row); as kind) {
                  <keel-method-icon [kind]="kind" [size]="iconSize" />
                }
                <ng-template #dressedName>
                  @let text = textOfCell(column, value);
                  @let href = linkHref(column.key, row);
                  @if (emptyOf(column.key, value); as word) {
                    <span class="empty">{{ word }}</span>
                  } @else if (href !== null) {
                    <a
                      class="link"
                      [attr.href]="href"
                      [attr.title]="titleOfCell(column, row, text)"
                      (click)="followLink($event, column.key, row, value)"
                      >{{ text }}</a
                    >
                  } @else if (wraps(column)) {
                    <ng-container
                      *ngTemplateOutlet="
                        wrappedText;
                        context: {
                          $implicit: text,
                          title: titleOfCell(column, row, text),
                          lines: linesOf(column.key),
                        }
                      "
                    />
                  } @else {
                    <span class="plain" [attr.title]="titleOfCell(column, row, text)">{{
                      text
                    }}</span>
                  }
                </ng-template>
                @if (column.key === besideKey()) {
                  @let under = underOf(row);
                  @let tags = besideTagsOf(row);
                  <span class="dressed__stack" [class.dressed__stack_under]="under !== ''">
                    <span class="dressed__line">
                      <span class="dressed__name">
                        <ng-container *ngTemplateOutlet="dressedName" />
                      </span>
                      @for (tag of tags; track tag.key) {
                        @if (ownCellOf(tag.key); as own) {
                          <span class="beside-cell" [attr.data-beside]="tag.key">
                            <ng-container
                              *ngTemplateOutlet="own; context: { $implicit: tag.value, row: row }"
                            />
                          </span>
                        } @else if (tag.tone !== null) {
                          <span
                            class="beside"
                            [attr.data-beside]="tag.key"
                            [attr.data-tone]="tag.tone"
                            >{{ tag.label }}</span
                          >
                        } @else {
                          <span
                            class="tag tag_beside"
                            [attr.data-beside]="tag.key"
                            [attr.data-hue]="tagSlot(tag.key, tag.value)"
                            [style.color]="tagInk(tag.key, tag.value)"
                            [style.background-color]="tagGround(tag.key, tag.value)"
                            [attr.title]="tag.label"
                            >{{ tag.label }}</span
                          >
                        }
                      }
                    </span>
                    @if (under !== '') {
                      <span class="under" [class.under_apart]="tags.length > 0">{{ under }}</span>
                    }
                  </span>
                } @else {
                  <ng-container *ngTemplateOutlet="dressedName" />
                }
              </span>
            </ng-template>
          }
          @for (column of relativeColumns(); track column.key) {
            <ng-template [phxTableCell]="column.key" let-value>
              @if (momentOf(value); as moment) {
                <keel-age class="plain" [age]="moment.age" [full]="moment.full" />
              } @else if (emptyOf(column.key, value)) {
                <span class="empty">{{ emptyOf(column.key, value) }}</span>
              } @else {
                <span class="blank"></span>
              }
            </ng-template>
          }
          @for (toggle of readonlyToggles(); track toggle.key) {
            <ng-template [phxTableCell]="toggle.key" let-value>
              <phx-toggle [checked]="!!value" disabled [ariaLabel]="toggle.label" />
            </ng-template>
          }
          <span phxTableStats class="totals">
            @if (selectedOfLine(); as line) {
              <span class="selected-of">{{ line }}</span>
            }
            @for (total of totals(); track total.key) {
              <span class="total" [attr.data-total]="total.key"
                >{{ total.label }}: {{ total.value }}</span
              >
            }
            @if (footerLine(); as line) {
              <span class="footer-line">{{ line }}</span>
            }
            @if (truncatedLine(); as line) {
              <span class="footer-line" data-truncated>{{ line }}</span>
            }
          </span>
        </phx-data-table>
      }
    }
    <ng-template #wrappedText let-text let-title="title" let-lines="lines">
      @if (lines === 1) {
        <span class="wrapped" data-lines="1" [attr.title]="title">{{ text }}</span>
      } @else {
        <span class="wrapped" [attr.data-lines]="lines" [attr.title]="title"
          ><span class="words">
            @for (part of parts(text); track $index) {
              <span [class.word]="part !== ' '" [class.word_long]="part.length >= longWord">{{
                part
              }}</span>
            }
          </span></span
        >
      }
    </ng-template>
    <ng-template #cardState let-row="row">
      @let state = cardStateOf(row);
      @let key = cardStateKey();
      @if (state !== null) {
        <span class="card-state">
          <span
            class="card-state__mark"
            [attr.data-status]="state.status"
            aria-hidden="true"
          ></span>
          @if (key !== null && linkHref(key, row); as href) {
            <a
              class="link"
              [attr.href]="href"
              (click)="followLink($event, key, row, state.label)"
              >{{ state.label }}</a
            >
          } @else {
            {{ state.label }}
          }
        </span>
      }
    </ng-template>
    <ng-template #failedLoad>
      <div class="bare">
        <div class="bare-title" role="heading" aria-level="3">{{ labels.loadFailed }}</div>
        <p class="bare-text">{{ labels.loadFailedText }}</p>
        <button phxButton type="button" icon="refresh-cw" data-retry (click)="refresh()">
          {{ labels.retry }}
        </button>
      </div>
    </ng-template>
    <ng-template #bareEmpty let-action>
      <div class="bare">
        <div class="bare-title" role="heading" aria-level="3">
          {{ emptyTitle() ?? labels.nothingFound }}
        </div>
        @if (emptyText(); as text) {
          <p class="bare-text">{{ text }}</p>
        }
        @if (action !== null) {
          <button
            [phxButton]="appearanceOf(action)"
            type="button"
            data-empty-action
            [icon]="iconOf(action)"
            [disabled]="unresolved(action)"
            (click)="run(action)"
          >
            {{ labelOf(action) }}
          </button>
        }
      </div>
    </ng-template>
  `,
  styles: `
    :host {
      display: flex;
      flex-direction: column;
      gap: 16px;
      min-height: 0;
    }
    .bare {
      display: flex;
      flex-direction: column;
      gap: 12px;
      margin-top: 4px;
      align-items: center;
      padding: 24px 20px;
      background-color: var(--phx-surface);
      border-radius: var(--phx-radius-large);
    }
    .bare-title {
      max-width: 400px;
      font: var(--phx-heading-14);
      color: var(--phx-ink);
      text-align: center;
    }
    .bare-text {
      max-width: 400px;
      margin: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      text-align: center;
      white-space: pre-line;
    }
    .notes {
      display: block;
    }
    .note {
      margin: 0;
      font: var(--phx-text-14);
      overflow-wrap: anywhere;
    }
    .note + .note {
      margin-top: 4px;
    }
    .tag {
      display: inline-flex;
      box-sizing: border-box;
      align-items: center;
      justify-content: center;
      min-width: ${TAG_MIN_WIDTH}px;
      max-width: 100%;
      height: ${TAG_HEIGHT}px;
      padding: 0 10px;
      overflow: hidden;
      font: var(--phx-heading-14);
      line-height: ${TAG_HEIGHT}px;
      color: var(--keel-tag-10-fg);
      text-overflow: ellipsis;
      white-space: nowrap;
      background-color: var(--keel-tag-10-bg);
      border-radius: var(--phx-radius-compact);
    }
    .link,
    .plain {
      min-width: 0;
      overflow: hidden;
      font: var(--phx-text-14);
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .plain {
      color: var(--phx-ink);
    }
    .link {
      color: var(--phx-accent-text);
      text-decoration: none;
    }
    @media (hover: hover) {
      .link:hover {
        text-decoration: underline;
      }
    }
    .link:focus-visible {
      text-decoration: underline;
    }
    .link:focus-visible {
      outline: var(--phx-focus-ring);
      border-radius: var(--phx-radius-tiny);
    }
    .compact-action {
      height: 28px;
      min-height: 28px;
      padding-block: 0;
    }
    :host ::ng-deep .cell_header[data-column='__action'] phx-sort-indicator {
      position: absolute;
      width: 1px;
      height: 1px;
      overflow: hidden;
      clip-path: inset(50%);
    }
    :host ::ng-deep .row[data-idle] {
      cursor: default;
    }
    :host ::ng-deep .row[role='row'][aria-current='true'],
    :host ::ng-deep .card[role='row'][aria-current='true'] {
      background-color: var(--phx-selected);
    }
    :host ::ng-deep .row[role='row'][data-closed],
    :host ::ng-deep .card[data-closed] .card__primary {
      cursor: default;
    }
    @media (hover: hover) {
      :host ::ng-deep .body .row[role='row'][data-closed]:hover {
        box-shadow: none;
      }
      :host ::ng-deep .cards__body .card[role='row'][data-closed]:hover {
        box-shadow: none;
      }
    }
    :host ::ng-deep .card__label {
      overflow-wrap: anywhere;
    }
    :host ::ng-deep .status__dot_none {
      display: none;
    }
    :host ::ng-deep [data-fixed] .cell_check > *,
    :host ::ng-deep [data-fixed] .card__check > *,
    :host ::ng-deep [data-bare] .kebab {
      visibility: hidden;
      pointer-events: none;
    }
    .header-tools {
      display: flex;
      flex-wrap: wrap;
      width: 100%;
      align-items: center;
      gap: 8px;
      min-width: 0;
    }
    .pill {
      margin-left: auto;
    }
    .pins {
      display: flex;
      flex-wrap: wrap;
      gap: 8px;
      min-width: 0;
      max-width: 100%;
    }
    .pinned {
      max-width: 100%;
      min-width: 0;
    }
    .pinned__text {
      min-width: 0;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .pinned__label {
      font-weight: 400;
    }
    .header-tools phx-searchbar.layout_block {
      flex: 1 1 calc(100% - var(--phx-control-height) - 8px);
      width: auto;
      min-width: 0;
    }
    .table_gone {
      display: none;
    }
    @media ${MOBILE_QUERY} {
      .pins {
        flex-basis: 100%;
      }
    }
    .count {
      display: inline-block;
      height: 16px;
      margin-left: 4px;
      padding: 0 5px;
      font: var(--phx-text-12-single);
      font-weight: 500;
      line-height: 16px;
      color: var(--phx-ink);
      background-color: var(--phx-ground-deep);
      border-radius: var(--phx-radius-small);
    }
    .totals {
      display: contents;
    }
    .bytes {
      overflow: hidden;
      font: var(--phx-text-14);
      font-variant-numeric: tabular-nums;
      color: var(--phx-ink);
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .footer-line {
      min-width: 0;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
    }
    .wrapped {
      display: -webkit-box;
      min-width: 0;
      margin: 6px 0;
      overflow: hidden;
      font: var(--phx-text-14);
      color: var(--phx-ink);
      -webkit-line-clamp: 6;
      line-clamp: 6;
      -webkit-box-orient: vertical;
    }
    .wrapped[data-lines='2'] {
      -webkit-line-clamp: 2;
      line-clamp: 2;
    }
    .wrapped[data-lines='1'] {
      display: block;
      margin: 0;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .words {
      display: block;
    }
    .word {
      display: inline-block;
      max-width: 100%;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
      vertical-align: top;
    }
    .word_long {
      display: inline;
      overflow: visible;
      overflow-wrap: anywhere;
      white-space: normal;
    }
    :host ::ng-deep .card_open .wrapped {
      line-clamp: none;
      -webkit-line-clamp: none;
    }
    :host ::ng-deep .card .word {
      overflow-wrap: anywhere;
      white-space: normal;
    }
    :host ::ng-deep .card__primary .link,
    :host ::ng-deep .card__primary .plain,
    :host ::ng-deep .card__primary .value,
    :host ::ng-deep .card__primary .remote {
      padding-block: 6px;
      overflow-wrap: anywhere;
      white-space: normal;
    }
    :host ::ng-deep .cell .value:empty::before,
    :host ::ng-deep .card .value:empty::before,
    :host ::ng-deep .cell phx-table-chips:empty::before,
    .words:empty::before,
    .wrapped:empty::before,
    .remote:empty::before,
    .plain:empty::before,
    .link:empty::before,
    .bytes:empty::before,
    .blank:empty::before {
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      content: '—';
    }
    .card-state {
      display: inline-flex;
      gap: 8px;
      align-items: center;
      font: var(--phx-text-14);
      color: var(--phx-ink);
    }
    .card-state__mark {
      flex: none;
      width: 8px;
      height: 8px;
      background: var(--phx-ink-faint);
      border-radius: 50%;
    }
    .card-state__mark[data-status='success'] {
      background: var(--phx-success);
    }
    .card-state__mark[data-status='warning'] {
      background: var(--phx-warning);
    }
    .card-state__mark[data-status='danger'] {
      background: var(--phx-danger);
    }
    .card-state__mark[data-status='info'] {
      background: var(--phx-info);
    }
    :host ::ng-deep .card:not(.card_open) .card__head:has(.card-state) {
      flex-wrap: wrap;
      row-gap: 0;
    }
    :host ::ng-deep .card:not(.card_open) .card__aside:has(> .card-state) {
      flex-basis: 100%;
      order: 1;
      padding-bottom: 8px;
    }
    :host
      ::ng-deep
      .card:not(.card_open)
      .card__head:has(> .card__check)
      .card__aside:has(> .card-state) {
      padding-inline-start: 31px;
    }
    :host ::ng-deep .card_open .card-state {
      display: none;
    }
    .linked-state {
      display: inline-flex;
      gap: 8px;
      align-items: center;
      min-width: 0;
    }
    .remote {
      min-width: 0;
      overflow: hidden;
      font: var(--phx-text-14);
      color: var(--phx-ink);
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .dressed {
      display: flex;
      gap: ${CELL_ICON_GAP}px;
      align-items: center;
      min-width: 0;
    }
    .dressed_beside {
      flex: 1;
    }
    .dressed__stack {
      display: flex;
      flex: 1;
      flex-direction: column;
      align-items: flex-start;
      min-width: 0;
    }
    .dressed__stack_under {
      padding-block: 6px;
    }
    .dressed__stack > * {
      max-width: 100%;
    }
    .dressed__line {
      display: flex;
      flex-wrap: wrap;
      gap: 4px ${CELL_ICON_GAP}px;
      align-items: center;
      align-self: stretch;
    }
    .dressed__name {
      display: flex;
      flex: 1 1 auto;
      min-width: 0;
    }
    .dressed__name > * {
      max-width: 100%;
    }
    .dressed__stack_under .dressed__name > .wrapped {
      margin: 0;
    }
    :host ::ng-deep .card__primary .dressed__stack_under .dressed__name > .link,
    :host ::ng-deep .card__primary .dressed__stack_under .dressed__name > .plain {
      padding-block: 0;
    }
    .beside-cell {
      display: flex;
      min-width: 0;
      max-width: 100%;
    }
    .under {
      display: -webkit-box;
      overflow: hidden;
      font: var(--phx-text-13);
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
      -webkit-line-clamp: 2;
      line-clamp: 2;
      -webkit-box-orient: vertical;
    }
    .under_apart {
      margin-top: 4px;
    }
    :host ::ng-deep .card_open .under {
      display: none;
    }
    .dressed_nested {
      padding-inline-start: ${CELL_NEST_INDENT}px;
    }
    :host ::ng-deep .card__primary .dressed_nested {
      padding-inline-start: ${CARD_NEST_INDENT}px;
    }
    .dressed_parent .plain,
    .dressed_parent .wrapped,
    .dressed_parent .link {
      font-weight: 600;
    }
    .dressed_nested .plain,
    .dressed_nested .wrapped,
    .dressed_nested .link {
      font-weight: 400;
    }
    .beside {
      flex: 0 1 auto;
      min-width: 0;
      max-width: 100%;
      padding: 0 8px;
      font: var(--phx-text-14-single);
      line-height: 22px;
      color: var(--phx-ink-muted);
      overflow-wrap: anywhere;
      background-color: var(--phx-tonal-hover);
      border-radius: var(--phx-radius-small);
    }
    .tag_beside {
      flex: none;
      max-width: 50%;
    }
    .beside[data-tone='warning'] {
      color: var(--phx-ink);
      background-color: var(--phx-warning-soft-strong);
    }
    .beside[data-tone='danger'] {
      color: var(--phx-ink);
      background-color: var(--phx-danger-soft-strong);
    }
    .beside[data-tone='info'] {
      color: var(--phx-ink);
      background-color: var(--phx-info-soft-strong);
    }
    .empty {
      overflow: hidden;
      font: var(--phx-text-14);
      color: var(--phx-ink-muted);
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .total,
    .selected-of {
      display: inline-flex;
      align-items: center;
      height: var(--phx-control-height-compact);
      padding: 4px 6px;
      font: var(--phx-text-14-single);
      color: var(--phx-ink);
      background-color: var(--phx-tonal-hover);
      border-radius: var(--phx-radius-small);
    }
  `,
  host: {
    '[style]': 'tagTokens',
    '[attr.data-list]': 'descriptor().name',
    '[attr.data-compact]': 'compact()',
    '(auxclick)': 'onAuxClick($event)',
    '(mousedown)': 'onMouseDown($event)',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelListComponent {
  protected readonly tagTokens = tagTokensCss();
  protected readonly scrollStep = SCROLL_STEP;
  protected readonly scrollLimit = SCROLL_LIMIT;
  readonly descriptor = input.required<Descriptor>();
  readonly params = input<Record<string, unknown>>({});
  readonly compact = input<number | null>(null);
  readonly compactFilters = input<readonly Filter[]>([]);
  readonly compactShow = input<readonly string[]>([]);
  readonly compactOpen = input<string | null>(null);
  readonly compactDot = input(false, { transform: booleanAttribute });
  readonly compactData = input<CompactData | null>(null);
  readonly picking = input(false, { transform: booleanAttribute });
  readonly blockedActions = input<readonly string[]>([]);
  readonly rowItems = input<readonly KeelRowItem[]>([]);
  protected readonly ownCells = contentChildren(KeelListCellDirective);
  protected readonly ownEmpty = contentChild(KeelListEmptyDirective);

  readonly picked = output<string>();
  readonly compactFailure = output<CallError | null>();
  readonly compactStale = output<void>();

  protected readonly depth = inject(KEEL_SCREEN_DEPTH, { optional: true }) ?? -1;
  protected readonly workspace = inject(KEEL_WORKSPACE, { optional: true });
  private readonly root = this.depth === 0;
  private listTab: string | null = null;
  private listSavedAs: string | null = null;
  private shownList: string | null = null;
  private pendingPage: number | null = null;
  private readonly client = inject(KeelClient);
  private readonly boot = inject(KeelBoot);
  private readonly i18n = inject(KeelI18n);
  private readonly dates = inject(KeelDates);
  private readonly descriptors = inject(KeelDescriptors);
  private readonly events = inject(KeelEvents);
  private readonly followed = inject(KeelFollowedActions);
  private readonly runner = inject(KeelActionRunner);
  private readonly navigation = inject(KeelNavigation);
  private readonly locations = inject(Location);
  private readonly document = inject(DOCUMENT);
  private readonly aside = inject(KeelAside, { optional: true });
  private readonly toasts = inject(PhxToastService);
  private readonly modals = inject(PhxModalService);
  private readonly injector = inject(Injector);
  private readonly exports = inject(KeelExports);
  private readonly orders = inject(KeelColumnOrders);
  protected readonly labels = inject(PHX_LABELS);
  private readonly remotes = signal<ReadonlyMap<string, RemoteOptions>>(new Map());
  private readonly resolvers = signal<ReadonlyMap<string, RemoteLabels>>(new Map());
  private readonly refreshes = new Subject<void>();
  private readonly known = new Map<RowKey, Row>();
  private readonly shownRows = signal<readonly Row[]>([]);
  readonly rowsShown = computed(() => this.shownRows().length);
  private readonly shownPage = signal(1);
  private readonly arrivals = new Subject<number>();
  private readonly prefSaves = new Subject<PrefSave>();
  private scrolledTo: string | null = null;
  private readonly detail = computed<Link | null>(() => {
    const ui = this.descriptor().ui;
    if (this.aside === null || this.compact() !== null || this.picking()) {
      return null;
    }
    return (ui?.layout ?? null) === null ? (ui?.detail ?? null) : null;
  });
  private readonly placed = computed(() => this.detail() !== null);
  private readonly asideRows: KeelAsideRows = {
    beside: (row, step) => this.rowBeside(row, step),
    has: (row, step) => this.hasRowBeside(row, step),
    target: (row) => this.detailTarget(this.rowOf(row)),
    focus: (row) => this.focusRow(row),
  };
  readonly tableGone = computed(() => this.notice() !== null && this.shownRows().length === 0);
  readonly pinnedKey = signal<string | null>(null);
  private readonly pinnedPopup = viewChild<PhxDropdownComponent>('pinnedPopup');
  private readonly judgedRows = signal<readonly Row[]>([]);
  private readonly askedFor = signal<ReadonlySet<string>>(new Set());
  private readonly table = viewChild(PhxDataTableComponent);
  private readonly searchbar = viewChild(PhxSearchbarComponent);
  private readonly breakpoints = inject(BreakpointObserver);
  private readonly host = inject<ElementRef<HTMLElement>>(ElementRef);
  private readonly destroyRef = inject(DestroyRef);

  readonly selection = signal<Set<RowKey>>(new Set());
  protected readonly density = inject(KeelTableDensity);
  protected readonly densityLabel = computed(() => this.i18n.t(ROW_HEIGHT_KEY));
  private anchorKey: RowKey | null = null;
  private selectedByClick: RowKey | null = null;
  private readonly selectsByClick = computed(
    () =>
      this.compact() === null &&
      !this.picking() &&
      !this.placed() &&
      !this.narrow() &&
      this.selectable(),
  );
  private readonly reloadsByPerson = merge(
    this.refreshes,
    this.root ? (this.workspace?.refreshes ?? EMPTY) : EMPTY,
  );
  readonly reload = merge(
    this.reloadsByPerson,
    invalidations(this.events.dataInvalidate$, () => this.descriptor().ui?.invalidate_on ?? []),
    this.followed.ended$.pipe(filter((func) => concerns(this.descriptor(), func))),
  );

  readonly key = computed(() => keyOf(this.descriptor()));
  readonly title = computed(() => {
    const descriptor = this.descriptor();
    return descriptor.ui ? this.i18n.t(descriptor.ui.title) : descriptor.name;
  });
  readonly heading = computed(() => this.fetch().heading() ?? this.title());
  protected readonly path = keelPagePath(
    () => this.descriptor().name,
    () => this.title(),
  );
  protected readonly rowCount = computed(() => {
    const table = this.table();
    if (!table || table.loading() || table.failedState() || table.updateFailed()) {
      return null;
    }
    const total = table.total();
    return total > 0 ? numberFormatter(this.dates.locale()).format(total) : null;
  });
  readonly leading = computed<PhxPageHeaderLeading>(() =>
    this.root && this.workspace !== null && this.workspace.canLeave() ? 'back' : null,
  );
  readonly noteLines = computed(() => this.fetch().notes());
  readonly notice = computed(() => this.fetch().notice());
  protected readonly actionIds = computed(() =>
    actionsOf(this.descriptor())
      .filter((action) => !this.unresolved(action))
      .map((action) => action.id),
  );
  readonly emptyNotes = computed(
    () => this.fetch().total() === 0 && this.noteLines().length > 0 && this.notice() === null,
  );
  readonly emptyText = computed(() => (this.emptyNotes() ? this.noteLines().join('\n') : null));
  readonly footerLine = computed(() => (this.fetch().total() === 0 ? null : this.fetch().footer()));
  readonly scope = computed(() => scopeOf(this.params()));
  private readonly listName = computed(() => {
    const func = this.descriptor().name;
    return this.workspace?.listName?.(func, this.params()) ?? func;
  });
  readonly search = computed(() => searchOf(this.params()));
  readonly tableSearch = linkedSignal(() => this.search());
  readonly tableSort = signal<PhxSort | null>(null);
  readonly tableFilters = signal<PhxColumnFilter[]>([]);
  protected readonly loadFailed = signal(false);
  private failing = false;
  readonly order = signal<string[] | null>(null);
  readonly hiddenColumns = signal<string[] | null>(null);
  readonly widths = signal<Record<string, number>>({});
  readonly width = signal(0);
  readonly narrow = toSignal(
    this.breakpoints.observe(MOBILE_QUERY).pipe(map((state) => state.matches)),
    { initialValue: false },
  );
  private readonly pageColumns = computed(() =>
    this.compact() === null ? this.fetch().columns() : null,
  );
  private readonly pageKeys = computed(
    () => new Set((this.pageColumns()?.items ?? []).map(({ key }) => key)),
  );
  private readonly pageChoice = linkedSignal<PageColumns | null, PageChoice>({
    source: () => this.pageColumns(),
    computation: () => ({ hidden: null, placements: null }),
  });
  private readonly declaredKeys = computed(() =>
    (this.descriptor().ui?.columns ?? []).map(({ key }) => key),
  );
  readonly shownOrder = computed(
    () => {
      const page = this.pageColumns();
      const order = this.order();
      const placements = this.pageChoice().placements;
      if (page === null || (order === null && placements === null)) {
        return order;
      }
      return woven(order ?? this.declaredKeys(), placements ?? declaredPlacements(page));
    },
    { equal: sameKeys },
  );
  readonly blankColumns = computed<string[]>(
    () => {
      const rows =
        this.compact() === null ? this.judgedRows() : this.firstRowsOf(this.compactRows());
      const used = new Set(this.tableFilters().map((filter) => filter.key));
      const sorted = this.tableSort()?.key;
      const asked = this.askedFor();
      return blankColumnsOf(this.descriptor(), rows).filter(
        (key) => key !== sorted && !used.has(key) && !asked.has(key),
      );
    },
    { equal: sameKeys },
  );
  private readonly serviceWidth = computed(
    () =>
      (this.selectable() ? SELECT_WIDTH : 0) +
      (this.compact() === null
        ? TABLE_ACTIONS_WIDTH
        : this.compactAction() === null
          ? ACTIONS_WIDTH
          : COMPACT_ACTION_WIDTH),
  );
  readonly fitHidden = computed(
    () => {
      if (this.narrow()) {
        return null;
      }
      const kept = new Set<string>();
      const sort = this.tableSort();
      if (sort !== null) {
        kept.add(sort.key);
      }
      for (const filter of this.tableFilters()) {
        kept.add(filter.key);
      }
      const blank = this.blankColumns();
      const off = (this.pageColumns()?.items ?? [])
        .filter((item) => item.hidden)
        .map(({ key }) => key);
      const taking = this.columns().filter(
        (column) => !blank.includes(column.key) && !off.includes(column.key),
      );
      return hiddenToFit(taking, this.shownOrder(), this.width(), this.serviceWidth(), kept);
    },
    { equal: sameKeys },
  );
  private readonly chosenHidden = computed(
    () =>
      this.hiddenColumns() ?? (this.picking() ? hiddenInMaster(this.columns()) : this.fitHidden()),
    { equal: sameKeys },
  );
  readonly shownHidden = computed(
    () =>
      hiddenWithPage(
        alsoHidden(this.chosenHidden(), this.blankColumns()),
        this.pageColumns(),
        this.pageChoice().hidden,
      ),
    { equal: sameKeys },
  );
  readonly exporting = signal(false);
  readonly fetch = computed<KeelListFetch<Row>>(() =>
    listFetch<Row>(this.descriptor().name, this.scope(), this.client),
  );
  private readonly handed = computed(() => (this.compact() === null ? null : this.compactData()));
  private readonly selfServed = computed(() => this.handed() === null);
  private readonly fetchedLimit = computed(() => (this.selfServed() ? this.compact() : null));
  private readonly lookedUp = computed(() => (this.selfServed() ? this.descriptor() : null));
  private readonly fetchedRows = toSignal(
    combineLatest([
      toObservable(this.fetch),
      toObservable(this.fetchedLimit),
      toObservable(this.compactFilters),
    ]).pipe(
      switchMap(([fetch, limit, filters]) =>
        limit === null
          ? of(COMPACT_LOADING)
          : this.reload.pipe(
              startWith(null),
              switchMap(() => this.firstRows(fetch, limit, filters)),
              startWith(COMPACT_LOADING),
            ),
      ),
    ),
    { initialValue: COMPACT_LOADING },
  );
  readonly compactRows = computed<CompactRows>(() => {
    const data = this.handed();
    return data === null
      ? this.fetchedRows()
      : {
          phase: 'loaded',
          rows: data.page.data as Row[],
          total: data.page.total,
          notice: data.page.notice ?? null,
        };
  });
  readonly compactNotice = computed(() => {
    const state = this.compactRows();
    return state.phase === 'loaded' ? state.notice : null;
  });
  readonly exportable = toSignal(
    toObservable(this.lookedUp).pipe(
      switchMap((descriptor) =>
        descriptor !== null &&
        toolbarActionsOf(descriptor).some((action) => action.role === 'export')
          ? from(this.descriptors.list()).pipe(
              map((index) => index.some((entry) => entry.name === EXPORT_FUNCTION)),
              catchError(() => of(false)),
            )
          : of(false),
      ),
    ),
    { initialValue: false },
  );
  readonly multiForm = toSignal(
    toObservable(this.lookedUp).pipe(
      switchMap((descriptor) => {
        const screen = descriptor === null ? null : (editActionOf(descriptor)?.screen ?? null);
        return screen === null
          ? of<Descriptor | null>(null)
          : from(this.descriptors.get(screen)).pipe(
              map((form) => (isMultiForm(form) ? form : null)),
              catchError(() => of<Descriptor | null>(null)),
            );
      }),
    ),
    { initialValue: null },
  );
  private readonly answers = computed<LabelAnswers>(() => {
    const data = this.handed();
    return data === null
      ? new Map([...this.resolvers()].map(([func, resolver]) => [func, resolver.labels()] as const))
      : answersOf(data.labels);
  });
  readonly columnScope = computed<ColumnScope>(() => {
    const remotes = this.remotes();
    const answers = this.answers();
    return {
      messages: this.i18n.messages(),
      zone: this.dates.zone(),
      locale: this.dates.locale(),
      choices: (func) => remotes.get(func)?.choices() ?? null,
      remote: (func) => remotes.get(func) ?? null,
      label: (func, value) => answers.get(func)?.get(value) ?? null,
      dense: this.compact() !== null,
      narrow: this.narrow(),
      params: this.scope(),
    };
  });
  readonly needs = computed(
    () =>
      needsOf(
        this.descriptor(),
        this.columnScope(),
        this.compact() === null ? this.shownRows() : this.firstRowsOf(this.compactRows()),
      ),
    { equal: sameNeeds },
  );
  private readonly allColumns = computed<PhxColumn<Row>[]>(() => {
    const descriptor = this.descriptor();
    const scope = { ...this.columnScope(), needs: this.needs() };
    const declared = columnsOf(descriptor, scope);
    const page = this.pageColumns();
    return page === null
      ? declared
      : withPageColumns(
          declared,
          page.items.map((item) => pageColumnOf(descriptor, item, scope)),
          page.before ?? null,
        );
  });
  private readonly pickedColumns = computed<PhxColumn<Row>[]>(() => {
    const all = this.allColumns();
    const shown = this.compactShow();
    if (this.compact() === null || shown.length === 0) {
      return all;
    }
    return shown.flatMap((key) => all.find((column) => column.key === key) ?? []);
  });
  private readonly texts = linkedSignal<MeasuredTexts, CellTexts>({
    source: () => {
      const columns = this.pickedColumns();
      const descriptor = this.descriptor();
      const wire = [...(descriptor.ui?.columns ?? []), ...(this.pageColumns()?.items ?? [])];
      const own = new Map(this.ownCells().map((cell) => [cell.key(), cell.keelListCellText()]));
      return {
        held: JSON.stringify([descriptor.name, columns.map(({ key, label }) => [key, label])]),
        seen: textsOf(
          columns,
          wire,
          this.shownRows(),
          { messages: this.i18n.messages(), locale: this.dates.locale() },
          own,
        ),
      };
    },
    computation: ({ held, seen }, previous) =>
      previous?.source.held === held ? grownTexts(previous.value, seen) : seen,
  });
  readonly columns = computed<PhxColumn<Row>[]>(() => {
    const picked = this.pickedColumns();
    if (this.compact() === null) {
      return sizedColumns(picked, this.texts(), this.pageKeys());
    }
    return this.compactShow().length > 0 && this.compactDot() ? withDot(picked) : picked;
  });
  readonly compactTable = computed<CompactColumn[]>(() => {
    const scope = this.columnScope();
    const blank = this.blankColumns();
    const filled = this.pickedColumns().filter((column) => !blank.includes(column.key));
    return compactColumnsOf(filled, this.descriptor(), scope);
  });
  protected readonly iconSize = CELL_ICON_SIZE;
  private readonly besideColumns = computed(() =>
    (this.descriptor().ui?.columns ?? []).filter(
      (column) => (column.type === 'status' || column.type === 'tag') && column.beside === true,
    ),
  );
  private readonly underColumns = computed(() =>
    (this.descriptor().ui?.columns ?? []).filter(
      (column) => column.type === 'text' && column.under === true,
    ),
  );
  readonly besideKey = computed(() => {
    const primary = this.primaryColumn();
    const extra = this.besideColumns().length > 0 || this.underColumns().length > 0;
    const tagged = this.narrow() && this.compact() === null && extra;
    return tagged && primary !== null && (primary.type === 'text' || primary.type === 'link')
      ? primary.key
      : null;
  });
  readonly dressedColumns = computed(() =>
    (this.descriptor().ui?.columns ?? []).filter((column) => this.dresses(column)),
  );
  readonly remoteKeys = computed(() =>
    remoteColumnsOf(this.descriptor())
      .filter((column) => !this.dresses(column))
      .map((column) => column.key),
  );
  readonly tagKeys = computed(() =>
    (this.descriptor().ui?.columns ?? [])
      .filter((column) => column.type === 'tag')
      .map((column) => column.key),
  );
  readonly bytesKeys = computed(() =>
    (this.descriptor().ui?.columns ?? [])
      .filter((column) => column.type === 'bytes')
      .map((column) => column.key),
  );
  readonly linkedKeys = computed(() =>
    (this.descriptor().ui?.columns ?? [])
      .filter(
        (column) =>
          column.type !== 'status' &&
          (column.type === 'link' || mayBePlain(column)) &&
          !this.dresses(column),
      )
      .map((column) => column.key),
  );
  readonly linkedStateKeys = computed(() =>
    (this.descriptor().ui?.columns ?? [])
      .filter(
        (column) => column.type === 'status' && hasAlternatives(column) && !this.dresses(column),
      )
      .map((column) => column.key),
  );
  readonly wrappedKeys = computed(() =>
    (this.descriptor().ui?.columns ?? [])
      .filter((column) => wrapsOf(column) && !this.dresses(column))
      .map((column) => column.key),
  );
  readonly relativeColumns = computed(() =>
    (this.descriptor().ui?.columns ?? []).filter(
      (column) => isRelative(column) && !hasAlternatives(column),
    ),
  );
  private readonly ageShown = computed(() => {
    const hidden = this.shownHidden() ?? [];
    return (
      this.compact() === null &&
      !this.tableGone() &&
      this.relativeColumns().some((column) => !hidden.includes(column.key))
    );
  });
  private readonly now = relativeClock(this.ageShown);
  private readonly momentFormat = computed(() =>
    dateFormatter(this.dates.locale(), {
      ...MOMENT_FORMAT,
      timeZone: usableZone(this.dates.zone()),
    }),
  );
  private readonly worded = computed(() => {
    const answers = this.answers();
    return namedColumns(this.columns(), this.tableFilters(), (key, value) => {
      const column = this.columnOf(key);
      const func = column === null ? null : remoteOf(column);
      return func === null ? null : (answers.get(func)?.get(value) ?? null);
    });
  });
  readonly pills = computed<PinnedPill[]>(() =>
    pillsOf(
      this.descriptor().ui?.columns ?? [],
      this.worded(),
      this.tableFilters(),
      this.i18n.messages(),
      this.scope(),
    ),
  );
  readonly pinnedColumn = computed(() => {
    const key = this.pinnedKey();
    return this.columns().find((column) => column.key === key) ?? null;
  });
  readonly chips = computed<PhxFilterChip[]>(() => {
    const pinned = new Set(this.pills().map((pill) => pill.key));
    const loose = this.tableFilters().filter((filter) => !pinned.has(filter.key));
    return chipsOf(this.worded(), loose, CHIP_OPTIONS);
  });
  readonly totals = computed<ColumnTotal[]>(() =>
    totalsOf(this.descriptor(), this.fetch().totals(), {
      messages: this.i18n.messages(),
      locale: this.dates.locale(),
    }),
  );
  readonly readonlyToggles = computed<ReadonlyToggle[]>(() =>
    this.columns()
      .filter((column) => column.type === 'toggle' && this.editOf(column.key) === null)
      .map((column) => ({ key: column.key, label: column.label })),
  );
  readonly searchable = computed(() => (this.descriptor().ui?.search ?? []).length > 0);
  readonly scrolls = computed(
    () => this.descriptor().ui?.paging === 'scroll' && this.compact() === null && !this.picking(),
  );
  readonly truncatedLine = computed(() => {
    const total = this.fetch().total();
    const shown = this.shownRows().length;
    return this.scrolls() && total !== null && shown >= SCROLL_LIMIT && shown < total
      ? this.i18n.t(TRUNCATED_KEY, { shown, total })
      : null;
  });
  readonly selectedOfLine = computed(() => {
    const total = this.fetch().total();
    const count = this.selection().size;
    return this.scrolls() && total !== null && count > 0 && this.shownRows().length < total
      ? this.i18n.t(SELECTED_OF_KEY, { count, total })
      : null;
  });
  readonly toolbar = computed(() =>
    toolbarActionsOf(this.descriptor()).filter(
      (action) => action.role !== 'export' || this.exportable(),
    ),
  );
  readonly multiEdit = computed(() =>
    this.multiForm() === null ? null : editActionOf(this.descriptor()),
  );
  readonly exportAction = computed(
    () => this.toolbar().find((action) => action.role === 'export') ?? null,
  );
  readonly menuItems = computed<PhxPageHeaderMenuItem[]>(() => {
    const action = this.exportAction();
    const formats =
      action === null
        ? []
        : formatsOf(action).map((format) => ({
            id: format,
            label: this.formatLabel(format),
            disabled: this.exporting(),
          }));
    return [
      ...formats,
      { id: REFRESH_ITEM, label: this.i18n.t(REFRESH_KEY) },
      { id: COPY_LINK_ITEM, label: this.i18n.t(COPY_LINK_KEY) },
    ];
  });
  readonly newActions = computed(() => this.toolbar().filter((action) => action.role === 'new'));
  readonly selectionActions = computed(() =>
    selectionActionsOf(this.descriptor(), this.multiEdit()),
  );
  protected readonly selectionButtons = computed<SelectionButton[]>(() => {
    this.shownRows();
    const alike = new Map<string, Action[]>();
    for (const action of this.selectionActions()) {
      const key = labelKeyOf(this.descriptor(), action);
      alike.set(key, [...(alike.get(key) ?? []), action]);
    }
    return [...alike].map(([key, actions]) => ({
      key,
      action: actions.find((action) => this.selectionEnabled(action)) ?? actions[0],
    }));
  });
  readonly otherActions = computed(() => {
    const selection = this.selectionActions();
    return this.toolbar().filter(
      (action) => action.role !== 'new' && action.role !== 'export' && !selection.includes(action),
    );
  });
  readonly hasPill = computed(
    () =>
      this.newActions().length + this.selectionActions().length + this.otherActions().length > 0,
  );
  readonly selectable = computed(
    () =>
      this.selectionActions().length > 0 ||
      this.otherActions().some((action) => this.takesSelected(action)),
  );
  private readonly countFunctions = computed(
    () => [...new Set(this.toolbar().flatMap((action) => action.count_from ?? []))],
    { equal: sameKeys },
  );
  private readonly counts = toSignal(
    combineLatest([toObservable(this.countFunctions), toObservable(this.compact)]).pipe(
      switchMap(([funcs, compact]) =>
        funcs.length === 0 || compact !== null
          ? of(NO_COUNTS)
          : this.reload.pipe(
              startWith(null),
              switchMap(() => countsOf(this.client, funcs)),
            ),
      ),
    ),
    { initialValue: NO_COUNTS },
  );
  readonly sortFields = computed<PhxSortField[]>(() =>
    this.columns()
      .filter((column) => column.sortable === true)
      .map((column) => ({ key: column.key, label: column.label })),
  );
  readonly sortList = computed<PhxSort[]>(() => {
    const sort = this.tableSort();
    return sort === null ? [] : [sort];
  });
  readonly rowActions = computed<PhxRowAction<Row>[]>(() => {
    const scope = this.rowScope();
    const offered = rowActionsOf(this.descriptor()).map((action): PhxRowAction<Row> => ({
      id: action.id,
      label: this.labelOf(action),
      appearance: action.role === 'delete' ? 'danger' : 'default',
      hidden: (row: Row) =>
        this.unresolved(action) ||
        isHidden(action, row, scope) ||
        (action.row_only !== true && this.fixedRow(row)),
    }));
    return withRowItems(offered, this.rowItems());
  });
  private readonly hidesActions = computed(() =>
    rowActionsOf(this.descriptor()).some((action) => (action.hidden_if ?? null) !== null),
  );
  private readonly actionCell = viewChild<TemplateRef<PhxCellContext<Row>>>('actionCell');
  private readonly cardState = viewChild<TemplateRef<PhxCellContext<Row>>>('cardState');
  private readonly stateColumn = computed(() =>
    stateColumnOf(this.descriptor(), this.columns(), this.shownHidden()),
  );
  readonly cardStateKey = computed(() => {
    const key = this.stateColumn()?.key;
    return key !== undefined && this.linkedStateKeys().includes(key) ? key : null;
  });
  readonly tableColumns = computed<PhxColumn<Row>[]>(() => {
    const columns = roomyColumns(
      this.columns(),
      this.shownHidden() ?? [],
      this.texts(),
      this.widths(),
      this.width() - this.serviceWidth(),
    );
    const state = this.stateColumn();
    const template = this.cardState();
    if (!this.narrow() || state === null || template === undefined) {
      return columns;
    }
    return [...columns, { key: CARD_STATE_KEY, label: state.label, type: 'toggle', template }];
  });
  readonly tableOrder = computed(() => {
    const order = this.shownOrder();
    return order !== null && this.narrow() ? [...order, CARD_STATE_KEY] : order;
  });
  readonly compactAction = computed<PhxRowAction<Row> | null>(() => {
    if (this.compact() === null || this.narrow()) {
      return null;
    }
    const open = this.compactOpen();
    const actions = this.rowActions();
    if (open !== null) {
      return actions.find((action) => action.id === open) ?? null;
    }
    return actions.length === 1 ? (actions[0] ?? null) : null;
  });
  readonly compactColumns = computed<PhxColumn<Row>[]>(() => {
    const columns = this.columns();
    const template = this.actionCell();
    const action = this.compactAction();
    if (action === null || template === undefined) {
      return columns;
    }
    return [
      ...columns,
      {
        key: COMPACT_ACTION_KEY,
        label: action.label,
        type: 'text',
        width: COMPACT_ACTION_WIDTH,
        minWidth: COMPACT_ACTION_WIDTH,
        align: 'end',
        template,
      },
    ];
  });
  readonly compactButton = computed<PhxRowAction<Row> | null>(() => {
    if (this.compact() === null) {
      return null;
    }
    const open = this.compactOpen();
    const actions = this.rowActions();
    if (open !== null) {
      return actions.find((action) => action.id === open) ?? null;
    }
    return actions.length === 1 ? (actions[0] ?? null) : null;
  });
  readonly compactLoaded = computed(() => {
    const state = this.compactRows();
    return state.phase === 'loaded' && state.rows.length > 0;
  });
  protected readonly tagSlotOf = (key: string, value: unknown): number => this.tagSlot(key, value);
  protected readonly parts = partsOf;
  protected readonly longWord = LONG_WORD_LENGTH;

  protected stateOfCell(value: unknown): PhxStatusValue {
    return value as PhxStatusValue;
  }

  protected cardStateOf(row: Row): PhxStatusValue | null {
    return stateOf(this.stateColumn(), row);
  }
  readonly defaultAction = computed(() => defaultActionOf(this.descriptor()));
  readonly primaryColumn = computed(
    () => (this.descriptor().ui?.columns ?? []).find((column) => column.primary) ?? null,
  );
  private readonly hasNestedRows = computed(() => {
    const column = this.primaryColumn();
    return column !== null && this.shownRows().some((row) => isNested(column, row));
  });
  readonly opensPrimary = computed(() => {
    const column = this.primaryColumn();
    return column !== null && ((column.to ?? null) !== null || hasAlternatives(column));
  });
  readonly clickable = computed(
    () => this.picking() || this.placed() || this.defaultAction() !== null || this.opensPrimary(),
  );
  readonly emptyAction = computed(() => emptyActionOf(this.descriptor()));
  readonly emptyTitle = computed(() => {
    const empty = this.descriptor().ui?.empty ?? null;
    return empty === null ? null : this.i18n.t(empty.title);
  });
  readonly panelActions = computed(() => [
    ...this.newActions(),
    ...this.selectionActions(),
    ...this.otherActions(),
  ]);
  readonly emptyButton = computed(() => {
    const action = this.emptyAction();
    return action !== null && !this.panelActions().some((entry) => entry.id === action.id)
      ? action
      : null;
  });
  readonly bareEmptyShown = computed(
    () => this.tableSearch() === '' && this.tableFilters().length === 0,
  );

  private readonly rowScope = computed<RowScope>(() => {
    const principal = this.boot.principal();
    return {
      principal: principal === null ? null : { level: principal.level },
      params: this.scope(),
    };
  });
  private readonly hrefs = computed(() => {
    this.descriptor();
    this.params();
    this.rowScope();
    return new WeakMap<Row, Map<string, string | null>>();
  });

  constructor() {
    afterNextRender(() => {
      if (typeof ResizeObserver === 'undefined') {
        return;
      }
      const observer = new ResizeObserver((entries) => {
        const last = entries.at(-1);
        if (last !== undefined) {
          this.width.set(Math.floor(last.contentRect.width));
        }
      });
      observer.observe(this.host.nativeElement);
      this.destroyRef.onDestroy(() => observer.disconnect());
      if (typeof MutationObserver === 'undefined') {
        return;
      }
      const mutations = new MutationObserver(() => {
        this.markFixed();
        this.markBeside();
      });
      mutations.observe(this.host.nativeElement, { childList: true, subtree: true });
      this.destroyRef.onDestroy(() => mutations.disconnect());
    });
    this.reload.pipe(takeUntilDestroyed()).subscribe(() => {
      if (!this.selfServed()) {
        this.compactStale.emit();
      }
    });
    this.reloadsByPerson.pipe(takeUntilDestroyed()).subscribe(() => {
      for (const remote of this.remotes().values()) {
        remote.ensure();
      }
    });
    effect(() => {
      const chosen = this.tableFilters().flatMap(({ key, value }) =>
        [value].flat().map((item) => ({ [key]: item })),
      );
      this.resolvers();
      untracked(() => this.wantLabels(chosen));
    });
    effect((onCleanup) => {
      const descriptor = this.descriptor();
      const scope = this.scope();
      const opened = this.selfServed()
        ? untracked(() => this.openRemotes(descriptor, scope))
        : new Map<string, RemoteOptions>();
      this.remotes.set(opened);
      onCleanup(() => {
        for (const remote of opened.values()) {
          remote.destroy();
        }
      });
    });
    effect((onCleanup) => {
      const descriptor = this.descriptor();
      const scope = this.scope();
      const opened = this.selfServed()
        ? untracked(() => this.openResolvers(descriptor, scope))
        : new Map<string, RemoteLabels>();
      this.resolvers.set(opened);
      onCleanup(() => {
        for (const resolver of opened.values()) {
          resolver.destroy();
        }
      });
    });
    effect(() => {
      const state = this.compactRows();
      untracked(() => {
        if (this.compact() !== null && state.phase !== 'loading') {
          this.compactFailure.emit(state.phase === 'failed' ? state.error : null);
        }
      });
    });
    effect(() => {
      this.fetch();
      untracked(() => {
        this.known.clear();
        this.clearSelection();
        this.shownRows.set([]);
      });
    });
    effect(() => {
      const name = this.descriptor().name;
      const savedAs = this.listName();
      untracked(() => {
        const left = this.shownList !== null && this.shownList !== savedAs;
        this.shownList = savedAs;
        if (left) {
          this.leaveList();
        }
        this.tableSort.set(null);
        this.tableFilters.set([]);
        this.order.set(null);
        this.hiddenColumns.set(null);
        this.widths.set({});
        this.judgedRows.set([]);
        this.askedFor.set(new Set());
        this.restoreState(savedAs);
        if (left) {
          this.searchbar()?.writeValue(this.tableSearch());
        }
        if (this.selfServed()) {
          void this.loadPref(name);
        }
      });
    });
    afterRenderEffect(() => {
      this.shownRows();
      this.rowScope();
      this.columns();
      this.narrow();
      this.picking();
      untracked(() => this.markFixed());
    });
    effect((onCleanup) => {
      const aside = this.aside;
      if (aside !== null && this.placed()) {
        onCleanup(untracked(() => aside.attach(this.asideRows)));
      }
    });
    afterRenderEffect(() => {
      this.shownRows();
      this.params();
      this.narrow();
      if (this.placed()) {
        this.aside?.row();
        untracked(() => this.markBeside());
      }
    });
    this.destroyRef.onDestroy(() => this.arrivals.complete());
    this.prefSaves
      .pipe(
        groupBy((save) => save.name),
        mergeMap((saves) =>
          saves.pipe(
            switchMap((save) =>
              save.wait === 0 ? of(save) : timer(save.wait).pipe(map(() => save)),
            ),
          ),
        ),
      )
      .subscribe((save) => void this.orders.save(save.name, save.pref));
    this.destroyRef.onDestroy(() => this.prefSaves.complete());
    fromEvent<KeyboardEvent>(this.document, 'keydown')
      .pipe(takeUntilDestroyed())
      .subscribe((event) => this.onSearchShortcut(event));
    effect(() => {
      const bar = this.searchbar();
      const search = this.tableSearch();
      if (bar !== undefined && this.scrolls()) {
        untracked(() => bar.writeValue(search));
      }
    });
    effect(() => {
      const state: WorkspaceListState = {
        search: this.tableSearch(),
        sort: this.tableSort(),
        filters: this.tableFilters(),
        page: this.pendingPage ?? this.table()?.page() ?? 1,
      };
      untracked(() => this.keepState(state));
    });
  }

  protected readonly wraps = wrapsOf;

  protected linesOf(key: string): number | null {
    if (this.narrow()) {
      return null;
    }
    return this.primaryColumn()?.key === key ? 1 : 2;
  }

  protected emptyOf(key: string, value: unknown): string | null {
    const column = this.columnOf(key);
    return column === null || !isBlankCell(value)
      ? null
      : emptyWordOf(column, this.i18n.messages());
  }

  private dresses(column: Column): boolean {
    return column.key === this.besideKey() || (!isRelative(column) && isDressed(column));
  }

  protected ownCellOf(key: string): TemplateRef<KeelListCellContext> | null {
    return this.ownCells().find((cell) => cell.key() === key)?.template ?? null;
  }

  protected besideTagsOf(row: unknown): BesideTag[] {
    if (!isObject(row)) {
      return [];
    }
    const prefix = entityPrefix(this.descriptor().name);
    return this.besideColumns().flatMap((column): BesideTag[] => {
      const value = row[column.key];
      if (column.type === 'tag') {
        return isBlankCell(value)
          ? []
          : [{ key: column.key, label: tagTextOf(value), tone: null, value }];
      }
      const { status, label = '' } = statusOf(
        value,
        column.map ?? {},
        `${prefix}.${column.key}`,
        this.i18n.messages(),
      );
      return status === NO_STATUS || status === 'success'
        ? []
        : [{ key: column.key, label: ownWordOf(column, row as Row) ?? label, tone: status, value }];
    });
  }

  protected underOf(row: unknown): string {
    if (!isObject(row)) {
      return '';
    }
    return this.underColumns()
      .map((column) => {
        const shown = this.columns().find((entry) => entry.key === column.key);
        return this.textOfCell(column, shown?.value ? shown.value(row) : row[column.key]);
      })
      .filter((text) => text !== '')
      .join(' · ');
  }

  protected depthOf(column: Column, row: unknown): Depth | null {
    if (!nests(column) || !isObject(row)) {
      return null;
    }
    if (isNested(column, row)) {
      return 'nested';
    }
    return this.hasNestedRows() ? 'parent' : null;
  }

  protected iconOfCell(column: Column, row: unknown): string | null {
    return isObject(row) ? iconKindOf(column, row) : null;
  }

  protected textOfCell(column: Column, value: unknown): string {
    if (isBlankCell(value)) {
      return '';
    }
    const shown = this.columns().find((entry) => entry.key === column.key);
    if (shown?.type === 'date') {
      const date = new Date(String(value));
      return Number.isNaN(date.getTime())
        ? String(value)
        : dateFormatter(shown.locale, shown.dateFormat ?? {}).format(date);
    }
    return column.type === 'number' && typeof value === 'number'
      ? numberFormatter(this.dates.locale()).format(value)
      : String(value);
  }

  protected titleOfCell(column: Column, row: unknown, text: string): string | null {
    return remoteOf(column) === null ? text : this.rawOf(row, column.key);
  }

  protected momentOf(value: unknown): Moment | null {
    if (isBlankCell(value)) {
      return null;
    }
    const date = dateOf(value);
    if (date === null) {
      return { age: String(value), full: String(value) };
    }
    return {
      age: relativeText(this.now(), date.getTime(), this.dates.locale()),
      full: this.momentFormat().format(date),
    };
  }

  protected filterValueOf(key: string): string | string[] | null {
    return this.tableFilters().find((filter) => filter.key === key)?.value ?? null;
  }

  protected togglePinned(key: string, event: Event): void {
    const popup = this.pinnedPopup();
    const anchor = event.currentTarget;
    if (popup === undefined || !(anchor instanceof Element)) {
      return;
    }
    const open = this.pinnedKey();
    popup.hide();
    if (open === key) {
      return;
    }
    this.pinnedKey.set(key);
    popup.triggerAnchor.set(anchor);
    popup.show();
  }

  protected searchFilter(key: string, query: string): void {
    this.optionsOf(key)?.ensure(query);
  }

  protected loadFilter(key: string): void {
    this.optionsOf(key)?.loadMore();
  }

  private optionsOf(key: string): RemoteOptions | null {
    const filter = this.columnOf(key)?.filter ?? null;
    return filter !== null && 'remote' in filter
      ? (this.remotes().get(filter.remote) ?? null)
      : null;
  }

  protected choose(key: string, value: string | string[]): void {
    const rest = this.tableFilters().filter((filter) => filter.key !== key);
    this.applyFilters(value.length === 0 ? rest : [...rest, { key, value }]);
  }

  protected bytesOf(value: unknown): string {
    return bytesText(value, { messages: this.i18n.messages(), locale: this.dates.locale() });
  }

  protected formatLabel(format: ExportFormat): string {
    return this.i18n.t(formatKeyOf(format));
  }

  visibleColumns(): string[] {
    const fromPage = this.pageKeys();
    const declared = this.columns()
      .map((column) => column.key)
      .filter((key) => !fromPage.has(key));
    const order = this.order();
    return order === null ? declared : reordered(declared, order);
  }

  async export(action: Action, format: ExportFormat): Promise<void> {
    if (this.exporting()) {
      return;
    }
    this.exporting.set(true);
    try {
      await this.exports.run(
        {
          func: this.descriptor().name,
          query: exportQueryOf(
            { search: this.tableSearch(), sort: this.tableSort(), filters: this.tableFilters() },
            this.scope(),
          ),
          columns: this.visibleColumns(),
          format,
        },
        `${this.labelOf(action)}: ${this.title()}`,
      );
    } finally {
      this.exporting.set(false);
    }
  }

  protected reorder(order: string[] | null): void {
    const page = this.pageColumns();
    if (page === null || order === null) {
      this.pageChoice.update((choice) => ({ ...choice, placements: null }));
      this.keepOrder(order);
      return;
    }
    const fromPage = this.pageKeys();
    const hidden = this.shownHidden() ?? [];
    const declared = this.declaredKeys();
    const held = (this.order() ?? declared).filter(
      (key) => declared.includes(key) && !hidden.includes(key),
    );
    const own = order.filter((key) => !fromPage.has(key));
    this.pageChoice.update((choice) => ({
      ...choice,
      placements: movedPlacements(order, choice.placements ?? declaredPlacements(page)),
    }));
    if (!sameKeys(own, held)) {
      this.keepOrder(own);
    }
  }

  protected resizeColumns(widths: Record<string, number>): void {
    const held = this.ownWidths(this.widths());
    this.widths.set(widths);
    if (!sameNeeds(held, this.ownWidths(widths))) {
      this.savePref(WIDTH_SAVE_WAIT);
    }
  }

  private ownWidths(widths: Record<string, number>): Record<string, number> {
    const fromPage = this.pageKeys();
    return Object.fromEntries(Object.entries(widths).filter(([key]) => !fromPage.has(key)));
  }

  private savePref(wait = 0): void {
    const pref: ColumnPref = {
      order: this.order(),
      hidden: this.hiddenColumns(),
      widths: this.ownWidths(this.widths()),
    };
    this.prefSaves.next({ name: this.descriptor().name, pref, wait });
  }

  private keepOrder(order: string[] | null): void {
    const forgotten = order === null && Object.keys(this.widths()).length > 0;
    this.order.set(order);
    if (order === null) {
      this.widths.set({});
    }
    if (order !== null || forgotten) {
      this.savePref();
    }
  }

  protected hideColumns(shown: string[] | null): void {
    const fromPage = this.pageKeys();
    if (shown === null || fromPage.size === 0) {
      this.keepHidden(shown);
      return;
    }
    const own = shown.filter((key) => !fromPage.has(key));
    const held = (this.shownHidden() ?? []).filter((key) => !fromPage.has(key));
    this.pageChoice.update((choice) => ({
      ...choice,
      hidden: shown.filter((key) => fromPage.has(key)),
    }));
    if (!sameKeys(own, held)) {
      this.keepHidden(own);
    }
  }

  private keepHidden(shown: string[] | null): void {
    const hidden = this.ownChoice(shown);
    this.hiddenColumns.set(hidden);
    if (shown === null) {
      this.widths.set({});
    }
    this.savePref();
  }

  private ownChoice(shown: string[] | null): string[] | null {
    if (shown === null) {
      return null;
    }
    const blank = this.blankColumns();
    const chosen = this.chosenHidden() ?? [];
    const asked = blank.filter((key) => !shown.includes(key));
    if (asked.length > 0) {
      this.askedFor.update((held) => new Set([...held, ...asked]));
    }
    return shown.filter((key) => !blank.includes(key) || chosen.includes(key));
  }

  protected removeChip(chip: PhxFilterChip): void {
    this.applyFilters(this.tableFilters().filter((filter) => filter.key !== chip.key));
  }

  protected clearFilters(): void {
    this.applyFilters([]);
  }

  private applyFilters(filters: PhxColumnFilter[]): void {
    this.tableFilters.set(filters);
    const table = this.table();
    if (table !== undefined) {
      table.filters.set(filters);
      table.reset();
    }
  }

  private leaveList(): void {
    this.tableSearch.set(this.search());
    this.pendingPage = null;
    this.table()?.page.set(1);
  }

  private restoreState(savedAs: string): void {
    const tab = this.workspace?.activeId() ?? null;
    if (!this.root || tab === null || this.workspace === null) {
      return;
    }
    this.listTab = tab;
    this.listSavedAs = savedAs;
    if (Object.hasOwn(this.params(), 'search')) {
      return;
    }
    const saved = this.workspace.listState(tab, savedAs);
    if (saved === null) {
      return;
    }
    const sorted = new Set(this.sortFields().map((field) => field.key));
    const filtered = new Set(
      this.columns()
        .filter((column) => column.filterable === true)
        .map((column) => column.key),
    );
    this.tableSearch.set(saved.search);
    this.tableSort.set(saved.sort !== null && sorted.has(saved.sort.key) ? saved.sort : null);
    this.tableFilters.set(saved.filters.filter((chosen) => filtered.has(chosen.key)));
    this.pendingPage = !this.scrolls() && saved.page > 1 ? saved.page : null;
  }

  private keepState(state: WorkspaceListState): void {
    if (this.listTab !== null && this.listSavedAs !== null && this.workspace !== null) {
      this.workspace.saveListState(this.listTab, this.listSavedAs, state);
    }
  }

  private restorePage(): void {
    const table = this.table();
    if (this.pendingPage === null || table === undefined) {
      return;
    }
    const page = this.pendingPage;
    this.pendingPage = null;
    table.goTo(page);
  }

  private async loadPref(name: string): Promise<void> {
    const stored = await this.orders.load(name);
    if (this.descriptor().name === name) {
      this.order.set(stored.order);
      this.hiddenColumns.set(stored.hidden);
      this.widths.set(stored.widths);
    }
  }

  labelOf(action: Action): string {
    return this.i18n.t(labelKeyOf(this.descriptor(), action));
  }

  protected iconOf(action: Action): PhxIconName | null {
    return iconOf(action);
  }

  protected appearanceOf(action: Action): PhxButtonAppearance {
    return appearanceOf(action);
  }

  refresh(): void {
    this.refreshes.next();
  }

  protected runMenu(item: PhxPageHeaderMenuItem): void {
    if (item.id === REFRESH_ITEM) {
      this.refresh();
      return;
    }
    if (item.id === COPY_LINK_ITEM) {
      this.copyLink();
      return;
    }
    const action = this.exportAction();
    const format =
      action === null ? undefined : formatsOf(action).find((candidate) => candidate === item.id);
    if (action !== null && format !== undefined) {
      void this.export(action, format);
    }
  }

  private copyLink(): void {
    const link = new URL(location.href);
    if (link.searchParams.has(TAB_PARAM)) {
      link.searchParams.delete(TAB_PARAM);
    }
    void navigator.clipboard.writeText(link.href).then(
      () => this.toasts.success(this.i18n.t(LINK_COPIED_KEY)),
      () => this.toasts.danger(this.i18n.t(LINK_FAILED_KEY)),
    );
  }

  protected firstRowsOf(state: CompactRows): Row[] {
    return state.phase === 'loaded' ? state.rows : [];
  }

  private firstRows(
    fetch: KeelListFetch<Row>,
    limit: number,
    filters: readonly Filter[],
  ): Observable<CompactRows> {
    return fetch({
      page: 1,
      pageSize: limit,
      offset: 0,
      limit,
      search: '',
      sort: null,
      filters: filters.map(({ key, value }) => ({ key, value })),
    }).pipe(
      tap((page) => this.wantLabels(page.data)),
      map((page): CompactRows => ({
        phase: 'loaded',
        rows: page.data,
        total: page.total,
        notice: fetch.notice(),
      })),
      catchError((error: unknown) =>
        of<CompactRows>({
          phase: 'failed',
          error: error instanceof KeelCallError ? error.error : unreachable(error),
        }),
      ),
    );
  }

  clearSelection(): void {
    if (this.selection().size > 0) {
      this.selection.set(new Set());
    }
  }

  selectedRows(): Row[] {
    const rows: Row[] = [];
    for (const key of this.selection()) {
      const row = this.known.get(key);
      if (row !== undefined) {
        rows.push(row);
      }
    }
    return rows;
  }

  run(action: Action, rows: readonly Row[] = []): void {
    if (action.role === 'refresh') {
      this.refresh();
      return;
    }
    const screen = action.screen ?? null;
    if (screen !== null) {
      const params = screenParamsOf(this.descriptor(), action, this.params(), rows[0]);
      const fields = selectedFieldsOf(action);
      if (fields.length === 0) {
        const row = rows.length === 1 ? rows[0] : null;
        void this.navigation.screen(withFacts(this.i18n, { screen, params }, row));
      } else if (rows.length > 0) {
        const keys = idsOf(this.descriptor(), rows);
        void this.navigation.screen(selectionTarget(screen, params, fields, keys));
      }
      return;
    }
    if (action.function) {
      void this.runner
        .run({ descriptor: this.descriptor(), action, rows, screen: this.params() })
        .then((outcome) => {
          if (outcome?.ok) {
            this.clearSelection();
            this.refresh();
          }
        });
    }
  }

  protected runNoticed(id: string): void {
    const action = actionOf(this.descriptor(), id);
    if (action !== null) {
      this.run(action);
    }
  }

  protected runSelection(action: Action): void {
    if (action === this.multiEdit()) {
      void this.editSelected();
      return;
    }
    this.run(action, this.selectedRows());
  }

  protected unresolved(action: Action): boolean {
    return this.blockedActions().includes(action.id) || lacksScreenParams(action, this.params());
  }

  protected takesSelected(action: Action): boolean {
    return selectedFieldsOf(action).length > 0;
  }

  protected blocked(action: Action): boolean {
    return (
      this.unresolved(action) || (this.takesSelected(action) && this.selectedRows().length === 0)
    );
  }

  protected captionOf(action: Action): string {
    const label = this.labelOf(action);
    const taken = this.takesSelected(action) ? this.selectedRows().length : 0;
    return taken > 0 ? `${label} ${taken}` : label;
  }

  protected countOf(action: Action): number | null {
    const func = action.count_from ?? null;
    return func === null ? null : (this.counts().get(func) ?? null);
  }

  protected runOther(action: Action): void {
    this.run(action, this.takesSelected(action) ? this.selectedRows() : []);
  }

  protected selectionEnabled(action: Action): boolean {
    if (this.unresolved(action)) {
      return false;
    }
    if (isSelectionBulk(action, this.multiEdit())) {
      return this.selection().size > 0 && !this.refusedBySelection(action);
    }
    const [row] = this.selectedRows();
    return (
      this.selection().size === 1 && row !== undefined && !isHidden(action, row, this.rowScope())
    );
  }

  private refusedBySelection(action: Action): boolean {
    const scope = this.rowScope();
    return (
      action.role === 'group' && this.selectedRows().some((row) => isHidden(action, row, scope))
    );
  }

  protected leaveSearch(): void {
    const focused = this.document.activeElement;
    if (
      this.scrolls() &&
      focused instanceof HTMLElement &&
      this.host.nativeElement.contains(focused)
    ) {
      focused.blur();
    }
  }

  private onSearchShortcut(event: KeyboardEvent): void {
    const modified = event.ctrlKey || event.metaKey || event.altKey;
    const pressed = event.key === SEARCH_SHORTCUT || (event.code === 'Slash' && event.key === '.');
    if (!pressed || modified || event.defaultPrevented) {
      return;
    }
    const bar = this.searchbar();
    const host = this.host.nativeElement;
    if (bar === undefined || !this.scrolls()) {
      return;
    }
    if (!host.isConnected || host.closest(OUT_OF_REACH) !== null) {
      return;
    }
    if (event.target instanceof Element && event.target.closest(TYPING_TARGETS) !== null) {
      return;
    }
    if (this.document.querySelector(OPEN_WINDOWS) !== null) {
      return;
    }
    event.preventDefault();
    bar.focus();
  }

  protected searchTable(search: string): void {
    this.tableSearch.set(search);
    const table = this.table();
    if (table !== undefined) {
      table.search.set(search);
      table.reset();
    }
  }

  protected sortTable(sort: PhxSort[]): void {
    const next = sort[0] ?? null;
    this.tableSort.set(next);
    const table = this.table();
    if (table !== undefined) {
      table.sort.set(next);
      table.reset();
    }
  }

  async editSelected(): Promise<void> {
    const form = this.multiForm();
    if (form === null) {
      return;
    }
    const ids = idsOf(this.descriptor(), this.selectedRows());
    const title = this.i18n.t(MULTI_TITLE_KEY, { count: ids.length });
    if (this.runner.refusesCount(ids.length, idsLimitOf(form), title)) {
      return;
    }
    const outcome = await openMultiForm(this.modals, this.injector, {
      descriptor: form,
      ids,
      title,
    });
    if (outcome !== undefined) {
      this.clearSelection();
      this.refresh();
    }
  }

  protected onFailed(): void {
    if (this.table()?.updateFailed() !== true) {
      this.failing = true;
    }
  }

  protected fixedRow(row: Row): boolean {
    return isFixed(this.descriptor(), row, this.rowScope());
  }

  private bareRow(row: Row): boolean {
    return (
      (this.hidesActions() || this.fixedRow(row)) &&
      this.rowActions().every((action) => action.hidden?.(row) ?? false)
    );
  }

  private markFixed(): void {
    if (this.descriptor().ui?.fixed_if || this.hidesActions()) {
      markFixedRows(
        this.host.nativeElement,
        this.shownRows(),
        (row) => this.fixedRow(row),
        (row) =>
          this.picking() ||
          (this.placed() ? this.detailTarget(row) : this.primaryLink(row)) === null,
        (row) => this.bareRow(row),
      );
    }
  }

  protected onSelection(next: Set<RowKey>): void {
    if (this.descriptor().ui?.fixed_if) {
      const kept = new Set<RowKey>();
      for (const key of next) {
        const row = this.known.get(key);
        if (row === undefined || !this.fixedRow(row)) {
          kept.add(key);
        }
      }
      this.selection.set(kept);
      return;
    }
    this.selection.set(next);
  }

  protected onContextMenu(event: PhxRowEvent<Row>): void {
    if (this.bareRow(event.row)) {
      event.event.preventDefault();
    }
  }

  protected tagText(value: unknown): string {
    return tagTextOf(value);
  }

  protected tagSlot(key: string, value: unknown): number {
    const column = this.columnOf(key);
    return column === null ? tagSlotOf({ key, type: 'tag' }, value) : tagSlotOf(column, value);
  }

  protected tagInk(key: string, value: unknown): string {
    return `var(--keel-tag-${this.tagSlot(key, value)}-fg)`;
  }

  protected tagGround(key: string, value: unknown): string {
    return `var(--keel-tag-${this.tagSlot(key, value)}-bg)`;
  }

  protected linkTarget(key: string, row: unknown): Link | null {
    const column = this.columnOf(key);
    return column === null || !isObject(row) ? null : this.linkIn(column, row);
  }

  private linkIn(column: Column, row: Row): Link | null {
    const link = linkOf(column, row, this.rowScope());
    return link === null
      ? null
      : resolvedLink(link, { row, key: this.key(), screen: this.params() });
  }

  protected linkHref(key: string, row: unknown): string | null {
    if (!isObject(row)) {
      return null;
    }
    const hrefs = this.hrefs();
    let cells = hrefs.get(row);
    if (cells === undefined) {
      cells = new Map();
      hrefs.set(row, cells);
    }
    let href = cells.get(key);
    if (href === undefined) {
      const link = this.linkTarget(key, row);
      href = link === null ? null : this.hrefOf(screenTargetOf(link));
      cells.set(key, href);
    }
    return href;
  }

  private hrefOf(target: ScreenTarget): string {
    return this.locations.prepareExternalUrl(this.navigation.url(target));
  }

  protected followLink(event: MouseEvent, key: string, row: unknown, value: unknown): void {
    event.stopPropagation();
    if (opensElsewhere(event)) {
      return;
    }
    event.preventDefault();
    if (isObject(row)) {
      this.open(this.linkTarget(key, row), row, value);
    }
  }

  protected goBack(): void {
    this.navigation.leave();
  }

  protected onRowClick(event: PhxRowEvent<Row>): void {
    const click = this.selectsByClick() ? selectingClick(event.event) : null;
    if (click === null) {
      this.selectedByClick = null;
      this.activate(event.row, event.event);
      return;
    }
    this.selectByClick(event.row, click);
  }

  protected onRowDblClick(event: PhxRowEvent<Row>): void {
    const click = selectingClick(event.event);
    if (click === null || click.metaKey || click.ctrlKey || click.shiftKey) {
      return;
    }
    if (this.selectedByClick === rowKeyOf(event.row, this.key())) {
      this.activate(event.row, click);
    }
  }

  protected onMouseDown(event: MouseEvent): void {
    const target = event.target;
    if (!event.shiftKey || !this.selectsByClick() || !(target instanceof Element)) {
      return;
    }
    if (target.closest(ROW_CONTROLS) === null && rowIndexOf(target) >= 0) {
      event.preventDefault();
    }
  }

  private selectByClick(row: Row, click: MouseEvent): void {
    const field = this.key();
    const key = rowKeyOf(row, field);
    const picked = pickRows({
      key,
      shown: this.shownRows().map((shown) => rowKeyOf(shown, field)),
      selection: this.selection(),
      anchor: this.anchorKey,
      toggle: click.metaKey || click.ctrlKey,
      range: click.shiftKey,
      fixed: (other) => {
        const known = this.known.get(other);
        return known !== undefined && this.fixedRow(known);
      },
    });
    this.selectedByClick = key;
    this.anchorKey = picked.anchor;
    this.onSelection(picked.selection);
  }

  protected activate(row: Row, event?: Event): void {
    const fixed = this.fixedRow(row);
    if (this.picking()) {
      if (!fixed) {
        this.picked.emit(String(row[this.key()]));
      }
      return;
    }
    if (this.placed()) {
      this.openDetail(row, event);
      return;
    }
    const action = this.defaultAction();
    if (action !== null && !fixed) {
      if (!isHidden(action, row, this.rowScope())) {
        this.run(action, [row]);
      }
      return;
    }
    this.openPrimary(row);
  }

  protected onCompactAct(event: CompactAct): void {
    this.onRowAction(event);
  }

  protected onAuxClick(event: MouseEvent): void {
    const target = event.target;
    if (event.button !== 1 || !this.placed() || !(target instanceof Element)) {
      return;
    }
    if (target.closest(OWN_CLICK_TARGETS) !== null) {
      return;
    }
    const row = this.shownRows()[rowIndexOf(target)];
    const detail = row === undefined ? null : this.detailTarget(row);
    if (detail !== null) {
      event.preventDefault();
      this.openInBrowser(detail);
    }
  }

  private openDetail(row: Row, event?: Event): void {
    const target = this.detailTarget(row);
    if (target === null) {
      return;
    }
    if (event !== undefined && opensElsewhere(event)) {
      this.openInBrowser(target);
      return;
    }
    const column = this.primaryColumn();
    const name = column === null ? null : row[column.key];
    void this.aside?.open(
      String(row[this.key()]),
      target,
      String(isBlankCell(name) ? row[this.key()] : name),
    );
  }

  private openInBrowser(target: ScreenTarget): void {
    this.document.defaultView?.open(this.hrefOf(target), '_blank', 'noopener');
  }

  private detailTarget(row: Row): ScreenTarget | null {
    const detail = this.detail();
    if (detail === null) {
      return null;
    }
    const link = resolvedLink(detail, { row, key: this.key(), screen: this.params() });
    return link === null ? null : screenTargetOf(link);
  }

  private indexOfRow(key: string): number {
    const field = this.key();
    return this.shownRows().findIndex((row) => String(row[field]) === key);
  }

  private rowOf(key: string): Row {
    return (
      this.shownRows()[this.indexOfRow(key)] ??
      this.known.get(key) ??
      this.known.get(Number(key)) ?? { [this.key()]: key }
    );
  }

  private hasRowBeside(key: string, step: 1 | -1): boolean {
    const index = this.indexOfRow(key);
    if (index < 0) {
      return false;
    }
    return this.openableFrom(this.shownRows(), index + step, step) !== null || this.hasPage(step);
  }

  private async rowBeside(key: string, step: 1 | -1): Promise<string | null> {
    const index = this.indexOfRow(key);
    if (index < 0) {
      return null;
    }
    const near = this.openableFrom(this.shownRows(), index + step, step);
    if (near !== null) {
      return near;
    }
    if (this.scrolls()) {
      return this.rowFurther(key, step);
    }
    const start = this.shownPage();
    while (this.hasPage(step)) {
      const rows = await this.turnPage(step);
      if (rows === null) {
        return null;
      }
      const found = this.openableFrom(rows, step > 0 ? 0 : rows.length - 1, step);
      if (found !== null) {
        return found;
      }
      if (rows.length === 0) {
        break;
      }
    }
    if (this.shownPage() !== start) {
      await this.showPage(start);
    }
    return null;
  }

  private async rowFurther(key: string, step: 1 | -1): Promise<string | null> {
    while (this.hasPage(step)) {
      const loaded = this.shownRows().length;
      if ((await this.table()?.more()) !== true) {
        return null;
      }
      const index = this.indexOfRow(key);
      if (index < 0 || this.shownRows().length <= loaded) {
        return null;
      }
      const found = this.openableFrom(this.shownRows(), index + step, step);
      if (found !== null) {
        return found;
      }
    }
    return null;
  }

  private openableFrom(rows: readonly Row[], from: number, step: 1 | -1): string | null {
    for (let index = from; index >= 0 && index < rows.length; index += step) {
      if (this.detailTarget(rows[index]) !== null) {
        return String(rows[index][this.key()]);
      }
    }
    return null;
  }

  private hasPage(step: 1 | -1): boolean {
    const table = this.table();
    if (table === undefined) {
      return false;
    }
    if (this.scrolls()) {
      return step > 0 && this.shownRows().length < Math.min(table.total(), SCROLL_LIMIT);
    }
    const page = this.shownPage();
    return step < 0 ? page > 1 : page * table.pageSize() < table.total();
  }

  private turnPage(step: 1 | -1): Promise<readonly Row[] | null> {
    return this.showPage(this.shownPage() + step);
  }

  private async showPage(page: number): Promise<readonly Row[] | null> {
    const arrival = firstValueFrom(this.arrivals.pipe(take(1)), { defaultValue: null });
    this.table()?.goTo(page);
    return (await arrival) === page ? this.shownRows() : null;
  }

  private focusRow(key: string): void {
    const row = rowElementAt(this.host.nativeElement, this.indexOfRow(key));
    const target = row?.hasAttribute('tabindex')
      ? row
      : row?.querySelector<HTMLElement>('.card__primary[tabindex]');
    (target ?? this.focusableTable())?.focus();
  }

  private focusableTable(): HTMLElement | null {
    const table = this.host.nativeElement.querySelector<HTMLElement>(LIST_TABLE);
    table?.setAttribute('tabindex', '-1');
    return table;
  }

  private markBeside(): void {
    const aside = this.aside;
    if (aside === null || !this.placed()) {
      return;
    }
    const key = aside.row();
    const host = this.host.nativeElement;
    markClosedRows(host, (index) => {
      const row = this.shownRows()[index];
      return row !== undefined && this.detailTarget(row) === null;
    });
    const element = key === null ? null : rowElementAt(host, this.indexOfRow(key));
    markCurrentRow(host, element);
    if (key === null) {
      this.scrolledTo = null;
    } else if (element !== null && key !== this.scrolledTo) {
      this.scrolledTo = key;
      element.scrollIntoView?.({ block: 'nearest' });
    }
  }

  private primaryLink(row: Row): Link | null {
    const column = this.primaryColumn();
    return column === null ? null : this.linkIn(column, row);
  }

  private openPrimary(row: Row): void {
    const column = this.primaryColumn();
    if (column !== null) {
      this.open(this.primaryLink(row), row, this.nameOf(column, row));
    }
  }

  private nameOf(column: Column, row: Row): unknown {
    if (column.message !== true || !column.words_from) {
      return row[column.key];
    }
    return this.allColumns()
      .find((entry) => entry.key === column.key)
      ?.value?.(row);
  }

  protected runCompactAction(event: Event, action: PhxRowAction<Row>, row: Row): void {
    event.stopPropagation();
    this.onRowAction({ action, row });
  }

  protected onRowAction(event: PhxRowActionEvent<Row>): void {
    const own = this.rowItems().find((item) => item.id === event.action.id);
    if (own !== undefined) {
      own.run(event.row);
      return;
    }
    const action = actionOf(this.descriptor(), event.action.id);
    if (action !== null) {
      this.run(action, [event.row]);
    }
  }

  private open(to: Link | null, row: Row, value: unknown): void {
    if (to === null) {
      return;
    }
    const target = screenTargetOf(to);
    if (this.placed()) {
      void this.aside?.open(String(row[this.key()]), target, String(value ?? row[this.key()]));
      return;
    }
    void this.navigation.object(target, String(value ?? row[this.key()]));
  }

  protected onCellChange(change: PhxCellChange<Row>): void {
    const edit = this.editOf(change.column.key);
    if (edit === null) {
      return;
    }
    const body = { [this.key()]: change.row[this.key()], [change.column.key]: change.value };
    void firstValueFrom(
      this.client.call(edit.function, body, { idempotencyKey: newIdempotencyKey() }),
    )
      .catch((error: unknown): Envelope => ({ ok: false, error: unreachable(error) }))
      .then((envelope) => {
        if (!envelope.ok) {
          this.toasts.danger(describeError(this.i18n, envelope.error), {
            title: change.column.label,
          });
        }
        this.refresh();
      });
  }

  protected rawOf(row: unknown, key: string): string | null {
    const value: unknown = typeof row === 'object' && row !== null ? Reflect.get(row, key) : null;
    return typeof value === 'string' && value !== '' ? value : null;
  }

  protected remember(page: PhxDataTablePage<Row>): void {
    if (!this.failing) {
      this.judgedRows.set(page.data);
    }
    this.loadFailed.set(this.failing);
    this.failing = false;
    this.wantLabels(page.data);
    const current = this.table()?.page() ?? 1;
    this.shownPage.set(current);
    if (this.notice() !== null && page.data.length === 0) {
      this.clearSelection();
    }
    const key = this.key();
    for (const row of page.data) {
      this.known.set(rowKeyOf(row, key), row);
    }
    this.shownRows.set(page.data);
    this.arrivals.next(current);
    this.restorePage();
  }

  private columnOf(key: string): Column | null {
    return (this.descriptor().ui?.columns ?? []).find((column) => column.key === key) ?? null;
  }

  private editOf(key: string): InlineEdit | null {
    return this.columnOf(key)?.edit ?? null;
  }

  private wantLabels(rows: readonly Row[]): void {
    const resolvers = this.resolvers();
    const wanted = valuesOf(this.descriptor().ui?.columns ?? [], rows);
    for (const [func, values] of wanted) {
      resolvers.get(func)?.want(values);
    }
  }

  private openResolvers(
    descriptor: Descriptor,
    params: Record<string, unknown>,
  ): ReadonlyMap<string, RemoteLabels> {
    const opened = new Map<string, RemoteLabels>();
    for (const column of descriptor.ui?.columns ?? []) {
      const func = remoteOf(column);
      if (func !== null && !opened.has(func)) {
        opened.set(func, new RemoteLabels(this.client, func, params));
      }
    }
    return opened;
  }

  private openRemotes(
    descriptor: Descriptor,
    params: Record<string, unknown>,
  ): ReadonlyMap<string, RemoteOptions> {
    const opened = new Map<string, RemoteOptions>();
    for (const column of descriptor.ui?.columns ?? []) {
      const filter = offeredFilter(column, params);
      if (filter === null || !('remote' in filter) || opened.has(filter.remote)) {
        continue;
      }
      const remote = new RemoteOptions(this.client, filter.remote, params);
      remote.search('');
      opened.set(filter.remote, remote);
    }
    return opened;
  }
}

function editActionOf(descriptor: Descriptor): Action | null {
  return (
    (descriptor.ui?.actions ?? []).find(
      (action) => action.role === 'edit' && (action.screen ?? null) !== null,
    ) ?? null
  );
}

export {
  KEEL_VIEWS,
  KEEL_VIEW_CONTEXT,
  injectKeelViewContext,
  injectKeelViews,
  productOf,
  provideKeelViews,
  viewInjector,
  viewOf,
} from './views';
export type { KeelUnsaved, KeelView, KeelViewContext } from './views';
export {
  BACK_KEY,
  CONFIRM_COUNT_KEY,
  CONFIRM_MANY_KEY,
  CONFIRM_NAME_KEY,
  CONFIRM_ONE_KEY,
  DONE_KEY,
  EMPTY_VALUE,
  FALSE_KEY,
  FINISH_KEY,
  NEXT_KEY,
  NOT_FOUND_KEY,
  REQUEST_KEY,
  RETRY_KEY,
  SCREEN_UNSUPPORTED_KEY,
  TARGET_KEY,
  TRUE_KEY,
  VIEW_MISSING_KEY,
  describeError,
} from './messages';
export { KeelMethodIconComponent } from './icon/method-icon.component';
export { KEEL_SCREEN_DEPTH } from './depth';
export { KeelAside } from './aside/aside';
export { KeelAsideCover } from './aside/cover';
export { AT_PARAM } from './master-detail/selection';
export type { KeelAsideRows } from './aside/aside';
export { KeelScreenComponent, paramsOf, typedParams } from './screen';
export type { ScreenState } from './screen';
export { pathKeyOf, titleKeyOf } from './title';
export { PATH_HIDDEN_QUERY, keelPagePath } from './path';
export { objectRows } from './object/rows';
export type { ObjectRow, ObjectValue } from './object/rows';
export { KeelPropsComponent } from './object/props.component';
export type { PropRow } from './object/props.component';
export { KeelObjectComponent } from './object/object.component';
export type { ObjectState } from './object/object.component';
export { KeelReportComponent } from './report/report.component';
export { KeelStreamComponent } from './stream/stream.component';
export {
  DEFAULT_KEY,
  KEEL_OPEN_EXTERNAL,
  KEEL_SESSION_SWITCH,
  KeelActionRunner,
  ROW_PLACEHOLDER,
  bodyOf,
  idsOf,
  isLocalPath,
  keyOf,
  labelKeyOf,
  lacksScreenParams,
  nameOf,
  substitute,
  targetOf,
} from './action/runner';
export type {
  ActionOutcome,
  ActionRequest,
  OpenExternal,
  Row,
  SessionSwitch,
} from './action/runner';
export { RETURN_STATE } from './action/arrival';
export { KeelActionComponent, routeAction } from './action/action.component';
export type { ActionState } from './action/action.component';
export { KeelFormScreenComponent } from './form/form-screen.component';
export { formLoader } from './form/loader';
export type { FormLoadOptions, FormLoader, FormScreenState } from './form/loader';
export { KeelWizardComponent } from './wizard/wizard.component';
export {
  fieldsUpTo,
  firstInvalidPage,
  markPageTouched,
  pageValid,
  stepsOf,
  validateStep,
} from './wizard/steps';
export { KeelNavigation, SCREEN_PATH, objectTab } from './navigation';
export {
  KeelTasks,
  TASK_BACKGROUND_KEY,
  TASK_DETAILS_KEY,
  TASK_FAILED_KEY,
  TASK_POLL_MS,
  TASK_QUIET_MS,
  TASK_STARTED_MS,
  valueOf,
} from './tasks/follow';
export type { Frame, TaskOpener } from './tasks/follow';
export { KeelDownloads } from './tasks/download';
export type { ScreenTarget } from './navigation';
export { KEEL_WORKSPACE, TAB_PARAM } from './workspace';
export type { KeelWorkspaceHost, WorkspaceListState } from './workspace';
export {
  CELL_EDIT_TYPES,
  COLUMN_TYPES,
  DAY_FORMAT,
  MOMENT_FORMAT,
  TONES,
  cellEditOf,
  columnLabel,
  columnsOf,
  flagOf,
  hiddenToFit,
  needsOf,
  statusOf,
  titleWordsOf,
  toColumn,
  totalsOf,
  wrapsOf,
} from './columns';
export type { ColumnScope, ColumnTotal } from './columns';
export { usableZone } from './intl';
export {
  BULK_ROLES,
  EXPORT_FUNCTION,
  actionOf,
  actionsOf,
  appearanceOf,
  bulkActionsOf,
  defaultActionOf,
  emptyActionOf,
  iconOf,
  isBulk,
  isFixed,
  isHidden,
  rowActionsOf,
  rowContext,
  screenParamsOf,
  toolbarActionsOf,
} from './list/actions';
export type { RowScope } from './list/actions';
export {
  INVALIDATE_DEBOUNCE_MS,
  MASK_SUFFIX,
  invalidations,
  maskMatches,
  matchesAny,
} from './list/invalidate';
export { SEARCH_PARAM, scopeOf, searchOf } from './list/scope';
export { hasAlternatives, linkOf } from './list/links';
export { FIXED_ATTRIBUTE, markFixedRows } from './list/fixed';
export {
  NEUTRAL_SLOT,
  TAG_CONTRAST,
  TAG_MIN_WIDTH,
  TAG_SLOTS,
  TAG_TOKENS,
  tagSlotOf,
  tagTextOf,
  tagTokensCss,
} from './list/tag';
export type { Oklch, TagPair, TagToken } from './list/tag';
export { KeelListComponent } from './list/list.component';
export { KeelListCellDirective, KeelListEmptyDirective } from './list/slots';
export type { KeelListCellContext, KeelListCellText, KeelRowItem } from './list/slots';
export type { CompactData } from './list/compact';
export { KeelTreeComponent } from './tree/tree.component';
export { KeelMasterDetailComponent } from './master-detail/master-detail.component';
export type { KeelDetailContext } from './master-detail/master-detail.component';
export type { CompactRows, ReadonlyToggle } from './list/list.component';
export {
  DEFAULT_FORMATS,
  FORMAT_KEY_PREFIX,
  KeelExports,
  exportQueryOf,
  formatKeyOf,
  formatsOf,
} from './list/export';
export type { ExportOutcome, ExportRequest, TableState } from './list/export';
export {
  COLUMNS_PREFIX,
  KeelColumnOrders,
  ORDER_MEMBER,
  PREF_GET,
  PREF_SET,
  columnsKeyOf,
  orderOf,
  reordered,
} from './list/order';
export {
  KeelMultiFormComponent,
  MULTI_TITLE_KEY,
  groupBodyOf,
  groupPathOf,
  isGroupResult,
  isMultiForm,
  multiDescriptorOf,
  multiNamesOf,
  openMultiForm,
} from './multi/multi-form.component';
export type { GroupBody, MultiFormRequest, MultiOutcome } from './multi/multi-form.component';

export const KEEL_RENDERER_VERSION = '0.8.0-rc.90';

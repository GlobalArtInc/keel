export type Level = 'guest' | 'service' | 'user' | 'reseller' | 'admin' | 'owner';
export type Id = string;
export type AccountState = 'active' | 'suspended' | 'deleting';
export type ActionRole =
  | 'new'
  | 'edit'
  | 'delete'
  | 'group'
  | 'button'
  | 'child'
  | 'external'
  | 'export'
  | 'upload'
  | 'download'
  | 'refresh';
export type Confirm = boolean | ConfirmDetails;
export type ConfirmInput = 'count' | 'name';
export type Expr =
  | {
      eq: [string, unknown];
    }
  | {
      ne: [string, unknown];
    }
  | {
      gt: [string, unknown];
    }
  | {
      lt: [string, unknown];
    }
  | {
      in: [string, unknown[]];
    }
  | {
      matches: [string, string];
    }
  | {
      truthy: string;
    }
  | {
      empty: string;
    }
  | {
      and: Expr[];
    }
  | {
      or: Expr[];
    }
  | {
      not: Expr;
    };
export type ExportFormat = 'csv' | 'json';
export type ActorVia = 'su' | 'socket' | 'peer';
export type ColumnType =
  | 'text'
  | 'number'
  | 'link'
  | 'status'
  | 'toggle'
  | 'date'
  | 'datetime'
  | 'boolean'
  | 'tag'
  | 'bytes'
  | 'tags';
export type Total = 'sum' | 'avg' | 'min' | 'max' | 'count';
export type Tone = 'success' | 'warning' | 'danger' | 'info' | 'neutral';
export type ColumnFilter =
  | {
      options: string[];
      unless?: string | null;
    }
  | {
      remote: string;
      unless?: string | null;
    };
export type Kind =
  | 'list'
  | 'get'
  | 'form'
  | 'action'
  | 'wizard'
  | 'report'
  | 'options'
  | 'stream'
  | 'download'
  | 'upload';
export type WidgetKind = 'stat' | 'list' | 'props' | 'chart' | 'offer';
export type FilterOp = 'eq' | 'ne' | 'gt' | 'gte' | 'lt' | 'lte';
export type FilterValue = string | string[];
export type ErrorCode =
  | 'validation'
  | 'forbidden'
  | 'forbidden_field'
  | 'unauthenticated'
  | 'not_found'
  | 'conflict'
  | 'idempotency_mismatch'
  | 'limit_exceeded'
  | 'license'
  | 'rate_limited'
  | 'unavailable'
  | 'peer'
  | 'internal';
export type ChartType = 'line' | 'bar' | 'pie';
export type Check =
  | 'domain'
  | 'ip'
  | 'ipv4'
  | 'ipv6'
  | 'cidr'
  | 'email'
  | 'int'
  | 'name'
  | 'port'
  | 'path'
  | 'quoted'
  | 'caa';
export type NoteTone = 'info' | 'warning';
export type Control =
  | 'input'
  | 'password'
  | 'select'
  | 'toggle'
  | 'switcher'
  | 'slider'
  | 'date'
  | 'time'
  | 'file'
  | 'list'
  | 'code'
  | 'tags'
  | 'key_value'
  | 'transfer'
  | 'matrix'
  | 'textarea'
  | 'checkbox';
export type Mode = 'read' | 'write';
export type Idempotency = 'optional' | 'required';
export type Paging = 'scroll';
export type ScreenResult = 'redirect' | 'task' | 'download';
export type Layout = 'tree' | 'master-detail';
export type Envelope =
  | {
      ok: true;
      data: unknown;
      meta: Meta;
    }
  | {
      ok: false;
      error: CallError;
    };
export type EventActorKind = 'principal' | 'peer' | 'system';
export type HomeBody =
  | {
      stat: StatValue;
      points: number[];
      kind: 'stat';
    }
  | {
      data: unknown;
      kind: 'props';
    }
  | {
      page: Page;
      labels: {
        [k: string]: Choice[];
      };
      kind: 'list';
    }
  | {
      range: HomeRange;
      lines: HomeLine[];
      kind: 'chart';
    }
  | {
      offer: HomeOffer;
      kind: 'offer';
    };
export type NoticeTone = 'warning' | 'info' | 'danger';
export type PageColumnType = 'text' | 'number' | 'boolean';
export type HomeRange = 'today' | 'week' | 'month';
export type HomeState =
  | {
      phase: 'hidden';
    }
  | {
      phase: 'late';
    }
  | {
      error: CallError;
      phase: 'failed';
    }
  | {
      body: HomeBody;
      phase: 'ready';
    };
export type SortDir = 'asc' | 'desc';
export type LogLevel = 'trace' | 'debug' | 'info' | 'warn' | 'error';
export type NotificationLevel = 'info' | 'warning' | 'error';
export type Scope =
  | ('full' | 'read_only')
  | {
      functions: string[];
    }
  | {
      peer: PeerScope;
    }
  | {
      assistant: AssistantScope;
    };
export type Via =
  | ('http' | 'socket' | 'internal' | 'su')
  | {
      plugin: string;
    }
  | {
      peer: Id;
    };
export type TaskState = 'queued' | 'running' | 'done' | 'failed' | 'cancelled' | 'interrupted';
export interface Access {
  level: Level;
  permission?: string | null;
}
export interface Account {
  id: Id;
  kind: string;
  parentId?: Id | null;
  path: string;
  state: AccountState;
  externalId?: string | null;
  origin?: string | null;
}
export interface Action {
  id: string;
  role: ActionRole;
  screen?: string | null;
  function?: string | null;
  icon?: string | null;
  default?: boolean;
  params?: Record<string, unknown>;
  confirm?: Confirm | null;
  hidden_if?: Expr | null;
  formats?: ExportFormat[];
  disabled?: string | null;
  count_from?: string | null;
  row_only?: boolean;
  notice_only?: boolean;
  label?: string | null;
}
export interface ConfirmDetails {
  destructive?: boolean;
  items?: string | null;
  input?: ConfirmInput | null;
  from?: string | null;
}
export interface AfterAction {
  function: string;
}
export interface AssistantScope {
  token: Id;
  change?: boolean;
  remove?: boolean;
}
export interface Badge {
  problem: string;
}
export interface Band {
  id: string;
  columns: Column[];
  formats?: ExportFormat[];
}
export interface Column {
  key: string;
  type: ColumnType;
  to?: Link | null;
  sortable?: boolean;
  primary?: boolean;
  total?: Total | null;
  map?: {
    [k: string]: Tone;
  } | null;
  filter?: ColumnFilter | null;
  edit?: InlineEdit | null;
  access?: MemberAccess | null;
  hues?: {
    [k: string]: number;
  } | null;
  links?: ColumnLink[];
  relative?: boolean;
  message?: boolean;
  icon_from?: string | null;
  words_from?: string | null;
  empty_text?: string | null;
  component?: string | null;
  beside?: boolean;
  under?: boolean;
  text_from?: string | null;
  nested_from?: string | null;
  pinned?: string | null;
}
export interface Link {
  screen: string;
  params?: Record<string, unknown>;
}
export interface InlineEdit {
  function: string;
}
export interface MemberAccess {
  level?: Level | null;
  permission?: string | null;
}
export interface ColumnLink {
  when: Expr;
  screen?: string | null;
  params?: Record<string, unknown>;
}
export interface Boot {
  keel: Platform;
  products: BootProduct[];
  brand: BootBrand;
  principal?: BootPrincipal | null;
  menu: BootMenuGroup[];
  dashboard: BootWidget[];
  shortcuts?: BootShortcut[];
  dashboard_refresh?: number | null;
  dashboard_aside?: string[] | null;
  views: string[];
  meta: string;
  problems?: BootProblems | null;
}
export interface Platform {
  version: string;
  api: number;
}
export interface BootProduct {
  id: string;
  name: string;
  brand: BootBrand;
}
export interface BootBrand {
  name: string;
  logo?: string | null;
  mark?: string | null;
  hue: number;
  chroma: number;
}
export interface BootPrincipal {
  id: Id;
  login: string;
  level: Level;
  account: Id;
  actor?: MetaActor | null;
  lang: string;
  tz?: string | null;
  totp: boolean;
}
export interface MetaActor {
  id: Id;
  login: string;
  level: Level;
  via: ActorVia;
}
export interface BootMenuGroup {
  id: string;
  product?: string | null;
  label: string;
  icon: string;
  items: BootMenuItem[];
}
export interface BootMenuItem {
  path: string;
  label: string;
  func: string;
  kind?: Kind | null;
  icon?: string | null;
  badge?: Badge | null;
  order?: number;
  own_menu?: boolean;
  switcher?: BootSwitcher | null;
  scoped?: boolean;
  narrowed?: boolean;
  divided?: boolean;
  growth?: BootMenuGrowth | null;
  children?: BootMenuItem[];
}
export interface BootSwitcher {
  label: string;
  func: string;
  param: string;
  all?: BootSwitcherLink | null;
  edit?: BootSwitcherLink | null;
  create?: BootSwitcherLink | null;
  narrow?: BootSwitcherNarrow | null;
}
export interface BootSwitcherLink {
  func: string;
  label: string;
}
export interface BootSwitcherNarrow {
  label: string;
  func: string;
  param: string;
  also?: string[];
}
export interface BootMenuGrowth {
  func: string;
  to: string;
  param: string;
  narrowed?: boolean;
}
export interface BootWidget {
  kind: WidgetKind;
  func: string;
  title?: string | null;
  limit?: number | null;
  query?: WidgetQuery | null;
  screen?: string | null;
  headerless?: boolean;
  aside?: boolean;
  stacked?: boolean;
  columns?: string[];
  row_action?: string | null;
  hidden?: boolean;
  collapsed?: boolean;
}
export interface WidgetQuery {
  filters?: Filter[];
  series?: WidgetSeries[];
}
export interface Filter {
  key: string;
  op?: FilterOp;
  value: FilterValue;
}
export interface WidgetSeries {
  key: string;
  label: string;
}
export interface BootShortcut {
  screen: string;
  label: string;
  icon: string;
  badge?: string | null;
  hidden?: boolean;
}
export interface BootProblems {
  open: number;
  critical: number;
}
export interface CallError {
  code: ErrorCode;
  key: string;
  params?: Record<string, unknown>;
  requestId?: string | null;
  fields?: FieldError[];
}
export interface FieldError {
  path: string;
  code?: string | null;
  key?: string | null;
  params?: Record<string, unknown>;
}
export interface Chart {
  id: string;
  type: ChartType;
  series: string;
  params?: Record<string, unknown>;
}
export interface CheckBy {
  field: string;
  cases: {
    [k: string]: Check;
  };
}
export interface Choice {
  value: string;
  label: string;
  hint?: string | null;
  icon?: string | null;
  group?: string | null;
  locked?: string[];
  tone?: Tone | null;
  absent?: string[];
  tag?: string | null;
  to?: string | null;
}
export interface Choices {
  data: Choice[];
  more: boolean;
  total?: number | null;
}
export interface ConfirmContent {
  banner?: string | null;
  banner_status?: NoteTone | null;
  text?: string | null;
  items: string[];
}
export interface ConfirmOption {
  param: string;
  label: string;
  hint?: string | null;
  always?: boolean;
  content: ConfirmContent;
}
export interface ConfirmPreview {
  title?: string | null;
  banner?: string | null;
  banner_status?: NoteTone | null;
  text?: string | null;
  items: string[];
  option?: ConfirmOption | null;
  refused?: boolean;
}
export interface Context {
  fields?: Record<string, unknown>;
  mode?: string | null;
  principal?: ContextPrincipal | null;
  screen?: ContextScreen | null;
}
export interface ContextPrincipal {
  level: Level;
}
export interface ContextScreen {
  params?: Record<string, unknown>;
}
export interface DashboardLayout {
  order?: string[];
  hidden?: string[];
  collapsed?: string[];
  shortcuts_hidden?: string[];
  refresh?: number | null;
  aside?: string[] | null;
}
export interface Descriptor {
  keel: number;
  name: string;
  module: string;
  kind: Kind;
  mode: Mode;
  access: Access;
  key?: string | null;
  idempotency?: Idempotency;
  params: Record<string, unknown> | boolean;
  result: Record<string, unknown> | boolean;
  ui?: ScreenUi | null;
}
export interface ScreenUi {
  title: string;
  search?: string[];
  scope?: string[];
  columns?: Column[];
  actions?: Action[];
  row_actions?: string[];
  empty?: Empty | null;
  invalidate_on?: string[];
  paging?: Paging | null;
  read?: string | null;
  pages?: ScreenPage[];
  fields?: {
    [k: string]: FieldUi;
  };
  multi?: string[];
  result?: ScreenResult | null;
  after?: AfterAction | null;
  bands?: Band[];
  charts?: Chart[];
  layout?: Layout | null;
  parent?: string | null;
  detail?: Link | null;
  fixed_if?: Expr | null;
  submit?: string | null;
  submit_icon?: string | null;
}
export interface Empty {
  title: string;
  action?: string | null;
}
export interface ScreenPage {
  id: string;
  fields?: string[];
  show_if?: Expr | null;
  validate?: string | null;
  note?: PageNote | null;
  note_after?: PageNote[];
  hint?: string | null;
  hint_from?: string | null;
  notes_from?: string | null;
}
export interface PageNote {
  text: string;
  command?: string | null;
  download?: string | null;
  download_label?: string | null;
  tone?: NoteTone | null;
  show_if?: Expr | null;
}
export interface FieldUi {
  show_if?: Expr | null;
  required_if?: Expr | null;
  readonly_if?: Expr | null;
  recompute?: string | null;
}
export interface DownloadFile {
  filename: string;
  contentType: string;
}
export interface DownloadLink {
  function: string;
  params: Record<string, unknown>;
}
export interface DownloadRef {
  download: DownloadLink;
}
export interface Meta {
  requestId: string;
  principal?: MetaPrincipal | null;
}
export interface MetaPrincipal {
  id: Id;
  login: string;
  level: Level;
  account: Id;
  actor?: MetaActor | null;
}
export interface Event {
  id: Id;
  seq: number;
  type: string;
  at: string;
  instanceId: Id;
  module: string;
  actor?: EventActor | null;
  subject?: EventSubject | null;
  data?: unknown;
}
export interface EventActor {
  kind: EventActorKind;
  id: Id;
}
export interface EventSubject {
  kind: string;
  id: Id;
  accountId?: Id | null;
}
export interface FileAttrs {
  maxBytes: number;
  types: string[];
}
export interface GroupResult {
  updated: number;
}
export interface StatValue {
  value: number;
  unit: string;
  series?: string | null;
  subject?: Id | null;
  note?: string | null;
}
export interface Page {
  data: unknown[];
  total: number;
  totals?: Record<string, unknown> | null;
  heading?: string | null;
  notes?: string[];
  footer?: string | null;
  notice?: Notice | null;
  columns?: PageColumns | null;
}
export interface Notice {
  tone: NoticeTone;
  title: string;
  text?: string | null;
  command?: string | null;
  open?: NoticeLink | null;
}
export interface NoticeLink {
  label: string;
  screen: string;
  params?: Record<string, unknown>;
  action?: string | null;
}
export interface PageColumns {
  before?: string | null;
  items: PageColumn[];
}
export interface PageColumn {
  key: string;
  label: string;
  type: PageColumnType;
  hidden: boolean;
}
export interface HomeLine {
  key: string;
  label: string;
  unit: string;
  points: HomePoint[];
}
export interface HomePoint {
  at: string;
  value: number;
}
export interface HomeOffer {
  text?: string | null;
  items: HomeOfferItem[];
  more?: string | null;
}
export interface HomeOfferItem {
  id: string;
  name: string;
  note: string;
  icon: string;
  hue: number;
  action: string;
  screen: string;
  params: Record<string, unknown>;
  main: boolean;
  disabled: boolean;
}
export interface HomeCard {
  func: string;
  title: string;
  target: string;
  state: HomeState;
}
export interface HomePayload {
  cards: HomeCard[];
  badges: {
    [k: string]: string;
  };
  descriptors: Descriptor[];
}
export interface HomeQuery {
  only?: string[] | null;
  ranges?: {
    [k: string]: HomeRange;
  };
  descriptors?: boolean;
  wait?: boolean;
}
export interface InstanceInfo {
  instanceId: Id;
  keel: string;
  protocol: number;
  products: string[];
  publicKey: string;
  features?: string[];
  serviceKinds?: string[];
}
export interface KeelAttrs {
  level?: Level | null;
  secret?: boolean;
  once?: boolean;
  check?: Check | null;
  checkBy?: CheckBy | null;
  options?: string | null;
  optionsBy?: OptionsBy | null;
  upload?: string | null;
  file?: FileAttrs | null;
  component?: string | null;
}
export interface OptionsBy {
  field: string;
  cases: {
    [k: string]: string;
  };
}
export interface ListQuery {
  page?: number;
  pageSize?: number;
  search?: string;
  sort?: Sort | null;
  filters?: Filter[];
  scope?: Record<string, unknown>;
}
export interface Sort {
  key: string;
  dir: SortDir;
}
export interface LogLine {
  at?: string | null;
  level: LogLevel;
  text: string;
}
export interface NotificationFrame {
  id: Id;
  key: string;
  params?: unknown;
  level: NotificationLevel;
  createdAt: string;
  text?: string | null;
}
export interface OptionsQuery {
  search?: string;
  scope?: Record<string, unknown>;
  limit?: number;
  cursor?: string | null;
  values?: string[];
}
export interface PeerScope {
  functions: string[];
  level: Level;
  onBehalf?: boolean;
}
export interface PipeTicket {
  ticket: string;
  path: string;
  expiresAt: string;
}
export interface Principal {
  id: Id;
  login: string;
  level: Level;
  accountId: Id;
  role: string;
  actor?: Principal | null;
  scope: Scope;
  assistant?: AssistantScope | null;
  via: Via;
  externalId?: string | null;
  origin?: string | null;
  lang: string;
}
export interface ProvenInstance {
  instanceId: Id;
  keel: string;
  protocol: number;
  products: string[];
  publicKey: string;
  features?: string[];
  serviceKinds?: string[];
  proof: string;
}
export interface TaskLink {
  id: Id;
}
export interface TaskProgress {
  id: Id;
  function: string;
  state: TaskState;
  done: number;
  total?: number | null;
  message?: string | null;
}
export interface TaskRef {
  task: TaskLink;
}
export interface UiAttrs {
  control?: Control | null;
  placeholder?: string | null;
  help?: string | null;
  order?: number | null;
  generate?: boolean;
  unlimited?: boolean | null;
  clearable?: boolean;
  meter?: string | null;
  badge?: string | null;
  key?: boolean;
  implies?: string[];
  helpFrom?: string | null;
  caption?: string | null;
  beside?: string | null;
  notice?: boolean;
}

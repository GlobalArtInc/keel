import type { Choice, Page, TaskLink } from '@globalart/keel/meta';
import type { PhxIconName } from '@globalart/phoenix-ui';

export const HOSTING_CATALOG = 'hosting.app.catalog';
export const HOSTING_ABOUT = 'hosting.app.about';
export const HOSTING_INSTALL = 'hosting.app.install';
export const HOSTING_SHOW = 'hosting.app.show';
export const HOSTING_ZONE = 'hosting.app.zone';
export const SITE_LIST = 'hosting.site.list';
export const SITE_CREATE = 'hosting.site.create';
export const USER_CREATE = 'hosting.user.provision';
export const APP_CATALOG = 'containers.app.catalog';
export const APP_DEFAULTS = 'containers.app.defaults';
export const APP_LIST = 'containers.app.list';
export const APP_GET = 'containers.app.get';
export const APP_INSTALL = 'containers.app.install';
export const APP_RETRY = 'containers.app.retry';
export const APP_REMOVE = 'containers.app.remove';
export const APP_PASSWORD = 'containers.app.password';
export const APP_EVENTS = 'containers.app.*';
export const STACK_GET = 'containers.stack.get';
export const SYSTEM_GET = 'host.system.get';
export const PRODUCT_LIST = 'keel.product.list';
export const CONTAINERS_PRODUCT = 'containers';
export const ENABLE_ACTION = 'enable';
export const PASSWORD_GONE = 'containers.app.error.password_gone';
export const NO_USER = 'containers.app.error.no_user';
export const APP_PARAM = 'app';
export const ID_PARAM = 'id';
export const LIVE_POLL_MS = 3000;
export const CERTIFICATE_POLL_MS = 10000;

export const KEYS = {
  menu: 'hosting.app.menu',
  title: 'hosting.app.title',
  lead: 'hosting.app.lead',
  foot: 'hosting.app.foot',
  here: 'hosting.app.here',
  available: 'hosting.app.available',
  install: 'hosting.app.install',
  more: 'hosting.app.more',
  cancel: 'hosting.app.cancel',
  gib: 'hosting.app.unit.gib',
  mib: 'hosting.app.unit.mib',
  needMemory: 'hosting.app.need.memory',
  needDisk: 'hosting.app.need.disk',
  unfitMemory: 'hosting.app.unfit.memory',
  unfitUnknown: 'hosting.app.unfit.unknown',
  offerUnfit: 'hosting.app.offer.unfit',
  columnApp: 'hosting.app.column.app',
  columnAddress: 'hosting.app.column.address',
  columnState: 'hosting.app.column.state',
  columnVersion: 'hosting.app.column.version',
  stateInstalling: 'hosting.app.state.installing',
  stateRunning: 'hosting.app.state.running',
  stateFailed: 'hosting.app.state.failed',
  stateUnremoved: 'hosting.app.state.unremoved',
  stateRemoving: 'hosting.app.state.removing',
  stateKept: 'hosting.app.state.kept',
  stateStep: 'hosting.app.state.step',
  stateKeptHint: 'hosting.app.state.kept_hint',
  stateByHand: 'hosting.app.state.by_hand',
  offTitle: 'hosting.app.off.title',
  offText: 'hosting.app.off.text',
  offAlone: 'hosting.app.off.alone',
  gateTitle: 'hosting.app.gate.title',
  gateText: 'hosting.app.gate.text',
  gateGo: 'hosting.app.gate.go',
  gateBusy: 'hosting.app.gate.busy',
  gateBusyText: 'hosting.app.gate.busy_text',
  gateFailed: 'hosting.app.gate.failed',
  gateFailedText: 'hosting.app.gate.failed_text',
  gateDetails: 'hosting.app.gate.details',
  gateAgain: 'hosting.app.gate.again',
  missingTitle: 'hosting.app.missing.title',
  missingText: 'hosting.app.missing.text',
  unknownApp: 'hosting.app.unknown',
  nocopyTitle: 'hosting.app.nocopy.title',
  nocopyText: 'hosting.app.nocopy.text',
  nocopyShort: 'hosting.app.nocopy.short',
  refusedTitle: 'hosting.app.refused.title',
  pageGetsTitle: 'hosting.app.page.gets_title',
  pageGetsSite: 'hosting.app.page.gets.site',
  pageGetsAdmin: 'hosting.app.page.gets.admin',
  pageGetsClosed: 'hosting.app.page.gets.closed',
  pageGetsStarts: 'hosting.app.page.gets.starts',
  pageMadeTitle: 'hosting.app.page.made_title',
  pageMadeSite: 'hosting.app.page.made.site',
  pageMadeSiteText: 'hosting.app.page.made.site_text',
  pageMadeContainers: 'hosting.app.page.made.containers_title',
  pageMadeData: 'hosting.app.page.made.data_title',
  pageMadeOutside: 'hosting.app.page.made.outside',
  pageMadeOutsideText: 'hosting.app.page.made.outside_text',
  pageNeeds: 'hosting.app.page.needs',
  pageEnough: 'hosting.app.page.enough',
  pageFacts: 'hosting.app.page.facts',
  pageVersion: 'hosting.app.page.version',
  pageLicense: 'hosting.app.page.license',
  pageWebsite: 'hosting.app.page.website',
  meterMemory: 'hosting.app.meter.memory',
  meterDisk: 'hosting.app.meter.disk',
  meterTotal: 'hosting.app.meter.total',
  meterUsed: 'hosting.app.meter.used',
  meterAdds: 'hosting.app.meter.adds',
  meterAddsDisk: 'hosting.app.meter.adds_disk',
  meterLeft: 'hosting.app.meter.left',
  meterLacks: 'hosting.app.meter.lacks',
  meterUnknown: 'hosting.app.meter.unknown',
  formTitle: 'hosting.app.form.title',
  formRefused: 'hosting.app.form.refused',
  formRefusedText: 'hosting.app.form.refused_text',
  formSite: 'hosting.app.form.site',
  formDomain: 'hosting.app.form.domain',
  formDomainHint: 'hosting.app.form.domain_hint',
  formUser: 'hosting.app.form.user',
  formUserHint: 'hosting.app.form.user_hint',
  formUserPick: 'hosting.app.form.user_pick',
  formUserCreate: 'hosting.app.form.user_create',
  formCertificate: 'hosting.app.form.certificate',
  formCertificateText: 'hosting.app.form.certificate_text',
  formCertificateHint: 'hosting.app.form.certificate_hint',
  formDns: 'hosting.app.form.dns',
  formDnsAdd: 'hosting.app.form.dns_add',
  formDnsHint: 'hosting.app.form.dns_hint',
  formPassword: 'hosting.app.form.password',
  formPasswordText: 'hosting.app.form.password_text',
  formPasswordHint: 'hosting.app.form.password_hint',
  formMemory: 'hosting.app.form.memory',
  formMemoryEnough: 'hosting.app.form.memory_enough',
  progressClose: 'hosting.app.progress.close',
  progressCloseText: 'hosting.app.progress.close_text',
  progressTitle: 'hosting.app.progress.title',
  chosenTitle: 'hosting.app.chosen.title',
  chosenAddress: 'hosting.app.chosen.address',
  chosenUser: 'hosting.app.chosen.user',
  chosenAdmin: 'hosting.app.chosen.admin',
  chosenStack: 'hosting.app.chosen.stack',
  meanwhileTitle: 'hosting.app.meanwhile.title',
  meanwhileText: 'hosting.app.meanwhile.text',
  failedTitle: 'hosting.app.failed.title',
  failedRetryHint: 'hosting.app.failed.retry_hint',
  failedNow: 'hosting.app.failed.now',
  failedNowText: 'hosting.app.failed.now_text',
  unremovedTitle: 'hosting.app.unremoved.title',
  unremovedAgain: 'hosting.app.unremoved.again',
  removingText: 'hosting.app.removing.text',
  retry: 'hosting.app.retry',
  log: 'hosting.app.log',
  removeApp: 'hosting.app.remove_app',
  open: 'hosting.app.open',
  signIn: 'hosting.app.sign_in',
  openWaits: 'hosting.app.open_waits',
  stack: 'hosting.app.stack',
  doneTitle: 'hosting.app.done.title',
  doneText: 'hosting.app.done.text',
  doneTextWaits: 'hosting.app.done.text_waits',
  passwordShow: 'hosting.app.password.show',
  passwordTitle: 'hosting.app.password.title',
  passwordOnce: 'hosting.app.password.once',
  passwordLogin: 'hosting.app.password.login',
  passwordPassword: 'hosting.app.password.password',
  passwordCopyEnter: 'hosting.app.password.copy_enter',
  passwordCopy: 'hosting.app.password.copy',
  passwordSaved: 'hosting.app.password.saved',
  passwordWaiting: 'hosting.app.password.waiting',
  passwordGone: 'hosting.app.password.gone',
  cardSite: 'hosting.app.card.site',
  cardAdmin: 'hosting.app.card.admin',
  cardData: 'hosting.app.card.data',
  cardWork: 'hosting.app.card.work',
  cardDns: 'hosting.app.card.dns',
  cardDnsAdded: 'hosting.app.card.dns_added',
  cardDnsOwn: 'hosting.app.card.dns_own',
  cardInside: 'hosting.app.card.inside',
  cardVolume: 'hosting.app.card.volume',
  cardMemory: 'hosting.app.card.memory',
  cardMemoryUsed: 'hosting.app.card.memory_used',
  certificateUntil: 'hosting.app.certificate.until',
  certificateRenews: 'hosting.app.certificate.renews',
  certificatePending: 'hosting.app.certificate.pending',
  certificatePendingTitle: 'hosting.app.certificate.pending_title',
  certificatePendingText: 'hosting.app.certificate.pending_text',
  certificateFailed: 'hosting.app.certificate.failed',
  certificateFailedTitle: 'hosting.app.certificate.failed_title',
  certificateFailedText: 'hosting.app.certificate.failed_text',
  certificateAgain: 'hosting.app.certificate.again',
  certificateNone: 'hosting.app.certificate.none',
  certificateNoneTitle: 'hosting.app.certificate.none_title',
  certificateNoneText: 'hosting.app.certificate.none_text',
  certificateUnknown: 'hosting.app.certificate.unknown',
  certificateUnknownTitle: 'hosting.app.certificate.unknown_title',
  certificateUnknownText: 'hosting.app.certificate.unknown_text',
  removeTitle: 'hosting.app.remove.title',
  removeKeep: 'hosting.app.remove.keep',
  removeKeepText: 'hosting.app.remove.keep_text',
  removeData: 'hosting.app.remove.data',
  removeDataText: 'hosting.app.remove.data_text',
  removeGoes: 'hosting.app.remove.goes',
  removeStays: 'hosting.app.remove.stays',
  removeSite: 'hosting.app.remove.site',
  removeContainers: 'hosting.app.remove.containers',
  removeFiles: 'hosting.app.remove.files',
  removeDns: 'hosting.app.remove.dns',
  removeConfirm: 'hosting.app.remove.confirm',
  removeGoKeep: 'hosting.app.remove.go_keep',
  removeGone: 'hosting.app.remove.gone',
  removeLeft: 'hosting.app.remove.left',
  keptTitle: 'hosting.app.kept.title',
  keptText: 'hosting.app.kept.text',
  keptBack: 'hosting.app.kept.back',
  keptErase: 'hosting.app.kept.erase',
  keptLeft: 'hosting.app.kept.left',
  keptKnown: 'hosting.app.kept.known',
  keptSecrets: 'hosting.app.kept.secrets',
  keptSecretsText: 'hosting.app.kept.secrets_text',
  keptWarning: 'hosting.app.kept.warning',
  waysApp: 'hosting.app.ways.app',
  waysAppText: 'hosting.app.ways.app_text',
  waysAppGo: 'hosting.app.ways.app_go',
  waysOwn: 'hosting.app.ways.own',
  waysOwnText: 'hosting.app.ways.own_text',
  siteCreate: 'hosting.site.action.create',
} as const;

export type Containers = 'on' | 'off' | 'enabling' | 'failed' | 'missing';
export type Category = 'site' | 'files' | 'code';
export type Unfit = 'memory' | 'unknown';
export type AppState = 'installing' | 'running' | 'failed' | 'removing' | 'kept';
export type AppStage = 'check' | 'download' | 'prepare' | 'start' | 'open' | 'done';
export type RemovalKind = 'keep' | 'data';
export type LeftKind = 'volume' | 'image' | 'dns_record';

export interface HostingAppMemory {
  least: number;
  advised: number;
  limit: number;
}

export interface HostingApp {
  id: string;
  name: string;
  category: Category;
  version: string;
  website: string;
  license: string;
  memory: HostingAppMemory;
  disk: number;
  fits: boolean;
  reason?: Unfit | null;
}

export interface HostingCatalog {
  containers: Containers;
  task?: TaskLink | null;
  apps: HostingApp[];
}

export interface HostingZone {
  zone?: string | null;
}

export interface AppMessage {
  key: string;
  params: Record<string, unknown>;
  text: string;
}

export interface AppLimit {
  service: string;
  memory: number;
}

export interface AppField {
  name: string;
  kind: string;
  max?: number | null;
  default?: string | null;
}

export interface AppOfferMemory {
  least: number;
  advised: number;
}

export interface AppOffer {
  id: string;
  name: string;
  version: string;
  revision: number;
  category: string;
  website: string;
  license: string;
  memory: AppOfferMemory;
  limits: AppLimit[];
  disk: number;
  fields: AppField[];
  fits: boolean;
  whyNot?: AppMessage | null;
}

export interface AppDefaults {
  user?: string | null;
  users: Choice[];
  name?: string | null;
  letsEncrypt: boolean;
  dnsOffered: boolean;
  ip?: string | null;
  warnings: AppMessage[];
  blockers: AppMessage[];
}

export interface AppRow {
  id: string;
  app: string;
  name: string;
  domain: string;
  state: AppState;
  step: string;
  version: string;
  changedByHand?: boolean | null;
  canRetry: boolean;
  canRemove: boolean;
  removal?: RemovalKind | null;
}

export type AppRows = Page<AppRow>;

export interface AppCertificate {
  state: string;
  note?: string | null;
  until?: string | null;
}

export interface AppShown extends AppRow {
  error?: AppMessage | null;
  stack?: string | null;
  user: string;
  url: string;
  signIn?: string | null;
  adminLogin: string;
  passwordWaiting: boolean;
  volumes: string[];
  backedUp: boolean;
  certificate?: AppCertificate | null;
  task?: TaskLink | null;
  installedAt?: string | null;
  dnsRecord: boolean;
  stage: AppStage;
  operation?: TaskLink | null;
}

export interface AppBegun {
  id: string;
  name: string;
  url: string;
  task: TaskLink;
}

export interface AppRetried {
  id: string;
  step: string;
  task: TaskLink;
}

export interface AppLeft {
  kind: LeftKind;
  name: string;
}

export interface AppRemoval {
  id: string;
  task: TaskLink;
  left: AppLeft[];
}

export interface AppPassword {
  login: string;
  password: string;
}

export interface StackMember {
  id: string;
  name: string;
  service?: string | null;
  status: string;
  health?: string | null;
  memoryUsed?: number | null;
}

export interface StackShown {
  id: string;
  containers: StackMember[];
}

export interface Capacity {
  total: number;
  used: number;
}

export interface Disk extends Capacity {
  mount: string;
}

export interface SystemInfo {
  memory?: Capacity | null;
  disks?: Disk[];
}

export interface SystemSnapshot {
  system: SystemInfo;
}

export interface Words {
  key: string;
  params?: Record<string, unknown>;
}

export interface Wording {
  t(key: string, params?: Record<string, unknown>): string;
  lang(): string | null;
}

export interface AppLook {
  icon: PhxIconName;
  hue: number;
}

const LOOKS: Readonly<Record<string, AppLook>> = {
  wordpress: { icon: 'square-pen', hue: 250 },
  nextcloud: { icon: 'cloud', hue: 200 },
  gitea: { icon: 'git-branch', hue: 145 },
};
const OTHER_LOOK: AppLook = { icon: 'layout-grid', hue: 264 };
const NAMES: Readonly<Record<string, string>> = {
  wordpress: 'WordPress',
  nextcloud: 'Nextcloud',
  gitea: 'Gitea',
};

export function lookOf(app: string): AppLook {
  return Object.hasOwn(LOOKS, app) ? LOOKS[app] : OTHER_LOOK;
}

export function appName(app: string): string {
  return Object.hasOwn(NAMES, app) ? NAMES[app] : app;
}

export function kindKey(app: string): string {
  return `hosting.app.kind.${app}`;
}

export function aboutKey(app: string): string {
  return `hosting.app.about.${app}`;
}

export function madeContainersKey(app: string): string {
  return `hosting.app.page.made.containers.${app}`;
}

export function madeDataKey(app: string): string {
  return `hosting.app.page.made.data.${app}`;
}

export function versionNoteKey(app: string): string | null {
  return app === 'wordpress' ? 'hosting.app.card.version.wordpress' : null;
}

export function fieldKey(name: string): string {
  return `hosting.app.field.${name}`;
}

export function fieldHintKey(name: string): string {
  return `hosting.app.field.${name}_hint`;
}

const SERVICES: readonly string[] = ['db', 'redis', 'cron'];

export function serviceWords(app: string, service: string): Words | string {
  return SERVICES.includes(service) ? { key: `hosting.app.service.${service}` } : appName(app);
}

const VOLUMES: Readonly<Record<string, readonly string[]>> = {
  wordpress: ['site', 'db'],
  nextcloud: ['site', 'db', 'redis'],
  gitea: ['data', 'config'],
};

export function volumeKey(app: string, volume: string): string {
  const own = volume.slice(volume.lastIndexOf('_') + 1);
  return Object.hasOwn(VOLUMES, app) && VOLUMES[app].includes(own)
    ? `hosting.app.volume.${app}.${own}`
    : 'hosting.app.volume.other';
}

const MEBIBYTE = 1024 * 1024;
const GIBIBYTE_FROM = 900;
const MIB_IN_GIB = 1024;

export function mebibytes(bytes: number): number {
  return Math.round(bytes / MEBIBYTE);
}

export function sizeText(words: Wording, mib: number): string {
  if (mib < GIBIBYTE_FROM) {
    return words.t(KEYS.mib, { size: Math.round(mib) });
  }
  const size = new Intl.NumberFormat(words.lang() ?? 'en', {
    maximumFractionDigits: 1,
    useGrouping: false,
  }).format(mib / MIB_IN_GIB);
  return words.t(KEYS.gib, { size });
}

export function limitOf(limits: readonly AppLimit[]): number {
  return limits.reduce((sum, limit) => sum + limit.memory, 0);
}

export function serviceLimit(limits: readonly AppLimit[], service: string): number | null {
  return limits.find((limit) => limit.service === service)?.memory ?? null;
}

export function memoryUsed(members: readonly StackMember[]): number | null {
  const known = members.flatMap((member) =>
    typeof member.memoryUsed === 'number' ? [member.memoryUsed] : [],
  );
  return known.length === 0 ? null : mebibytes(known.reduce((sum, used) => sum + used, 0));
}

const DISK_MOUNTS: readonly string[] = ['/var/lib', '/var', '/'];

export function dataDisk(disks: readonly Disk[]): Disk | null {
  for (const mount of DISK_MOUNTS) {
    const found = disks.find((disk) => disk.mount === mount);
    if (found !== undefined) {
      return found;
    }
  }
  return null;
}

export type CertificateKind = 'issued' | 'pending' | 'failed' | 'none' | 'unknown';

export interface CertificateNotice {
  status: 'info' | 'warning';
  title: string;
  text: string;
  reason: string | null;
}

export interface CertificateView {
  kind: CertificateKind;
  opens: boolean;
  word: string;
  hint: string | null;
  until: string | null;
  notice: CertificateNotice | null;
}

type CertificateShape = Omit<CertificateView, 'until' | 'notice'>;

const CERTIFICATES: Readonly<Record<CertificateKind, CertificateShape>> = {
  issued: {
    kind: 'issued',
    opens: true,
    word: KEYS.certificateUntil,
    hint: KEYS.certificateRenews,
  },
  pending: { kind: 'pending', opens: false, word: KEYS.certificatePending, hint: null },
  failed: {
    kind: 'failed',
    opens: false,
    word: KEYS.certificateFailed,
    hint: KEYS.certificateAgain,
  },
  none: { kind: 'none', opens: false, word: KEYS.certificateNone, hint: null },
  unknown: { kind: 'unknown', opens: false, word: KEYS.certificateUnknown, hint: null },
};

const NOTICES: Readonly<Record<CertificateKind, Omit<CertificateNotice, 'reason'> | null>> = {
  issued: null,
  pending: {
    status: 'info',
    title: KEYS.certificatePendingTitle,
    text: KEYS.certificatePendingText,
  },
  failed: {
    status: 'warning',
    title: KEYS.certificateFailedTitle,
    text: KEYS.certificateFailedText,
  },
  none: { status: 'warning', title: KEYS.certificateNoneTitle, text: KEYS.certificateNoneText },
  unknown: {
    status: 'warning',
    title: KEYS.certificateUnknownTitle,
    text: KEYS.certificateUnknownText,
  },
};

function certificateKind(state: string | undefined): CertificateKind {
  return state === 'issued' || state === 'pending' || state === 'failed' || state === 'none'
    ? state
    : 'unknown';
}

export function certificateView(certificate: AppCertificate | null | undefined): CertificateView {
  const kind = certificateKind(certificate?.state);
  const notice = NOTICES[kind];
  return {
    ...CERTIFICATES[kind],
    until: certificate?.until ?? null,
    notice:
      notice === null
        ? null
        : { ...notice, reason: kind === 'failed' ? (certificate?.note ?? null) : null },
  };
}

export type StepId = AppStage | 'certificate';
export type StepMark = 'done' | 'now' | 'failed' | 'wait';

export interface AppStep {
  id: StepId;
  number: number;
  mark: StepMark;
  key: string;
}

export type StepSource = Pick<AppShown, 'app' | 'stage' | 'state'>;

const STEPS: readonly StepId[] = ['check', 'download', 'prepare', 'start', 'open', 'certificate'];
const PLAIN_APPS: readonly string[] = ['gitea'];
const PLAIN_STEPS: readonly StepId[] = ['download', 'prepare'];

export function stepsOf({ app, stage, state }: StepSource): AppStep[] {
  const current = stage === 'done' ? STEPS.length - 1 : STEPS.indexOf(stage);
  return STEPS.map((id, index) => {
    let mark: StepMark = index < current ? 'done' : 'wait';
    if (index === current && id !== 'certificate') {
      mark = state === 'failed' ? 'failed' : 'now';
    }
    const plain = PLAIN_APPS.includes(app) && PLAIN_STEPS.includes(id);
    return { id, number: index + 1, mark, key: `hosting.app.step.${id}${plain ? '_plain' : ''}` };
  });
}

const LIST_STEPS: Readonly<Record<string, string>> = {
  prepare: '1',
  setup: '2–3',
  start: '4',
  publish: '5',
  done: '6',
};

export function listStep(step: string): string | null {
  return Object.hasOwn(LIST_STEPS, step) ? LIST_STEPS[step] : null;
}

export type StateTone = 'success' | 'info' | 'danger' | 'muted';

export interface AppStateView {
  tone: StateTone;
  word: string;
  note: Words | null;
}

export type StateSource = Pick<AppRow, 'state' | 'step' | 'removal' | 'changedByHand'>;

export function stateView({ state, step, removal, changedByHand }: StateSource): AppStateView {
  switch (state) {
    case 'installing': {
      const at = listStep(step);
      return {
        tone: 'info',
        word: KEYS.stateInstalling,
        note: at === null ? null : { key: KEYS.stateStep, params: { step: at } },
      };
    }
    case 'running':
      return {
        tone: 'success',
        word: KEYS.stateRunning,
        note: changedByHand === true ? { key: KEYS.stateByHand } : null,
      };
    case 'failed':
      return {
        tone: 'danger',
        word: removal ? KEYS.stateUnremoved : KEYS.stateFailed,
        note: null,
      };
    case 'removing':
      return { tone: 'info', word: KEYS.stateRemoving, note: null };
    case 'kept':
      return { tone: 'muted', word: KEYS.stateKept, note: { key: KEYS.stateKeptHint } };
    default:
      return { tone: 'muted', word: state, note: null };
  }
}

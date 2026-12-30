import type { Level } from '@globalart/keel/meta';
import type { PhxIconName } from '@globalart/phoenix-ui';

export const MAIL_CHECK = 'hosting.mail.domain.check';
export const MAIL_CREATE = 'hosting.mail.domain.create';
export const MAIL_KEY = 'hosting.mail.key.get';
export const MAIL_LIST = 'hosting.mail.domain.list';
export const MAIL_RECORDS = 'hosting.mail.record.list';
export const MAIL_PUBLISH = 'publish';
export const ZONE_RECORDS = 'dns.record.list';
export const ADDRESS_LIST = 'host.address.list';
export const CHECK_BUSY = 'hosting.mail.domain.error.checking';

export const KEYS = {
  title: 'hosting.mail.check.title',
  running: 'hosting.mail.check.running',
  again: 'hosting.mail.check.again',
  now: 'hosting.mail.check.now',
  add: 'hosting.mail.check.add',
  byAdmin: 'hosting.mail.check.by_admin',
  addressNote: 'hosting.mail.check.address_note',
  addressNoteClient: 'hosting.mail.check.address_note_client',
  addressOpen: 'host.address.notice.open',
  checking: 'hosting.mail.check.sum.running',
  zoneHere: 'hosting.mail.zone.here',
  zoneElsewhere: 'hosting.mail.zone.elsewhere',
  zoneOpen: 'hosting.mail.zone.open',
  hereTitle: 'hosting.mail.record.here_title',
  hereText: 'hosting.mail.record.here_text',
  elsewhereTitle: 'hosting.mail.record.elsewhere_title',
  elsewhereText: 'hosting.mail.record.elsewhere_text',
  copyAll: 'hosting.mail.record.copy_all',
  publishedTitle: 'hosting.mail.record.published_title',
  publishedText: 'hosting.mail.record.published_text',
  hiddenTitle: 'hosting.mail.record.hidden_title',
  type: 'hosting.mail.record.type',
  name: 'hosting.mail.record.name',
  priority: 'hosting.mail.record.priority',
  value: 'hosting.mail.record.value',
  whole: 'hosting.mail.record.whole',
  copyLink: 'keel.list.copyLink',
  linkCopied: 'keel.list.linkCopied',
  linkFailed: 'keel.list.linkFailed',
  copied: 'keel.log.copied',
  copyFailed: 'keel.log.copyFailed',
  keyTitle: 'hosting.mail.key.title',
  keyState: 'hosting.mail.domain.column.state',
  keyName: 'hosting.mail.key.name',
  keySince: 'hosting.mail.key.since',
  keyKind: 'hosting.mail.key.kind',
  keyWaiting: 'hosting.mail.key.waiting',
  setupOpen: 'hosting.mail.check.dkim.setup_open',
} as const;

export const RECORD_KINDS = ['mx', 'spf', 'dkim', 'dmarc', 'ptr'] as const;
export const SKELETON_WIDTHS: Readonly<Record<string, number>> = {
  mx: 52,
  spf: 60,
  dkim: 44,
  dmarc: 28,
  ptr: 38,
};

export interface MailRecord {
  name: string;
  type: string;
  value: string;
  priority?: number | null;
}

export interface MailRecords {
  records: MailRecord[];
  zone?: string | null;
  zoneHidden?: boolean;
}

export interface Published {
  added: number;
  same: number;
  taken: number;
  full: number;
  elsewhere: number;
}

export interface MailKey {
  selector: string;
  kind: string;
  state: string;
  signingAt?: string | null;
}

export interface MailKeys {
  keys: MailKey[];
}

export interface ShownKey {
  tone: SummaryTone;
  word: string;
  details: MailKey | null;
  waiting: boolean;
}

export interface ValuePart {
  text: string;
  whole: boolean;
}

export type CheckStatus = 'ok' | 'warning' | 'error' | 'unknown';

export interface CheckRow {
  record: string;
  status: CheckStatus;
  key: string;
  params: Record<string, string>;
  found?: string | null;
}

export interface MailCheck {
  rows: CheckRow[];
}

export interface Words {
  key: string;
  params?: Record<string, unknown>;
}

export interface ShownRow {
  record: string;
  tone: CheckStatus;
  status: CheckStatus | 'admin';
  icon: PhxIconName;
  say: Words;
  found: string | null;
  add: string | null;
  missing: boolean;
  needed: MailRecord | null;
  setup: boolean;
  hint: Words | null;
}

export interface CheckContext {
  admin: boolean;
  publishable: boolean;
  records: readonly MailRecord[];
}

export type SummaryTone = 'success' | 'warning' | 'danger' | 'muted' | 'info';

export interface Summary extends Words {
  tone: SummaryTone;
}

const ICONS: Readonly<Record<CheckStatus, PhxIconName>> = {
  ok: 'circle-check',
  warning: 'triangle-alert',
  error: 'circle-alert',
  unknown: 'circle-question-mark',
};
const PREFIX = 'hosting.mail.check.';
const ADDRESS_UNKNOWN = `${PREFIX}address_unknown`;
const MISSING: Readonly<Record<string, (record: MailRecord) => boolean>> = {
  mx: (record) => record.type === 'MX',
  spf: (record) => record.type === 'TXT' && record.value.startsWith('v=spf1'),
  dkim: (record) => record.type === 'TXT' && record.name.includes('._domainkey.'),
  dmarc: (record) => record.type === 'TXT' && record.name.startsWith('_dmarc.'),
};
const DKIM_WRONG = `${PREFIX}dkim.wrong`;
const DKIM_SETUP = `${PREFIX}dkim.setup`;
const UNSIGNED: readonly string[] = [
  DKIM_SETUP,
  `${PREFIX}dkim.signer_down`,
  `${PREFIX}dkim.left_out`,
  `${PREFIX}dkim.own_filter`,
];
const CLIENT: Readonly<Record<string, string>> = {
  [`${PREFIX}ptr.missing`]: `${PREFIX}ptr.missing_client`,
  [`${PREFIX}ptr.other`]: `${PREFIX}ptr.other_client`,
};
const LONG_VALUE = 100;
const WHOLE_WORD = 24;

export function administers(level: Level | undefined): boolean {
  return level === 'admin' || level === 'owner';
}

export function allPlaced({ taken, full, elsewhere }: Published): boolean {
  return taken + full + elsewhere === 0;
}

export function valueParts(value: string): ValuePart[] {
  return value
    .split(/( +)/)
    .filter((text) => text !== '')
    .map((text) => ({ text, whole: !text.startsWith(' ') && text.length <= WHOLE_WORD }));
}

export function addressUnknown(rows: readonly CheckRow[]): boolean {
  return rows.some((row) => row.key === ADDRESS_UNKNOWN);
}

export function shownRow(row: CheckRow, context: CheckContext): ShownRow {
  const isSetup = row.key === DKIM_SETUP;
  const administrators =
    !context.admin &&
    (isSetup || (row.record === 'ptr' && (row.status === 'error' || row.status === 'warning')));
  const matches = MISSING[row.record];
  const absent = `${PREFIX}${row.record}.missing`;
  const missing = matches !== undefined && (row.key === absent || row.key === `${absent}_here`);
  const tone = administrators ? 'warning' : row.status;
  let key = row.key;
  if (key === ADDRESS_UNKNOWN) {
    key = `${PREFIX}no_address`;
  } else if (missing) {
    key = context.publishable ? `${absent}_here` : absent;
  } else if (administrators) {
    key = CLIENT[key] ?? key;
  }
  return {
    record: row.record,
    tone,
    status: administrators ? 'admin' : row.status,
    icon: ICONS[tone],
    say: { key, params: row.params },
    found: row.status === 'ok' ? null : (row.found ?? null),
    add: row.params['add'] ?? null,
    missing,
    needed:
      matches !== undefined && (missing || row.key === DKIM_WRONG)
        ? (context.records.find(matches) ?? null)
        : null,
    setup: isSetup && context.admin,
    hint: hintOf(row, administrators),
  };
}

function hintOf(row: CheckRow, administrators: boolean): Words | null {
  if (administrators) {
    return { key: KEYS.byAdmin };
  }
  switch (row.key) {
    case `${PREFIX}mx.backup`:
      return { key: `${PREFIX}mx.backup_fix`, params: row.params };
    case `${PREFIX}spf.refused`:
      return { key: `${PREFIX}one_spf` };
    default:
      return null;
  }
}

export function summaryOf(rows: readonly ShownRow[]): Summary {
  const ranked: readonly [ShownRow['status'], SummaryTone][] = [
    ['error', 'danger'],
    ['warning', 'warning'],
    ['admin', 'warning'],
    ['unknown', 'muted'],
  ];
  for (const [status, tone] of ranked) {
    const count = rows.filter((row) => row.status === status).length;
    if (count > 0) {
      return { tone, key: `${PREFIX}sum.${status}`, params: { count } };
    }
  }
  return { tone: 'success', key: `${PREFIX}sum.ok` };
}

export function shownKey(keys: readonly MailKey[], rows: readonly CheckRow[]): ShownKey {
  const key = keys[0];
  if (key === undefined) {
    return {
      tone: 'muted',
      word: 'hosting.mail.domain.signing.none',
      details: null,
      waiting: false,
    };
  }
  if (key.state !== 'signing') {
    return { tone: 'warning', word: 'hosting.mail.key.state.new', details: null, waiting: true };
  }
  return rows.some((row) => UNSIGNED.includes(row.key))
    ? { tone: 'danger', word: 'hosting.mail.domain.signing.stopped', details: key, waiting: false }
    : { tone: 'success', word: 'hosting.mail.key.state.signing', details: key, waiting: false };
}

export function isLong(value: string): boolean {
  return value.length > LONG_VALUE;
}

export function splitName(name: string, domain: string): { head: string; tail: string } {
  const tail = `.${domain}`;
  return name.endsWith(tail)
    ? { head: name.slice(0, -tail.length), tail }
    : { head: name, tail: '' };
}

export function recordLines(records: readonly MailRecord[]): string {
  return records
    .map((record) => {
      const priority =
        record.priority === null || record.priority === undefined ? [] : [record.priority];
      return [record.name, record.type, ...priority, record.value].join('\t');
    })
    .join('\n');
}

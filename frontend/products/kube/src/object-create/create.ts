import type { CallError } from '@globalart/keel/meta';
import type { Opening, Refusal, Shade } from '../object/object';
import type { Translate } from '../workload/workload';

export const CREATE = 'kube.object.create';
export const CREATE_START = 'kube.object.create.start';
export const CREATE_CHECK = 'kube.object.create.check';
export const CLUSTER_OPTIONS = 'kube.cluster.options';
export const CLUSTERS_LIMIT = 100;

export const LOST_KEYS: readonly string[] = [
  'kube.object.create.error.lost',
  'keel.error.unavailable',
  'keel.error.timeout',
  'keel.error.internal',
];

const OBJECT = 'kube.object.create';
const SECRET = 'Secret';
const VIEW = `${OBJECT}.view`;

export const CREATE_KEYS = {
  title: `${OBJECT}.title`,
  namespaceHint: `${OBJECT}.help.namespace`,
  several: `${OBJECT}.several`,
  order: `${OBJECT}.order`,
  managed: `${OBJECT}.managed`,
  warns: `${OBJECT}.warns`,
  leftOut: `${OBJECT}.left_out`,
  agreeOutcome: `${OBJECT}.outcome.agree`,
  check: `${VIEW}.check`,
  checkAgain: `${VIEW}.checkAgain`,
  clear: `${VIEW}.clear`,
  close: `${VIEW}.close`,
  editRest: `${VIEW}.editRest`,
  yaml: `${VIEW}.yaml`,
  editor: `${VIEW}.editor`,
  namespace: `${VIEW}.namespace`,
  namespacesUnread: `${VIEW}.namespacesUnread`,
  severalText: `${VIEW}.severalText`,
  cluster: `${VIEW}.cluster`,
  chooseCluster: `${VIEW}.chooseCluster`,
  clustersUnread: `${VIEW}.clustersUnread`,
  objects: `${VIEW}.objects`,
  checkedAt: `${VIEW}.checkedAt`,
  place: `${VIEW}.place`,
  line: `${VIEW}.line`,
  unnamed: `${VIEW}.unnamed`,
  consent: `${VIEW}.consent`,
  create: `${VIEW}.create`,
  createOne: `${VIEW}.createOne`,
  blocked: `${VIEW}.blocked`,
  blockedOne: `${VIEW}.blockedOne`,
  nothingYet: `${VIEW}.nothingYet`,
  takeOut: `${VIEW}.takeOut`,
  passed: `${VIEW}.passed`,
  passedOne: `${VIEW}.passedOne`,
  passedConsent: `${VIEW}.passedConsent`,
  exists: `${VIEW}.exists`,
  existsWhole: `${VIEW}.existsWhole`,
  existsText: `${VIEW}.existsText`,
  existsTextSent: `${VIEW}.existsTextSent`,
  openNamed: `${VIEW}.openNamed`,
  openIt: `${VIEW}.openIt`,
  openItRest: `${VIEW}.openItRest`,
  lost: `${VIEW}.lost`,
  lostText: `${VIEW}.lostText`,
  allCreated: `${VIEW}.allCreated`,
  oneCreated: `${VIEW}.oneCreated`,
  partly: `${VIEW}.partly`,
  stays: `${VIEW}.stays`,
  refused: `${VIEW}.stop.refused`,
  refusedLast: `${VIEW}.stop.refusedLast`,
  stopExists: `${VIEW}.stop.exists`,
  stopLost: `${VIEW}.stop.lost`,
  stopLostLast: `${VIEW}.stop.lostLast`,
  stopUnsent: `${VIEW}.stop.unsent`,
  stopOther: `${VIEW}.stop.other`,
  stopLast: `${VIEW}.stop.last`,
  object: `${VIEW}.column.object`,
  namespaceColumn: `${VIEW}.column.namespace`,
  result: `${VIEW}.column.result`,
  details: `${VIEW}.column.details`,
  open: `${VIEW}.open`,
  toast: `${VIEW}.toast`,
  discardTitle: `${VIEW}.discardTitle`,
  discardText: `${VIEW}.discardText`,
  discard: `${VIEW}.discard`,
  leaveTitle: `${VIEW}.leaveTitle`,
  leaveText: `${VIEW}.leaveText`,
  leave: `${VIEW}.leave`,
} as const;

export type Outcome =
  'ready' | 'later' | 'exists' | 'refused' | 'closed' | 'unchecked' | 'created' | 'unsent' | 'lost';

export interface ClusterRef {
  id: string;
  name: string;
}

export interface CreateLimits {
  objects: number;
  kib: number;
}

export interface CreateStarted {
  cluster: ClusterRef;
  text: string;
  namespace: string | null;
  refusal: Refusal | null;
  limits: CreateLimits;
}

export interface ObjectRisk {
  code: string;
  container?: string | null;
}

export interface ObjectReason {
  path: string;
  text: string;
}

export interface MadeObject {
  line: number;
  endLine: number;
  kind: string;
  namespace: string | null;
  name: string;
  outcome: Outcome;
  error: string | null;
  reason: string | null;
  reasons: ObjectReason[];
  warnings: string[];
  risks: ObjectRisk[];
  manager: string | null;
  leftOut: string[];
  open: Opening | null;
}

export interface ObjectsMade {
  created: number;
  objects: MadeObject[];
  checkedAt: string;
}

export type CreateProblem = { kind: 'lost' } | { kind: 'failed'; error: CallError };

export interface Note {
  tone: Shade;
  path: string | null;
  text: string;
  loud: boolean;
  open: Opening | null;
}

export interface ObjectItem {
  line: number;
  title: string;
  status: string;
  tone: Shade;
  place: string;
  notes: Note[];
}

export interface ResultRow {
  line: number;
  title: string;
  namespace: string | null;
  status: string;
  tone: Shade;
  notes: Note[];
  muted: boolean;
  open: Opening | null;
}

export interface Told {
  bold: string;
  text: string;
}

export interface Blocked extends Told {
  open: Opening | null;
  name: string;
}

export interface Summary extends Told {
  status: 'success' | 'warning';
}

const TONES: Readonly<Record<Outcome, Shade>> = {
  ready: 'success',
  later: 'neutral',
  exists: 'danger',
  refused: 'danger',
  closed: 'danger',
  unchecked: 'warning',
  created: 'success',
  unsent: 'neutral',
  lost: 'warning',
};

const NAMED_RISKS: ReadonlySet<string> = new Set([
  'privileged',
  'all_capabilities',
  'sys_admin',
  'host_process',
]);

function isPassed({ outcome }: MadeObject): boolean {
  return outcome === 'ready' || outcome === 'later';
}

function isRisky({ risks, manager }: MadeObject): boolean {
  return risks.length > 0 || !!manager;
}

export function needsConsent({ objects }: ObjectsMade): boolean {
  return objects.some(isRisky);
}

export function isCreatable({ objects }: ObjectsMade): boolean {
  return objects.length > 0 && objects.every(isPassed);
}

export function isAllCreated({ created, objects }: ObjectsMade): boolean {
  return created === objects.length;
}

export function isStayed({ created, objects }: ObjectsMade): boolean {
  return (
    created === 0 && !objects.some(({ outcome }) => outcome === 'unsent' || outcome === 'lost')
  );
}

export function restOf(sent: string, objects: readonly MadeObject[]): string {
  const lines = sent.split('\n');
  return objects
    .filter(({ outcome }) => outcome !== 'created')
    .sort((left, right) => left.line - right.line)
    .map(({ line, endLine }) => lines.slice(line - 1, endLine).join('\n'))
    .join('\n---\n');
}

export function titleOf({ kind, name }: MadeObject, t: Translate): string {
  return [kind, name].filter(Boolean).join(' ') || t(CREATE_KEYS.unnamed);
}

function statusOf(object: MadeObject, t: Translate): [string, Shade] {
  if (object.outcome === 'ready' && isRisky(object)) {
    return [t(CREATE_KEYS.agreeOutcome), 'warning'];
  }
  return [t(`${OBJECT}.outcome.${object.outcome}`), TONES[object.outcome]];
}

function riskText({ code, container }: ObjectRisk, t: Translate): string {
  const key = `${OBJECT}.risk.${code}`;
  return NAMED_RISKS.has(code) && !container ? t(`${key}_unnamed`) : t(key, { container });
}

function note(tone: Shade, text: string, rest: Partial<Note> = {}): Note {
  return { tone, text, path: null, loud: false, open: null, ...rest };
}

function reasonNotes({ outcome, reason, reasons }: MadeObject): Note[] {
  const tone = TONES[outcome];
  if (reasons.length > 0) {
    return reasons.map(({ path, text }) => note(tone, text, { path: path || null }));
  }
  return reason ? [note(tone, reason)] : [];
}

function warningNotes({ kind, warnings }: MadeObject, t: Translate): Note[] {
  return warnings.map((text) =>
    note('warning', kind === SECRET ? text : t(CREATE_KEYS.warns, { text })),
  );
}

export function objectItem(object: MadeObject, t: Translate): ObjectItem {
  const { line, namespace, manager, leftOut, open, outcome } = object;
  const [status, tone] = statusOf(object, t);
  const reasons =
    outcome === 'exists' && open !== null
      ? [note('danger', t(CREATE_KEYS.openItRest), { open })]
      : reasonNotes(object);
  return {
    line,
    title: titleOf(object, t),
    status,
    tone,
    place: namespace ? t(CREATE_KEYS.place, { namespace, line }) : t(CREATE_KEYS.line, { line }),
    notes: [
      ...reasons,
      ...object.risks.map((risk) => note('warning', riskText(risk, t), { loud: true })),
      ...(manager ? [note('warning', t(CREATE_KEYS.managed, { manager }), { loud: true })] : []),
      ...warningNotes(object, t),
      ...(leftOut.length > 0
        ? [note('neutral', t(CREATE_KEYS.leftOut, { paths: leftOut.join(', ') }))]
        : []),
    ],
  };
}

export function resultRow(object: MadeObject, t: Translate): ResultRow {
  const [status, tone] = statusOf(object, t);
  return {
    line: object.line,
    title: titleOf(object, t),
    namespace: object.namespace,
    status,
    tone,
    notes: [...reasonNotes(object), ...warningNotes(object, t)],
    muted: object.outcome === 'unsent',
    open: object.open,
  };
}

export function passedText(made: ObjectsMade, t: Translate): string {
  if (!isCreatable(made)) {
    return '';
  }
  if (needsConsent(made)) {
    return t(CREATE_KEYS.passedConsent);
  }
  const count = made.objects.length;
  return count === 1 ? t(CREATE_KEYS.passedOne) : t(CREATE_KEYS.passed, { count });
}

export function blockedBanner(made: ObjectsMade, sent: boolean, t: Translate): Blocked | null {
  const blocked = made.objects.filter((object) => !isPassed(object));
  if (blocked.length === 0) {
    return null;
  }
  const [first] = blocked;
  if (blocked.length === 1 && first.outcome === 'exists') {
    const object = titleOf(first, t);
    const { namespace, name, open } = first;
    return {
      bold: namespace
        ? t(CREATE_KEYS.exists, { object, namespace })
        : t(CREATE_KEYS.existsWhole, { object }),
      text: t(sent ? CREATE_KEYS.existsTextSent : CREATE_KEYS.existsText),
      open,
      name,
    };
  }
  const total = made.objects.length;
  const taken = blocked.some(({ outcome }) => outcome === 'exists');
  const again = taken ? t(CREATE_KEYS.takeOut) : '';
  return {
    bold:
      total === 1
        ? t(CREATE_KEYS.blockedOne)
        : t(CREATE_KEYS.blocked, { count: blocked.length, total }),
    text: sent ? again : t(CREATE_KEYS.nothingYet),
    open: null,
    name: '',
  };
}

function stopKey(outcome: Outcome, more: boolean): string {
  if (outcome === 'lost') {
    return more ? CREATE_KEYS.stopLost : CREATE_KEYS.stopLostLast;
  }
  if (outcome === 'refused') {
    return more ? CREATE_KEYS.refused : CREATE_KEYS.refusedLast;
  }
  if (!more) {
    return CREATE_KEYS.stopLast;
  }
  if (outcome === 'unsent') {
    return CREATE_KEYS.stopUnsent;
  }
  return outcome === 'exists' ? CREATE_KEYS.stopExists : CREATE_KEYS.stopOther;
}

export function summaryBanner(made: ObjectsMade, t: Translate): Summary {
  const { created, objects } = made;
  const total = objects.length;
  if (isAllCreated(made)) {
    const bold =
      total === 1 ? t(CREATE_KEYS.oneCreated) : t(CREATE_KEYS.allCreated, { count: total });
    return { status: 'success', bold, text: '' };
  }
  const at = objects.findIndex(({ outcome }) => outcome !== 'created');
  const stopper = objects[at];
  const more = objects.slice(at + 1).some(({ outcome }) => outcome === 'unsent');
  const stopped = t(stopKey(stopper.outcome, more), { object: titleOf(stopper, t) });
  const unknown = created === 0 && objects.some(({ outcome }) => outcome === 'lost');
  return {
    status: 'warning',
    bold: unknown ? t(CREATE_KEYS.lost) : t(CREATE_KEYS.partly, { created, total }),
    text: created > 0 ? `${stopped} ${t(CREATE_KEYS.stays)}` : stopped,
  };
}

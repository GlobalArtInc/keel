import { KeelCallError, type CallOptions, type KeelClient } from '@globalart/keel/client';
import { rootOf, unreachable } from '@globalart/keel/forms';
import type { CallError, Envelope, FieldError } from '@globalart/keel/meta';
import { firstValueFrom } from 'rxjs';

import type { FoundNamespace } from '../shared/namespaces';

export const CLUSTER_CREATE = 'kube.cluster.create';
export const CLUSTER_CHECK = 'kube.cluster.check';
export const CLUSTER_MANIFEST = 'kube.cluster.manifest';
export const MANIFEST_DEBOUNCE_MS = 400;
export const MANIFEST_FILE = 'keel-access.yaml';
export const DOCUMENT_MAX = 256 << 10;
export const NAME_MAX = 64;
export const RIGHT_REASON = 'kube.cluster.error.right';
export const CHOICE_ERROR = 'kube.cluster.error.choice';
export const FILE_TOO_LARGE_ERROR = 'kube.cluster.error.file.too_large';
export const FILE_UNREADABLE_ERROR = 'kube.cluster.error.file.unreadable';
export const MANAGER_PREFIX = 'kube.workload.manager.';

const SCREEN = 'kube.cluster.connect';

export const KEYS = {
  title: `${SCREEN}.title`,
  cluster: `${SCREEN}.cluster`,
  name: `${SCREEN}.name`,
  address: `${SCREEN}.address`,
  addressHint: `${SCREEN}.addressHint`,
  addressFromFile: `${SCREEN}.addressFromFile`,
  way: `${SCREEN}.way`,
  wayAccount: `${SCREEN}.wayAccount`,
  wayFile: `${SCREEN}.wayFile`,
  wayHint: `${SCREEN}.wayHint`,
  may: `${SCREEN}.may`,
  rights: `${SCREEN}.rights`,
  rightsView: `${SCREEN}.rightsView`,
  rightsWork: `${SCREEN}.rightsWork`,
  rightsFull: `${SCREEN}.rightsFull`,
  workHint: 'kube.cluster.access.workHint',
  namespaces: `${SCREEN}.namespaces`,
  namespacesHint: `${SCREEN}.namespacesHint`,
  secrets: `${SCREEN}.secrets`,
  secretsShow: `${SCREEN}.secretsShow`,
  secretsHint: `${SCREEN}.secretsHint`,
  secretsWarning: `${SCREEN}.secretsWarning`,
  terminal: `${SCREEN}.terminal`,
  terminalShow: 'kube.cluster.terminal',
  terminalHint: `${SCREEN}.terminalHint`,
  terminalWarning: `${SCREEN}.terminalWarning`,
  apply: `${SCREEN}.apply`,
  file: `${SCREEN}.file`,
  fileHint: `${SCREEN}.fileHint`,
  copy: `${SCREEN}.copy`,
  copied: `${SCREEN}.copied`,
  copyFailed: `${SCREEN}.copyFailed`,
  copyCommand: `${SCREEN}.copyCommand`,
  download: `${SCREEN}.download`,
  command: `${SCREEN}.command`,
  token: `${SCREEN}.token`,
  showToken: `${SCREEN}.showToken`,
  showTokenHint: `${SCREEN}.showTokenHint`,
  answer: `${SCREEN}.answer`,
  answerHint: `${SCREEN}.answerHint`,
  kubeconfig: `${SCREEN}.kubeconfig`,
  kubeconfigHint: `${SCREEN}.kubeconfigHint`,
  chooseFile: `${SCREEN}.chooseFile`,
  context: `${SCREEN}.context`,
  check: `${SCREEN}.check`,
  checkAgain: `${SCREEN}.checkAgain`,
  checking: `${SCREEN}.checking`,
  what: `${SCREEN}.what`,
  result: `${SCREEN}.result`,
  answers: `${SCREEN}.row.answers`,
  certificate: `${SCREEN}.row.certificate`,
  change: `${SCREEN}.row.change`,
  changeAll: `${SCREEN}.row.changeAll`,
  seeSecrets: `${SCREEN}.row.secrets`,
  openTerminal: `${SCREEN}.row.terminal`,
  metrics: `${SCREEN}.row.metrics`,
  yes: `${SCREEN}.result.yes`,
  yesVersion: `${SCREEN}.result.yesVersion`,
  applyAgain: `${SCREEN}.result.applyAgain`,
  asChosen: `${SCREEN}.result.asChosen`,
  no: `${SCREEN}.result.no`,
  noBecause: `${SCREEN}.result.noBecause`,
  unknown: `${SCREEN}.result.unknown`,
  unknownBecause: `${SCREEN}.result.unknownBecause`,
  found: `${SCREEN}.found`,
  nodes: `${SCREEN}.nodes`,
  workloads: `${SCREEN}.workloads`,
  managed: `${SCREEN}.managed`,
  managedBy: `${SCREEN}.managedBy`,
  managedNone: `${SCREEN}.managedNone`,
  foundNamespaces: `${SCREEN}.foundNamespaces`,
  foundSystem: `${SCREEN}.foundSystem`,
  connect: `${SCREEN}.connect`,
  cancel: `${SCREEN}.cancel`,
  later: `${SCREEN}.later`,
} as const;

export type Way = 'account' | 'kubeconfig';

export type Rights = 'view' | 'work' | 'full';

export type Reach = 'all' | 'named';

export interface Grant {
  access: Rights;
  namespaces: string[];
  secrets: boolean;
  terminal: boolean;
}

export interface Manifest {
  manifest: string;
  applyCommand: string;
  tokenCommand: string;
}

export interface ContextRow {
  name: string;
  current: boolean;
  server: string | null;
  reasons: string[];
}

export type Subject = 'answers' | 'certificate' | 'change' | 'secrets' | 'terminal' | 'metrics';

export type Verdict = 'yes' | 'no' | 'as_chosen' | 'unknown';

export interface CheckRow {
  check: Subject;
  namespace: string | null;
  result: Verdict;
  reason: string | null;
  version: string | null;
}

export interface Managed {
  manager: string;
  workloads: number;
}

export interface Found {
  nodes: number | null;
  workloads: number | null;
  managers: Managed[] | null;
  namespaces?: FoundNamespace[] | null;
}

export interface Checked {
  server: string | null;
  contexts: ContextRow[];
  checks: CheckRow[];
  found: Found | null;
}

export type CheckState =
  | { phase: 'idle' }
  | { phase: 'running' }
  | { phase: 'done'; server: string | null; checks: CheckRow[]; found: Found | null };

export type Tone = 'success' | 'warning' | 'danger' | 'muted';

export interface CheckLine {
  id: string;
  label: string;
  labelParams: Record<string, unknown>;
  result: CheckRow | null;
}

export function chosenContext(rows: readonly ContextRow[], name: string): ContextRow | undefined {
  if (name !== '') {
    return rows.find((row) => row.name === name);
  }
  return rows.length === 1 ? rows[0] : undefined;
}

export const PLACES = [
  'name',
  'server',
  'namespaces',
  'answer',
  'kubeconfig',
  'context',
  'reads',
] as const;

export type Place = (typeof PLACES)[number];

export interface Refusal<P extends string = Place> {
  placed: Partial<Record<P, FieldError>>;
  general: FieldError[];
}

export const NO_REFUSAL: Refusal<never> = { placed: {}, general: [] };

export function refusalOf<P extends string>(error: CallError, shown: readonly P[]): Refusal<P> {
  const fields: FieldError[] = error.fields?.length ? error.fields : [{ path: '' }];
  const refusal: Refusal<P> = { placed: {}, general: [] };
  for (const field of fields) {
    const finding: FieldError =
      field.code || field.key
        ? field
        : { ...field, code: error.code, key: error.key, params: field.params ?? error.params };
    const place = shown.find((name) => name === rootOf(finding.path));
    if (place === undefined) {
      refusal.general.push(finding);
    } else {
      refusal.placed[place] ??= finding;
    }
  }
  return refusal;
}

export function placedTexts<P extends string>(
  placed: Partial<Record<P, FieldError>>,
  places: readonly P[],
  t: (key: string, params?: Record<string, unknown>) => string,
): Partial<Record<P, string>> {
  const texts: Partial<Record<P, string>> = {};
  for (const place of places) {
    const finding = placed[place];
    if (finding !== undefined) {
      texts[place] = t(finding.key ?? finding.code ?? '', finding.params);
    }
  }
  return texts;
}

export function revealRefusal(root: HTMLElement, field: string | undefined): void {
  if (field === undefined) {
    root.querySelector('keel-findings')?.scrollIntoView({ block: 'nearest' });
    return;
  }
  root
    .querySelector(`[data-field="${field}"]`)
    ?.querySelector<HTMLElement>('input:not([type="file"]), textarea')
    ?.focus();
}

function line(row: Pick<CheckRow, 'check' | 'namespace'>, result: CheckRow | null): CheckLine {
  const id = `${row.check}:${row.namespace ?? ''}`;
  const labels: Record<Subject, string> = {
    answers: KEYS.answers,
    certificate: KEYS.certificate,
    change: row.namespace === null ? KEYS.changeAll : KEYS.change,
    secrets: KEYS.seeSecrets,
    terminal: KEYS.openTerminal,
    metrics: KEYS.metrics,
  };
  return { id, label: labels[row.check], labelParams: { namespace: row.namespace }, result };
}

export function checkLines(grant: Grant, state: CheckState): CheckLine[] {
  if (state.phase === 'done') {
    return state.checks.map((row) => line(row, row));
  }
  const names = [...new Set(grant.namespaces.map((name) => name.trim()))].sort();
  const places: (string | null)[] = names.length === 0 ? [null] : names;
  return [
    { check: 'answers' as const, namespace: null },
    { check: 'certificate' as const, namespace: null },
    ...places.map((namespace) => ({ check: 'change' as const, namespace })),
    { check: 'secrets' as const, namespace: null },
    ...(grant.terminal ? [{ check: 'terminal' as const, namespace: null }] : []),
    { check: 'metrics' as const, namespace: null },
  ].map((row) => line(row, null));
}

export function toneOf(row: CheckRow): Tone {
  switch (row.result) {
    case 'yes':
    case 'as_chosen':
      return 'success';
    case 'no':
      return row.check === 'answers' || row.check === 'certificate' ? 'danger' : 'warning';
    case 'unknown':
      return 'muted';
  }
}

export function resultText(
  row: CheckRow,
  t: (key: string, params?: Record<string, unknown>) => string,
): string {
  switch (row.result) {
    case 'yes':
      return row.version === null ? t(KEYS.yes) : t(KEYS.yesVersion, { version: row.version });
    case 'as_chosen':
      return t(KEYS.asChosen);
    case 'no':
      if (row.reason === RIGHT_REASON) {
        return t(KEYS.applyAgain);
      }
      return row.reason === null ? t(KEYS.no) : t(KEYS.noBecause, { reason: t(row.reason) });
    case 'unknown':
      return row.reason === null
        ? t(KEYS.unknown)
        : t(KEYS.unknownBecause, { reason: t(row.reason) });
  }
}

export function callErrorOf(error: unknown): CallError {
  return error instanceof KeelCallError ? error.error : unreachable(error);
}

export async function ask<T>(
  client: KeelClient,
  func: string,
  params: object,
  options?: CallOptions,
): Promise<T> {
  const envelope = await firstValueFrom(client.call<T>(func, params, options)).catch(
    (error: unknown): Envelope<T> => ({ ok: false, error: unreachable(error) }),
  );
  if (!envelope.ok) {
    throw new KeelCallError(envelope.error);
  }
  return envelope.data;
}

export function readText(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error);
    reader.readAsText(file);
  });
}

export class KubeFileIntake {
  private sequence = 0;

  constructor(
    private readonly taken: (text: string) => void,
    private readonly refused: (key: string) => void,
  ) {}

  forget(): void {
    this.sequence += 1;
  }

  async pick(event: Event): Promise<void> {
    const input = event.target as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (file === undefined) {
      return;
    }
    if (file.size > DOCUMENT_MAX) {
      this.refused(FILE_TOO_LARGE_ERROR);
      return;
    }
    const sequence = ++this.sequence;
    try {
      const text = await readText(file);
      if (sequence === this.sequence) {
        this.taken(text);
      }
    } catch {
      this.refused(FILE_UNREADABLE_ERROR);
    }
  }
}

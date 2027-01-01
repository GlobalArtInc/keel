import type { KeelDates } from '@globalart/keel/client';
import { DATE, TIME, moment, today } from '../shared/time';
import {
  KEYS,
  type EventView,
  type ImageView,
  type LogChoice,
  type PodView,
  type ResourcesView,
  type StrategyView,
  type Tone,
  type Translate,
  type TroubleView,
  type VersionView,
  type WorkloadPage,
} from './workload';

export { moment };

export interface Wrong {
  before: string;
  pod: string;
  after: string;
  hint: string | null;
  detail: string | null;
  logs: LogChoice | null;
}

export interface PodState {
  text: string;
  tone: Tone;
}

export interface SpecRow {
  id: string;
  label: string;
  lines: string[];
}

const POD_MARK = '\u0000pod\u0000';
const KIB = 1024;
const BINARY: Readonly<Record<string, string>> = {
  Ki: 'KiB',
  Mi: 'MiB',
  Gi: 'GiB',
  Ti: 'TiB',
  Pi: 'PiB',
  Ei: 'EiB',
};
const DECIMAL: Readonly<Record<string, string>> = {
  k: 'kB',
  M: 'MB',
  G: 'GB',
  T: 'TB',
  P: 'PB',
  E: 'EB',
};
const LOGGED_TROUBLES: readonly string[] = ['out_of_memory', 'crash_loop', 'probe'];
const CRASHED_TROUBLES: readonly string[] = ['out_of_memory', 'crash_loop'];
const POD_TROUBLES: readonly string[] = [
  'image_pull',
  'container_config',
  'crash_loop',
  'out_of_memory',
  'no_room',
  'probe',
];

export function momentAt(iso: string, dates: KeelDates, t: Translate): string {
  const time = dates.format(iso, TIME);
  return today(iso, dates)
    ? t(KEYS.todayAt, { time })
    : t(KEYS.dateAt, { date: dates.format(iso, DATE), time });
}

export function duration(seconds: number, t: Translate): string {
  const [unit, size] =
    seconds % 3600 === 0 ? ['hours', 3600] : seconds % 60 === 0 ? ['minutes', 60] : ['seconds', 1];
  const count = seconds / Number(size);
  return t(`kube.workload.view.duration.${unit}${count === 1 ? 'One' : ''}`, { count });
}

function rounded(value: number, digits: number, locale: string): string {
  return new Intl.NumberFormat(locale, { maximumFractionDigits: digits }).format(value);
}

export function bytes(value: number, locale: string): string {
  if (value < KIB * KIB) {
    return `${rounded(value / KIB, 0, locale)} KiB`;
  }
  if (value < KIB * KIB * KIB) {
    return `${rounded(value / KIB / KIB, 0, locale)} MiB`;
  }
  return `${rounded(value / KIB / KIB / KIB, 1, locale)} GiB`;
}

export function memory(quantity: string, locale: string): string {
  const found = /^(\d+(?:\.\d+)?)(Ki|Mi|Gi|Ti|Pi|Ei|k|M|G|T|P|E)?$/.exec(quantity);
  if (found === null) {
    return quantity;
  }
  const [, amount, suffix] = found;
  if (suffix === undefined) {
    return bytes(Number(amount), locale);
  }
  return `${rounded(Number(amount), 2, locale)} ${BINARY[suffix] ?? DECIMAL[suffix]}`;
}

export function cpu(quantity: string, locale: string, t: Translate): string {
  const found = /^(\d+(?:\.\d+)?)(m)?$/.exec(quantity);
  if (found === null) {
    return quantity;
  }
  const value = Number(found[1]) / (found[2] === 'm' ? 1000 : 1);
  return t(value > 1 ? KEYS.cores : KEYS.core, { value: rounded(value, 3, locale) });
}

export function repository(image: string): string {
  const [named] = image.split('@');
  const slash = named.lastIndexOf('/');
  const colon = named.indexOf(':', slash + 1);
  return colon < 0 ? named : named.slice(0, colon);
}

export function gitLink(address: string | null): string | null {
  if (address === null || !address.startsWith('https://')) {
    return null;
  }
  try {
    const url = new URL(address);
    return url.protocol === 'https:' && url.username === '' && url.password === ''
      ? url.href
      : null;
  } catch {
    return null;
  }
}

export function shownAddress(address: string): string {
  return address.replace(/^[a-z][a-z0-9+.-]*:\/\//i, '').replace(/^[^/]*@/, '');
}

export function previousVersion(versions: readonly VersionView[]): VersionView | null {
  const current = versions.find((version) => version.current);
  if (current === undefined) {
    return null;
  }
  let found: VersionView | null = null;
  for (const version of versions) {
    if (version.number < current.number && (found === null || version.number > found.number)) {
      found = version;
    }
  }
  return found;
}

export function versionText(images: readonly ImageView[]): string {
  return images.map((image) => image.version ?? image.image).join(', ');
}

function readyTone({ live, status, ready }: WorkloadPage): Tone {
  if (!live) {
    return 'muted';
  }
  if (status === 'ready') {
    return 'success';
  }
  return status === 'failed' && ready === 0 ? 'danger' : 'warning';
}

export function readiness(page: WorkloadPage, t: Translate): PodState {
  switch (page.status) {
    case 'ready':
    case 'progress':
    case 'failed':
      return {
        text: t(KEYS.ready, { ready: page.ready, wanted: page.wanted }),
        tone: readyTone(page),
      };
    default:
      return { text: t(`kube.workload.status.${page.status}`), tone: 'muted' };
  }
}

export function podState(pod: PodView, t: Translate): PodState {
  const named = (name: string, tone: Tone): PodState => ({
    text: t(`kube.workload.view.podState.${name}`),
    tone,
  });
  if (pod.trouble !== null && POD_TROUBLES.includes(pod.trouble)) {
    return named(pod.trouble, pod.trouble === 'probe' ? 'warning' : 'danger');
  }
  if (pod.closing) {
    return named('closing', 'muted');
  }
  switch (pod.phase) {
    case 'Running':
      return pod.ready ? named('running', 'success') : named('notReady', 'warning');
    case 'Pending':
      return named('pending', 'warning');
    case 'Succeeded':
      return named('done', 'muted');
    case 'Failed':
      return named('failed', 'danger');
    default:
      return { text: pod.phase, tone: 'muted' };
  }
}

export function mainContainer<T extends { init: boolean; ready: boolean }>(pod: {
  containers: readonly T[];
}): T | undefined {
  const main = pod.containers.filter((container) => !container.init);
  return main.find((container) => !container.ready) ?? main[0] ?? pod.containers[0];
}

function troubledLogs(page: WorkloadPage, trouble: TroubleView): LogChoice | null {
  const pod = page.pods.find((candidate) => candidate.name === trouble.pod);
  if (pod === undefined || !LOGGED_TROUBLES.includes(trouble.key)) {
    return null;
  }
  const container =
    pod.containers.find((candidate) => candidate.name === trouble.container) ?? mainContainer(pod);
  if (container === undefined) {
    return null;
  }
  return {
    pod: pod.name,
    container: container.name,
    previous:
      CRASHED_TROUBLES.includes(trouble.key) &&
      container.restarts > 0 &&
      container.state !== 'ended',
  };
}

function limitOf(
  resources: readonly ResourcesView[],
  container: string | undefined,
): string | null {
  const found =
    container === undefined && resources.length === 1
      ? resources[0]
      : resources.find((entry) => entry.container === container);
  return found?.memoryLimit ?? null;
}

export function wrongOf(page: WorkloadPage, dates: KeelDates, t: Translate): Wrong | null {
  const trouble = page.troubles[0];
  if (trouble === undefined) {
    return null;
  }
  const logs = troubledLogs(page, trouble);
  const say = (
    key: string,
    params: Record<string, unknown>,
    hint: string | null,
    detail: string | null = null,
  ): Wrong => {
    const [before, after = ''] = t(key, { ...params, pod: POD_MARK }).split(POD_MARK);
    return {
      before,
      pod: trouble.pod,
      after,
      hint: hint === null ? null : t(hint),
      detail,
      logs,
    };
  };
  switch (trouble.key) {
    case 'out_of_memory': {
      const quantity = limitOf(page.resources, trouble.container ?? logs?.container);
      const hint = page.manager === null ? KEYS.oomHint : KEYS.oomHintGit;
      if (quantity === null) {
        return say(KEYS.oomUnknown, {}, hint);
      }
      const limit = memory(quantity, dates.locale());
      if (trouble.since === null || trouble.restarts < 1) {
        return say(KEYS.oom, { limit }, hint);
      }
      return say(
        trouble.restarts === 1 ? KEYS.oomSinceOnce : KEYS.oomSince,
        { limit, count: trouble.restarts, since: moment(trouble.since, dates) },
        hint,
      );
    }
    case 'image_pull':
      return say(KEYS.imagePull, {}, KEYS.imagePullHint);
    case 'container_config':
      return say(KEYS.containerConfig, { container: trouble.container ?? '' }, null, trouble.text);
    case 'crash_loop':
      return say(
        trouble.restarts > 1 ? KEYS.crashLoopCount : KEYS.crashLoop,
        { count: trouble.restarts },
        KEYS.crashHint,
      );
    case 'no_room':
      return say(KEYS.noRoom, {}, KEYS.noRoomHint);
    case 'probe':
      return say(KEYS.probe, {}, null);
    default:
      return null;
  }
}

function amounts(
  request: string | null,
  limit: string | null,
  shown: (quantity: string) => string,
  t: Translate,
): string {
  const asked = request === null ? t(KEYS.nothingAsked) : t(KEYS.asked, { value: shown(request) });
  const most = limit === null ? t(KEYS.noLimit) : t(KEYS.atMost, { value: shown(limit) });
  return `${asked}, ${most}`;
}

function replaced(strategy: StrategyView, t: Translate): string {
  const { way, maxSurge: surge, maxUnavailable: unavailable } = strategy;
  switch (way) {
    case 'Recreate':
      return t(KEYS.allAtOnce);
    case 'OnDelete':
      return t(KEYS.onDelete);
    case 'RollingUpdate':
      if ((surge === null && unavailable === '1') || (surge === '1' && unavailable === '0')) {
        return t(KEYS.oneAtATime);
      }
      return surge !== null && unavailable !== null
        ? t(KEYS.graduallyLimits, { surge, unavailable })
        : t(KEYS.gradually);
    default:
      return way;
  }
}

export function specRows(page: WorkloadPage, dates: KeelDates, t: Translate): SpecRow[] {
  const rows: SpecRow[] = [];
  const add = (id: string, label: string, lines: string[]): void => {
    if (lines.length > 0) {
      rows.push({ id, label: t(label), lines });
    }
  };
  const locale = dates.locale();
  add(
    'image',
    KEYS.image,
    page.images.map((image) => repository(image.image)),
  );
  const version = page.images.flatMap((image) => (image.version === null ? [] : [image.version]));
  if (version.length > 0) {
    const text = version.join(', ');
    add('version', KEYS.version, [
      page.changedAt === null
        ? text
        : t(KEYS.since, { version: text, when: momentAt(page.changedAt, dates, t) }),
    ]);
  }
  const before = previousVersion(page.versions);
  add('before', KEYS.before, before === null ? [] : [versionText(before.images)]);
  const each = (line: (entry: ResourcesView) => string): string[] =>
    page.resources.map((entry) =>
      page.resources.length > 1 ? `${entry.container}: ${line(entry)}` : line(entry),
    );
  add(
    'memory',
    KEYS.memoryForPod,
    each((entry) =>
      amounts(entry.memoryRequest, entry.memoryLimit, (value) => memory(value, locale), t),
    ),
  );
  add(
    'cpu',
    KEYS.cpuForPod,
    each((entry) => amounts(entry.cpuRequest, entry.cpuLimit, (value) => cpu(value, locale, t), t)),
  );
  add('replaced', KEYS.replaced, page.strategy === null ? [] : [replaced(page.strategy, t)]);
  return rows;
}

export function eventText(event: EventView, workload: string, t: Translate): string {
  const said = event.text === '' ? event.reason : event.text;
  const text = event.count > 1 ? t(KEYS.repeated, { text: said, count: event.count }) : said;
  if (event.name === workload) {
    return text;
  }
  const suffix = event.name.slice(event.name.lastIndexOf('-') + 1);
  const short =
    event.kind === 'Pod' && event.name.startsWith(`${workload}-`) && suffix.length >= 4
      ? suffix
      : event.name;
  return `${short}: ${text}`;
}

const LABEL_MAX = 14;
const NUMBERED = /-\d+$/;

function shortened(name: string): string {
  return name.length > LABEL_MAX ? `…${name.slice(1 - LABEL_MAX)}` : name;
}

export function podLabels(names: readonly string[]): Map<string, string> {
  const ends = new Map(
    names
      .filter((name) => !NUMBERED.test(name))
      .map((name) => [name, name.slice(name.lastIndexOf('-') + 1)]),
  );
  const seen = [...ends.values()];
  return new Map(
    names.map((name) => {
      const end = ends.get(name);
      const own = end !== undefined && seen.indexOf(end) === seen.lastIndexOf(end);
      return [name, shortened(own ? end : name)];
    }),
  );
}

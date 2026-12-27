import type { KeelDates } from '@globalart/keel/client';
import { podsShownText, shownText } from '../shared/showing';
import type { Tone, Translate } from '../workload/workload';
import {
  KEYS,
  type AccountView,
  type ClusterEvent,
  type ClusterPage,
  type ClusterPart,
  type LoadLine,
  type LoadPoint,
  type Missing,
} from './cluster';

export interface StatusText {
  text: string;
  tone: Tone;
}

export type AccessState = 'yes' | 'waiting' | 'refused' | 'unchecked' | 'extra' | 'no';

export interface AccessRow {
  id: string;
  label: string;
  state: AccessState;
}

export interface FactRow {
  id: string;
  label: string;
  lines: string[];
  tone: Tone | null;
  denied: boolean;
}

export interface LoadSeries {
  line: LoadLine;
  values: number[];
}

export interface Measured {
  times: string[];
  series: LoadSeries[];
  since: string | null;
  gaps: boolean;
}

const LINES: readonly LoadLine[] = ['cpu', 'memory'];
export const CERTIFICATE: Intl.DateTimeFormatOptions = {
  month: 'short',
  day: 'numeric',
  year: 'numeric',
};

export function percent(share: number): string {
  return `${Math.round(share * 100)}\u00a0%`;
}

export function address(server: string): string {
  try {
    const url = new URL(server);
    return url.port === '6443' || url.port === '' ? url.hostname : url.host;
  } catch {
    return server;
  }
}

export function missing(page: ClusterPage, part: ClusterPart): Missing | null {
  if (page.denied.includes(part)) {
    return 'denied';
  }
  if (page.silent) {
    return 'silent';
  }
  return page.unread.includes(part) ? 'unread' : null;
}

export function lack(page: ClusterPage): Missing {
  return page.silent ? 'silent' : 'unread';
}

export function statusOf(page: ClusterPage, t: Translate): StatusText {
  if (page.silent || page.state === 'silent') {
    return { text: t(KEYS.notAnswering), tone: 'warning' };
  }
  if (page.state === 'refused' || page.state === 'error') {
    return { text: t(`kube.cluster.state.${page.state}`), tone: 'danger' };
  }
  const count = page.problems.length + page.elsewhere;
  if (count > 0) {
    return {
      text: t(count === 1 ? KEYS.problemsOne : KEYS.problemsCount, { count }),
      tone: 'warning',
    };
  }
  return {
    text: t(`kube.cluster.state.${page.state}`),
    tone: page.state === 'connected' ? 'success' : 'muted',
  };
}

export function accessState(
  chosen: boolean,
  granted: boolean | null | undefined,
  own: boolean,
): AccessState {
  if (!chosen) {
    return granted === true ? 'extra' : 'no';
  }
  if (granted === true) {
    return 'yes';
  }
  if (granted === false) {
    return own ? 'waiting' : 'refused';
  }
  return 'unchecked';
}

export function accessRows(account: AccountView, locale: string, t: Translate): AccessRow[] {
  const names = account.namespaces ?? [];
  const named = names.length > 0;
  const namespaces = new Intl.ListFormat(locale, { type: 'conjunction' }).format(names);
  const row = (id: string, key: string, chosen: boolean, granted?: boolean | null): AccessRow => ({
    id,
    label: t(key, { namespaces }),
    state: accessState(chosen, granted, account.own),
  });
  const granted = account.granted;
  const see =
    account.access === 'view' && named
      ? [
          row('see', KEYS.seeIn, true, granted?.see),
          row('seeElsewhere', KEYS.seeElsewhere, false, granted?.elsewhere),
        ]
      : [row('see', KEYS.see, true, granted?.see)];
  const wide = account.access === 'full' ? [KEYS.all, KEYS.allIn] : [KEYS.change, KEYS.changeIn];
  const change =
    account.access === 'view'
      ? [row('change', KEYS.change, false, granted?.change)]
      : named
        ? [
            row('change', wide[1], true, granted?.change),
            row('changeElsewhere', KEYS.changeElsewhere, false, granted?.elsewhere),
          ]
        : [row('change', wide[0], true, granted?.change)];
  const everything =
    granted?.everything === true ? [row('all', KEYS.all, false, granted.everything)] : [];
  const covered = account.access === 'full' && granted?.everything !== true;
  const secrets = row(
    'secrets',
    account.secrets && named ? KEYS.secretsIn : KEYS.secrets,
    account.secrets,
    covered && !account.secrets ? null : granted?.secrets,
  );
  const terminal = row(
    'terminal',
    account.terminal && named ? KEYS.terminalIn : KEYS.terminal,
    account.terminal,
    covered && !account.terminal ? null : granted?.terminal,
  );
  return [...see, ...change, ...everything, secrets, terminal];
}

export function accountNote(account: AccountView, t: Translate): string {
  const who = t(account.own ? KEYS.ownAccount : KEYS.fileAccount);
  return account.access === 'view' ? who : `${who} ${t(KEYS.opensSecrets)}`;
}

function share(ready: number, total: number): Tone {
  return ready === total ? 'success' : 'warning';
}

export function readsText({ namespaces }: ClusterPage, t: Translate): string | null {
  const { read, total } = namespaces;
  if (typeof read !== 'number') {
    return null;
  }
  if (typeof total !== 'number') {
    return read === 1 ? t(KEYS.readsOne) : t(KEYS.readsCount, { read });
  }
  return read < total ? t(KEYS.readsOf, { read, total }) : null;
}

export function factRows(page: ClusterPage, dates: KeelDates, t: Translate): FactRow[] {
  const rows: FactRow[] = [];
  const add = (id: string, label: string, lines: string[], tone: Tone | null = null): void => {
    rows.push({ id, label: t(label), lines, tone, denied: false });
  };
  const gone = (id: string, label: string, why: Missing): void => {
    const text =
      why === 'denied' ? KEYS.deniedShort : why === 'unread' ? KEYS.unread : KEYS.silentPart;
    rows.push({ id, label: t(label), lines: [t(text)], tone: null, denied: why === 'denied' });
  };
  const { nodes, pods, workloads } = page;
  const narrowed = shownText(page.namespaces, t);
  const noNodes = missing(page, 'nodes') ?? (nodes === null ? lack(page) : null);
  if (noNodes === null && nodes !== null) {
    add(
      'nodes',
      KEYS.factNodes,
      [t(KEYS.readyOf, { ready: nodes.ready, total: nodes.total })],
      share(nodes.ready, nodes.total),
    );
  } else {
    gone('nodes', KEYS.factNodes, noNodes ?? lack(page));
  }
  add(
    'workloads',
    KEYS.factWorkloads,
    [
      t(KEYS.readyOf, { ready: workloads.ready, total: workloads.total }),
      ...(narrowed === null ? [] : [narrowed]),
    ],
    share(workloads.ready, workloads.total),
  );
  const noPods = missing(page, 'pods') ?? (pods === null ? lack(page) : null);
  if (noPods === null && pods !== null) {
    add('pods', KEYS.factPods, [
      podsShownText(pods.running, page.namespaces, t) ??
        (typeof pods.capacity === 'number'
          ? t(KEYS.podsOf, { running: pods.running, capacity: pods.capacity })
          : t(KEYS.podsRunning, { running: pods.running })),
    ]);
  } else {
    gone('pods', KEYS.factPods, noPods ?? lack(page));
  }
  add(
    'managed',
    KEYS.factManaged,
    workloads.managed.length === 0
      ? [t(KEYS.unmanaged)]
      : workloads.managed.map(({ by, count }) =>
          t(KEYS.managedBy, {
            manager: t(`kube.workload.manager.${by}`),
            count,
            total: workloads.total,
          }),
        ),
  );
  if (page.authorityUntil) {
    add('certificate', KEYS.factCertificate, [
      t(KEYS.validUntil, { date: dates.format(page.authorityUntil, CERTIFICATE) }),
    ]);
  }
  return rows;
}

export function roleText(roles: readonly string[], t: Translate): string {
  if (roles.includes('control-plane') || roles.includes('master')) {
    return t(KEYS.control);
  }
  const others = roles.filter((role) => role !== 'worker');
  return others.length === 0 ? t(KEYS.worker) : others.join(', ');
}

export function eventLine(event: ClusterEvent, t: Translate): string {
  const said = event.message === '' ? event.reason : event.message;
  const text = event.count > 1 ? t(KEYS.repeated, { text: said, count: event.count }) : said;
  return `${event.object.name}: ${text}`;
}

export function measured(points: readonly LoadPoint[]): Measured {
  const lines = LINES.filter((line) => points.some((point) => typeof point[line] === 'number'));
  const full = points.filter(
    (point) => lines.length > 0 && lines.every((line) => typeof point[line] === 'number'),
  );
  const first = points.indexOf(full[0]);
  const last = points.indexOf(full[full.length - 1]);
  return {
    since: first > 0 ? full[0].at : null,
    gaps: full.length > 0 && last - first + 1 > full.length,
    times: full.map((point) => point.at),
    series: lines.map((line) => ({
      line,
      values: full.map((point) => Math.round(Number(point[line]) * 1000) / 10),
    })),
  };
}

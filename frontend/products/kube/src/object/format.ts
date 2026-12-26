import type { KeelDates } from '@globalart/keel/client';
import { KEYS as CLUSTER_KEYS, type Missing } from '../cluster/cluster';
import type { EventRow } from '../shared/event-table.component';
import { moment } from '../shared/time';
import { bytes } from '../workload/format';
import { KEYS, type Tone, type Translate } from '../workload/workload';
import {
  OBJECT_GET,
  OBJECT_KEYS,
  type ObjectContainer,
  type ObjectPage,
  type Opening,
  type Part,
} from './object';

export interface Column {
  label: string;
  number?: boolean;
  wide?: boolean;
}

export interface Cell {
  text: string;
  notes?: string[];
  tone?: Tone;
  mono?: boolean;
  open?: Opening | null;
}

export interface Row {
  id: string;
  cells: Cell[];
}

export interface Section {
  id: string;
  heading: string;
  columns: Column[];
  rows: Row[];
  missing: Missing | null;
}

export interface FactLine {
  id: string;
  label: string;
  text: string;
  mono: boolean;
  open: Opening | null;
  missing: Missing | null;
}

export type Linked = (screen: string) => boolean;

export type Gaps = Pick<ObjectPage, 'denied' | 'unread'>;

export type Described = Gaps & Pick<ObjectPage, 'status' | 'managed' | 'owner' | 'facts'>;

export type Placed = Pick<ObjectPage, 'cluster' | 'namespace' | 'kind'>;

export type Happened = Pick<ObjectPage, 'events'>;

const NOTHING = '—';
const SHORT_PARTS: Readonly<Record<Missing, string>> = {
  denied: CLUSTER_KEYS.deniedShort,
  unread: CLUSTER_KEYS.unread,
  silent: CLUSTER_KEYS.silentPart,
};
const MINUTE_MS = 60_000;
const HOUR_MINUTES = 60;
const DAY_MINUTES = 24 * HOUR_MINUTES;

export function eventsLeftOut(
  page: Pick<ObjectPage, 'kind' | 'leftOut'>,
  t: Translate,
): string | null {
  if (!page.leftOut.includes('events')) {
    return null;
  }
  return t(page.kind === 'Node' ? OBJECT_KEYS.nodeEventsLeftOut : OBJECT_KEYS.eventsLeftOut);
}

export function ageText(createdAt: string, now: number, t: Translate): string {
  const minutes = Math.max(0, Math.floor((now - Date.parse(createdAt)) / MINUTE_MS));
  if (minutes < HOUR_MINUTES) {
    return t(OBJECT_KEYS.minutes, { count: minutes });
  }
  return minutes < DAY_MINUTES
    ? t(OBJECT_KEYS.hours, { count: Math.floor(minutes / HOUR_MINUTES) })
    : t(OBJECT_KEYS.days, { count: Math.floor(minutes / DAY_MINUTES) });
}

export function sizeText(size: number, locale: string): string {
  return size < 1024 ? `${size} B` : bytes(size, locale);
}

export function missingPart(page: Gaps, part: Part): Missing | null {
  if (page.denied.includes(part)) {
    return 'denied';
  }
  return page.unread.includes(part) ? 'unread' : null;
}

export function missingText(label: string, missing: Missing, t: Translate): string {
  return `${t(label)}: ${t(SHORT_PARTS[missing])}`;
}

export function placeText(page: Placed): string {
  return [page.cluster.name, page.namespace, page.kind].filter((part) => !!part).join(' · ');
}

function linked(open: Opening | null, can: Linked): Opening | null {
  return open !== null && can(open.screen) ? open : null;
}

function filled(...values: (string | null)[]): string[] {
  return values.filter((value): value is string => value !== null && value !== '');
}

function containerState(container: ObjectContainer, t: Translate): Cell {
  const tone: Tone =
    container.status === 'ended'
      ? 'muted'
      : container.status === 'running' && container.ready
        ? 'success'
        : 'warning';
  return { text: container.reason ?? t(OBJECT_KEYS[container.status]), tone };
}

function lastEnd(container: ObjectContainer, dates: KeelDates, t: Translate): string | null {
  const end = container.lastEnd;
  if (end === null) {
    return null;
  }
  const what = filled(
    end.reason,
    t(OBJECT_KEYS.code, { code: end.code }),
    end.at === null ? null : moment(end.at, dates),
  );
  return t(OBJECT_KEYS.lastEnd, { what: what.join(', ') });
}

export function sectionsOf(
  page: ObjectPage,
  can: Linked,
  dates: KeelDates,
  t: Translate,
): Section[] {
  const onNode = page.namespace === null;
  const sections: Section[] = [
    {
      id: 'containers',
      heading: t(OBJECT_KEYS.containers),
      columns: [
        { label: t(KEYS.logContainer) },
        { label: t(KEYS.state) },
        { label: t(KEYS.restarts), number: true },
      ],
      rows: page.containers.map((container) => ({
        id: container.name,
        cells: [
          {
            text: container.name,
            notes: filled(
              container.image,
              container.init ? t(OBJECT_KEYS.init) : null,
              lastEnd(container, dates, t),
            ),
          },
          containerState(container, t),
          { text: String(container.restarts) },
        ],
      })),
      missing: null,
    },
    {
      id: 'ports',
      heading: t(OBJECT_KEYS.ports),
      columns: [
        { label: t(OBJECT_KEYS.port) },
        { label: t(OBJECT_KEYS.target) },
        { label: t(OBJECT_KEYS.nodePort), number: true },
      ],
      rows: page.ports.map((port) => ({
        id: port.name ?? String(port.port),
        cells: [
          { text: `${port.port}/${port.protocol}`, notes: filled(port.name) },
          { text: port.target ?? NOTHING },
          { text: port.node === null ? NOTHING : String(port.node) },
        ],
      })),
      missing: null,
    },
    {
      id: 'pods',
      heading: t(KEYS.pods),
      columns: [
        { label: t(KEYS.pod) },
        ...(onNode ? [{ label: t('kube.pod.column.namespace') }] : []),
        { label: t(KEYS.state) },
        ...(onNode ? [] : [{ label: t(KEYS.node), wide: true }]),
      ],
      rows: page.pods.map((pod) => ({
        id: onNode ? `${pod.namespace}/${pod.name}` : pod.name,
        cells: [
          {
            text: pod.name,
            open:
              pod.object === null
                ? null
                : linked(
                    { screen: OBJECT_GET, params: { id: pod.object, cluster: page.cluster.id } },
                    can,
                  ),
          },
          ...(onNode ? [{ text: pod.namespace || NOTHING }] : []),
          {
            text: t(pod.ready ? OBJECT_KEYS.ready : OBJECT_KEYS.notReady),
            tone: pod.ready ? 'success' : 'warning',
          },
          ...(onNode ? [] : [{ text: pod.node ?? NOTHING }]),
        ],
      })),
      missing: missingPart(page, 'pods'),
    },
    {
      id: 'keys',
      heading: t(OBJECT_KEYS.keys),
      columns: [{ label: t(OBJECT_KEYS.key) }, { label: t(OBJECT_KEYS.size), number: true }],
      rows: page.keys.map((key) => ({
        id: key.name,
        cells: [
          { text: key.name, mono: true, notes: key.binary ? [t(OBJECT_KEYS.binary)] : [] },
          { text: sizeText(key.bytes, dates.locale()) },
        ],
      })),
      missing: null,
    },
    {
      id: 'rules',
      heading: t(OBJECT_KEYS.rules),
      columns: [
        { label: t(OBJECT_KEYS.host) },
        { label: t(OBJECT_KEYS.path) },
        { label: t(OBJECT_KEYS.service) },
      ],
      rows: page.rules.map((rule) => ({
        id: `${rule.host ?? ''}${rule.path}`,
        cells: [
          { text: rule.host ?? t(OBJECT_KEYS.anyHost) },
          { text: rule.path, mono: true },
          {
            text: rule.port === null ? rule.service : `${rule.service}:${rule.port}`,
            open: linked(rule.open, can),
          },
        ],
      })),
      missing: null,
    },
    {
      id: 'tls',
      heading: t(OBJECT_KEYS.tls),
      columns: [{ label: t(OBJECT_KEYS.hosts) }, { label: t(OBJECT_KEYS.secret) }],
      rows: page.tls.map((tls) => ({
        id: tls.secret ?? tls.hosts.join(' '),
        cells: [{ text: tls.hosts.join(', ') || NOTHING }, { text: tls.secret ?? NOTHING }],
      })),
      missing: null,
    },
    {
      id: 'conditions',
      heading: t(OBJECT_KEYS.conditions),
      columns: [
        { label: t(OBJECT_KEYS.condition) },
        { label: t(OBJECT_KEYS.value) },
        { label: t(OBJECT_KEYS.why) },
        { label: t(OBJECT_KEYS.changed), wide: true },
      ],
      rows: page.conditions.map((condition) => ({
        id: condition.type,
        cells: [
          { text: condition.type },
          { text: condition.status },
          { text: condition.reason ?? NOTHING, notes: filled(condition.message) },
          { text: condition.changedAt === null ? NOTHING : moment(condition.changedAt, dates) },
        ],
      })),
      missing: null,
    },
  ];
  return sections.filter((section) => section.rows.length > 0 || section.missing !== null);
}

function unreadLine(page: Gaps, part: Part, label: string): FactLine[] {
  const missing = missingPart(page, part);
  return missing === null
    ? []
    : [{ id: part, label, text: NOTHING, mono: false, open: null, missing }];
}

export function factLines(page: Described, can: Linked, t: Translate): FactLine[] {
  const lines: FactLine[] = [
    ...unreadLine(page, 'status', t(KEYS.state)),
    ...unreadLine(page, 'managed', t('kube.workload.column.manager')),
  ];
  const { owner, managed } = page;
  const unowned = missingPart(page, 'owner');
  if (owner !== null || unowned !== null) {
    lines.push({
      id: 'owner',
      label: t('kube.pod.column.owner'),
      text: owner === null ? NOTHING : `${owner.kind} ${owner.name}`,
      mono: false,
      open: linked(owner?.open ?? null, can),
      missing: unowned,
    });
  }
  if (managed !== null) {
    const source = managed.namespace ? `${managed.namespace}/${managed.name}` : managed.name;
    lines.push({
      id: 'managed',
      label: t('kube.workload.column.manager'),
      text: `${t(`kube.workload.manager.${managed.by}`)} · ${source}`,
      mono: false,
      open: null,
      missing: null,
    });
  }
  for (const fact of page.facts) {
    lines.push({
      id: fact.key,
      label: t(fact.key),
      text: fact.value,
      mono: fact.mono,
      open: linked(fact.open, can),
      missing: null,
    });
  }
  return lines;
}

export function eventRows(page: Happened, dates: KeelDates, t: Translate): EventRow[] {
  return page.events.map((event) => {
    const text = `${event.reason}: ${event.message}`;
    return {
      when: event.lastAt === null ? '' : moment(event.lastAt, dates),
      what: event.count > 1 ? t(KEYS.repeated, { text, count: event.count }) : text,
    };
  });
}

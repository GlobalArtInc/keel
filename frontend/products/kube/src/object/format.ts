import type { KeelDates } from '@globalart/keel/client';
import { AUTOSCALING_KEYS } from '../autoscaling/autoscaling';
import { KEYS as CLUSTER_KEYS, type Missing } from '../cluster/cluster';
import { eventKind, type EventRow } from '../shared/event-table.component';
import { moment } from '../shared/time';
import { bytes } from '../workload/format';
import { KEYS, type Translate } from '../workload/workload';
import {
  OBJECT_GET,
  OBJECT_KEYS,
  type ContainerEnd,
  type ContainerPort,
  type ObjectContainer,
  type ObjectPage,
  type Opening,
  type Part,
  type Shade,
} from './object';

export interface Column {
  lead?: boolean;
  whole?: boolean;
  label: string;
  number?: boolean;
  wide?: boolean;
}

export interface Note {
  text: string;
  hint?: string | null;
}

export interface Cell {
  text: string;
  notes?: Note[];
  tone?: Shade;
  hint?: string | null;
  mono?: boolean;
  open?: Opening | null;
}

export interface Detail {
  id: string;
  label: string;
  text: string;
  hint: string | null;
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
  count: string | null;
  details: Detail[];
  empty: string | null;
}

type Optional = 'count' | 'details' | 'empty';
type Drafted = Omit<Section, Optional> & Partial<Pick<Section, Optional>>;

export type AgeWords = Record<'days' | 'hours' | 'minutes', string>;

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

export function ageText(
  createdAt: string,
  now: number,
  t: Translate,
  words: AgeWords = OBJECT_KEYS,
): string {
  const minutes = Math.max(0, Math.floor((now - Date.parse(createdAt)) / MINUTE_MS));
  if (minutes < HOUR_MINUTES) {
    return t(words.minutes, { count: minutes });
  }
  return minutes < DAY_MINUTES
    ? t(words.hours, { count: Math.floor(minutes / HOUR_MINUTES) })
    : t(words.days, { count: Math.floor(minutes / DAY_MINUTES) });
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

function noted(...values: (string | Note | null)[]): Note[] {
  return values
    .map((value) => (typeof value === 'string' ? { text: value } : value))
    .filter((note): note is Note => note !== null && note.text !== '');
}

function containerState(container: ObjectContainer, t: Translate): Cell {
  return { text: t(container.state.word), tone: container.state.tone, hint: container.reason };
}

function endText(end: ContainerEnd, dates: KeelDates, t: Translate): string {
  return filled(
    t(end.word),
    t(OBJECT_KEYS.code, { code: end.code }),
    end.at === null ? null : moment(end.at, dates),
  ).join(', ');
}

function askedText(container: ObjectContainer, locale: string, t: Translate): string {
  const { cpuRequest, memoryRequest } = container;
  const asked = filled(
    cpuRequest === null ? null : t(OBJECT_KEYS.cpu, { count: Math.round(cpuRequest * 1000) }),
    memoryRequest === null ? null : bytes(memoryRequest, locale),
  );
  return asked.length ? asked.join(', ') : t(KEYS.nothingAsked);
}

function portText({ port, protocol, name }: ContainerPort): string {
  return filled(`${port}/${protocol}`, name).join(' ');
}

function containerNotes(
  container: ObjectContainer,
  alone: boolean,
  dates: KeelDates,
  t: Translate,
): Note[] {
  const init = container.init ? t(OBJECT_KEYS.init) : null;
  if (alone) {
    return noted(init);
  }
  const end = container.lastEnd;
  return noted(
    container.image,
    init,
    end === null
      ? null
      : { text: t(OBJECT_KEYS.lastEnd, { what: endText(end, dates, t) }), hint: end.reason },
    `${t(OBJECT_KEYS.asks)}: ${askedText(container, dates.locale(), t)}`,
    container.ports.length
      ? `${t(OBJECT_KEYS.ports)}: ${container.ports.map(portText).join(', ')}`
      : null,
  );
}

function containerDetails(container: ObjectContainer, dates: KeelDates, t: Translate): Detail[] {
  const end = container.lastEnd;
  const last: Detail[] =
    end === null
      ? []
      : [
          {
            id: 'lastEnd',
            label: t(OBJECT_KEYS.lastEndTitle),
            text: endText(end, dates, t),
            hint: end.reason,
          },
        ];
  const ports: Detail[] = container.ports.length
    ? [
        {
          id: 'ports',
          label: t(OBJECT_KEYS.ports),
          text: container.ports.map(portText).join(', '),
          hint: null,
        },
      ]
    : [];
  return [
    { id: 'image', label: t(KEYS.image), text: container.image || NOTHING, hint: null },
    ...last,
    {
      id: 'asks',
      label: t(OBJECT_KEYS.asks),
      text: askedText(container, dates.locale(), t),
      hint: null,
    },
    ...ports,
  ];
}

export function sectionsOf(
  page: ObjectPage,
  can: Linked,
  dates: KeelDates,
  t: Translate,
): Section[] {
  const onNode = page.namespace === null;
  const now = Date.now();
  const own = page.containers.filter((container) => !container.init);
  const alone = own.length === 1 ? own[0] : null;
  const onNodePort = page.ports.some((port) => port.node !== null);
  const deserted =
    page.kind === 'Service' && page.readiness?.total === 0 && missingPart(page, 'pods') === null;
  const { readiness } = page;
  const counted =
    readiness === null
      ? null
      : t(OBJECT_KEYS.readyOf, { ready: readiness.ready, total: readiness.total });
  const sections: Drafted[] = [
    {
      id: 'containers',
      heading: t(OBJECT_KEYS.containers),
      columns: [
        { label: t(KEYS.logContainer), lead: true },
        { label: t(KEYS.state) },
        { label: t(KEYS.restarts), number: true },
        { label: t(OBJECT_KEYS.memoryLimit), number: true },
      ],
      rows: page.containers.map((container) => ({
        id: container.name,
        cells: [
          {
            text: container.name,
            notes: containerNotes(container, container === alone, dates, t),
          },
          containerState(container, t),
          { text: String(container.restarts) },
          {
            text:
              container.memoryLimit === null
                ? t(KEYS.noLimit)
                : bytes(container.memoryLimit, dates.locale()),
          },
        ],
      })),
      missing: null,
      count: counted,
      details: alone === null ? [] : containerDetails(alone, dates, t),
    },
    {
      id: 'ports',
      heading: t(OBJECT_KEYS.ports),
      columns: [
        { label: t(OBJECT_KEYS.name) },
        { label: t(OBJECT_KEYS.port), whole: true },
        { label: t(OBJECT_KEYS.podPort), whole: true },
        { label: t(OBJECT_KEYS.protocol) },
        ...(onNodePort ? [{ label: t(OBJECT_KEYS.nodePort), number: true }] : []),
      ],
      rows: page.ports.map((port) => ({
        id: port.name ?? `${port.port}/${port.protocol}`,
        cells: [
          { text: port.name ?? NOTHING },
          { text: String(port.port) },
          { text: port.target ?? NOTHING },
          { text: port.protocol },
          ...(onNodePort ? [{ text: port.node === null ? NOTHING : String(port.node) }] : []),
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
        ...(onNode
          ? []
          : [
              { label: t(KEYS.node), wide: true },
              { label: t(OBJECT_KEYS.age), number: true },
            ]),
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
          ...(onNode
            ? []
            : [
                { text: pod.node ?? NOTHING },
                {
                  text:
                    pod.createdAt === null
                      ? NOTHING
                      : ageText(pod.createdAt, now, t, AUTOSCALING_KEYS),
                },
              ]),
        ],
      })),
      missing: missingPart(page, 'pods'),
      count: deserted ? null : counted,
      empty: deserted ? t(OBJECT_KEYS.noReadyPods) : null,
    },
    {
      id: 'keys',
      heading: t(OBJECT_KEYS.keys),
      columns: [{ label: t(OBJECT_KEYS.key) }, { label: t(OBJECT_KEYS.size), number: true }],
      rows: page.keys.map((key) => ({
        id: key.name,
        cells: [
          { text: key.name, mono: true, notes: noted(key.binary ? t(OBJECT_KEYS.binary) : null) },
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
          { text: condition.reason ?? NOTHING, notes: noted(condition.message) },
          { text: condition.changedAt === null ? NOTHING : moment(condition.changedAt, dates) },
        ],
      })),
      missing: null,
    },
  ];
  return sections
    .map((section) => ({ count: null, details: [], empty: null, ...section }))
    .filter(
      (section) => section.rows.length > 0 || section.missing !== null || section.empty !== null,
    );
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
      ...eventKind(event.type === 'Warning', t),
      when: event.lastAt === null ? '' : moment(event.lastAt, dates),
      what: event.count > 1 ? t(KEYS.repeated, { text, count: event.count }) : text,
    };
  });
}

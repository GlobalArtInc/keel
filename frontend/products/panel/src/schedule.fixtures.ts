export interface ScheduleTask {
  id: string;
  accountId: string;
  userId: string;
  user: string;
  name: string;
  kind: 'command' | 'address';
  command: string | null;
  address: string | null;
  runs: string;
  schedule: string;
  every: 'minutes' | 'hour' | 'day' | 'week' | 'month' | 'own';
  minutes: number;
  at: string;
  weekday: string;
  day: number;
  timezone: string;
  when: string;
  runMinutes: number;
  enabled: boolean;
  confirmed: boolean;
  tell: boolean;
  tellAfter: number;
  failures: number;
  state: string | null;
  problem: string | null;
  problemWords: { key: string; params: Record<string, number | string> } | null;
  status: string | null;
  startedAt: string | null;
  finishedAt: string | null;
  exitCode: number | null;
  next: string | null;
  succeededAt: string | null;
  createdAt: string;
  updatedAt: string;
}

const BASE: ScheduleTask = {
  id: '01J9ZX000000000000000TASK1',
  accountId: '01J9ZX00000000000000ACCNT1',
  userId: '01J9ZX00000000000000HUSER1',
  user: 'alice',
  name: 'Mail queue',
  kind: 'command',
  command: 'php8.3 /var/www/alice/shop/bin/queue.php',
  address: null,
  runs: 'php8.3 /var/www/alice/shop/bin/queue.php',
  schedule: '*/5 * * * *',
  every: 'minutes',
  minutes: 5,
  at: '03:00',
  weekday: 'monday',
  day: 1,
  timezone: 'Europe/Budapest',
  when: 'Every 5 minutes',
  runMinutes: 10,
  enabled: true,
  confirmed: true,
  tell: true,
  tellAfter: 1,
  failures: 0,
  state: 'active',
  problem: null,
  problemWords: null,
  status: 'done',
  startedAt: '2026-12-30T13:00:00Z',
  finishedAt: '2026-12-30T13:00:02Z',
  exitCode: 0,
  next: '2026-12-30T13:05:00Z',
  succeededAt: '2026-12-30T13:00:02Z',
  createdAt: '2026-12-01T10:00:00Z',
  updatedAt: '2026-12-01T10:00:00Z',
};

const REPORT = 'https://shop.example.org/cron/report';

export const COMMAND_TASK: ScheduleTask = {
  ...BASE,
  id: '01J9ZX000000000000000TASK2',
  name: 'Catalogue export',
  command: 'php8.3 /var/www/alice/shop/bin/export.php full',
  runs: 'php8.3 /var/www/alice/shop/bin/export.php full',
  schedule: '30 3 * * *',
  every: 'day',
  at: '03:30',
  when: 'Every day at 03:30',
  status: 'failed',
  exitCode: 1,
  failures: 3,
};

export const ADDRESS_TASK: ScheduleTask = {
  ...BASE,
  id: '01J9ZX000000000000000TASK4',
  name: 'Accounting report',
  kind: 'address',
  command: null,
  address: REPORT,
  runs: REPORT,
  schedule: '15 3 * * 1-5',
  every: 'own',
  timezone: 'Europe/Vienna',
  when: 'On weekdays at 03:15',
  status: 'done',
};

export const TASKS: readonly ScheduleTask[] = [
  BASE,
  COMMAND_TASK,
  {
    ...BASE,
    id: '01J9ZX000000000000000TASK3',
    name: 'Cache cleanup',
    runs: 'sh /var/www/alice/shop/bin/clear-cache.sh',
    schedule: '0 * * * *',
    every: 'hour',
    when: 'Every hour',
    status: 'running',
    finishedAt: null,
  },
  ADDRESS_TASK,
  {
    ...BASE,
    id: '01J9ZX000000000000000TASK5',
    name: 'Old import',
    runs: 'php8.1 /var/www/alice/old/import.php',
    schedule: '15 1 * * *',
    every: 'day',
    at: '01:15',
    when: 'Every day at 01:15',
    enabled: false,
    status: 'time',
    state: 'error',
    problem: 'hosting.schedule.refused.run_time',
    problemWords: { key: 'hosting.schedule.refused.run_time', params: { max: 5 } },
    next: null,
  },
];

export const RESTORED_TASKS: readonly ScheduleTask[] = [BASE, COMMAND_TASK, ADDRESS_TASK].map(
  (task) => ({
    ...task,
    confirmed: false,
    state: null,
    status: 'waiting',
    startedAt: null,
    finishedAt: null,
    exitCode: null,
    next: null,
    failures: 0,
  }),
);

export const UPCOMING = {
  tone: 'info',
  title: 'Next runs',
  text: 'Every day at 03:30. Cron line 30 3 * * *. Next: 2026-12-31 03:30, 2027-01-01 03:30, 2027-01-02 03:30.',
};

export const ZONES = {
  data: [
    { value: 'Europe/Budapest', label: 'Europe/Budapest', hint: '14:03' },
    { value: 'Europe/Vienna', label: 'Europe/Vienna', hint: '16:03' },
  ],
  more: false,
};

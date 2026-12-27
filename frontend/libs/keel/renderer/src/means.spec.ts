import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KEEL_EVENT_SOURCE, KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import type { Boot, Descriptor, Envelope } from '@globalart/keel/meta';
import { KeelListComponent, totalsOf, type Row } from '@globalart/keel/renderer';
import { KeelMockClient, QuietEventSource } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { bytesText } from './list/bytes';
import { bandTotals } from './report/report';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');
const BOOT = JSON.parse(readFileSync(join(FIXTURES, 'boot.json'), 'utf8')) as Boot;

const GIB = 1024 ** 3;

const UNITS = { b: 'B', kib: 'KiB', mib: 'MiB', gib: 'GiB', tib: 'TiB' };
const RU_UNITS = { b: 'Б', kib: 'КиБ', mib: 'МиБ', gib: 'ГиБ', tib: 'ТиБ' };

const MESSAGES = {
  dns: {
    zone: {
      list: { title: 'Zones' },
      column: { name: 'Name', size: 'Size', users: 'Users' },
    },
  },
  keel: {
    unit: RU_UNITS,
    action: { refresh: 'Refresh' },
    list: { copyLink: 'Copy link', linkCopied: 'Link copied', linkFailed: 'Failed' },
  },
};

const DESCRIPTOR: Descriptor = {
  keel: 1,
  name: 'dns.zone.list',
  module: 'dns',
  kind: 'list',
  mode: 'read',
  access: { level: 'user' },
  key: 'id',
  params: { type: 'object' },
  result: { type: 'object' },
  ui: {
    title: 'dns.zone.list.title',
    columns: [
      { key: 'name', type: 'text', primary: true },
      { key: 'size', type: 'bytes', total: 'sum', sortable: true },
      { key: 'users', type: 'tags' },
    ],
  },
};

const ROWS: Row[] = [
  { id: 'a', name: 'alpha', size: 7788255, users: ['ada', 'bob'] },
  { id: 'b', name: 'beta', size: null, users: [] },
];

function page(extra: Record<string, unknown> = {}, rows: readonly Row[] = ROWS): Envelope {
  return {
    ok: true,
    data: { data: rows, total: rows.length, totals: { size: 8 * GIB }, ...extra },
    meta: { requestId: 'r' },
  };
}

async function render(
  answer: Envelope,
  compact: number | null = null,
): Promise<ComponentFixture<KeelListComponent>> {
  const mock = new KeelMockClient({
    boot: BOOT,
    descriptors: [DESCRIPTOR],
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: { 'dns.zone.list': answer },
  });
  TestBed.configureTestingModule({
    imports: [KeelListComponent],
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: mock },
      {
        provide: KEEL_EVENT_SOURCE,
        useValue: (url: string, init: EventSourceInit) => new QuietEventSource(url, init),
      },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelListComponent);
  fixture.componentRef.setInput('descriptor', DESCRIPTOR);
  fixture.componentRef.setInput('compact', compact);
  fixture.detectChanges();
  for (let turn = 0; turn < 2; turn += 1) {
    await fixture.whenStable();
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
  return fixture;
}

describe('a number of bytes', () => {
  const words = { messages: { keel: { unit: UNITS } }, locale: 'en' };

  it('is told in binary units the way the summary of the server tells it', () => {
    const told = [0, 1023, 1024, 1280, 7788255, 457 * 1024 ** 2, 8 * GIB, 99.96 * GIB].map(
      (value) => bytesText(value, words),
    );
    expect(told).toEqual([
      '0 B',
      '1023 B',
      '1.0 KiB',
      '1.2 KiB',
      '7.4 MiB',
      '457 MiB',
      '8.0 GiB',
      '100 GiB',
    ]);
    expect(bytesText(null, words)).toBe('');
  });

  it('takes the decimals of the locale and the units of the catalogue', () => {
    expect(bytesText(7788255, { messages: { keel: { unit: RU_UNITS } }, locale: 'ru' })).toBe(
      '7,4 МиБ',
    );
  });

  it('is what every total of the column but a count is told in', () => {
    const scope = { messages: { ...MESSAGES, keel: { unit: UNITS } }, locale: 'en' };
    expect(totalsOf(DESCRIPTOR, { size: 1536 }, scope)).toEqual([
      { key: 'size', label: 'Size', value: '1.5 KiB' },
    ]);
    const band = {
      id: 'used',
      columns: [
        { key: 'size', type: 'bytes' as const, total: 'max' as const },
        { key: 'count', type: 'bytes' as const, total: 'count' as const },
      ],
    };
    const rows = [
      { size: 1024, count: 5000 },
      { size: 2048, count: 6000 },
    ];
    expect(bandTotals(DESCRIPTOR, band, rows, scope).map((total) => total.value)).toEqual([
      '2.0 KiB',
      '2',
    ]);
  });
});

describe('a list with bytes, tags and a footer', () => {
  it('draws the size with the raw number in the title, the tags as chips and the footer after the totals', async () => {
    const element: HTMLElement = (await render(page({ footer: 'Sizes as of 11:00' })))
      .nativeElement;
    const sizes = [...element.querySelectorAll('.body .bytes')];
    expect(sizes.map((size) => size.textContent)).toEqual(['7,4 МиБ', '']);
    expect(sizes[0]?.getAttribute('title')).toBe('7788255');
    const rows = [...element.querySelectorAll('.body .row')];
    expect(
      rows.map((row) => [...row.querySelectorAll('phx-chip')].map((chip) => chip.textContent)),
    ).toEqual([[expect.stringContaining('ada'), expect.stringContaining('bob')], []]);
    const stats = element.querySelector('.footer__stats');
    expect(stats?.querySelector('.total')?.textContent).toContain('Size: 8,0 ГиБ');
    expect(stats?.querySelector('.totals')?.lastElementChild?.textContent).toBe(
      'Sizes as of 11:00',
    );
  });

  it('draws the footer without totals and leaves it out of an empty list', async () => {
    const alone = await render(page({ totals: null, footer: 'Sizes as of 11:00' }));
    expect((alone.nativeElement as HTMLElement).querySelector('.footer-line')).not.toBeNull();
    TestBed.resetTestingModule();
    const empty = await render(page({ totals: null, footer: 'Sizes as of 11:00' }, []));
    expect((empty.nativeElement as HTMLElement).querySelector('.footer-line')).toBeNull();
  });

  it('joins the tags and keeps the size in the card of the home screen', async () => {
    const element: HTMLElement = (await render(page(), 5)).nativeElement;
    const cells = (column: string) => [
      ...element.querySelectorAll(`keel-compact-table tbody td[data-column="${column}"] .text`),
    ];
    expect(
      [...element.querySelectorAll('keel-compact-table tbody td[data-column="users"]')].map(
        (cell) => cell.textContent?.trim(),
      ),
    ).toEqual(['ada, bob', '—']);
    expect(cells('size')[0]?.textContent?.trim()).toBe('7,4 МиБ');
    expect(cells('size')[0]?.getAttribute('title')).toBe('7788255');
  });
});

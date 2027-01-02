import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import { provideKeelPanel } from '@globalart/keel-panel';
import type { Envelope } from '@globalart/keel/meta';
import { KeelNavigation, KeelScreenComponent } from '@globalart/keel/renderer';
import { KeelMockClient, fixturesOf, readDump } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { of } from 'rxjs';
import { HOSTING_CATALOG, SITE_CREATE, SITE_LIST } from '../apps/apps';

const DUMP = resolve(__dirname, '../../../../../contracts/dump');

const NOTHING: Envelope = {
  ok: true,
  data: { data: [], total: 0 },
  meta: { requestId: 'req-sites' },
};

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 6; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render(level: 'admin' | 'reseller') {
  const fixtures = fixturesOf(readDump(DUMP, level));
  const client = new KeelMockClient({ ...fixtures, answers: { [SITE_LIST]: NOTHING } });
  const call = client.call.bind(client);
  jest
    .spyOn(client, 'call')
    .mockImplementation(((func: string, params?: unknown) =>
      func === SITE_LIST ? call(func, params) : of(NOTHING)) as KeelMockClient['call']);
  TestBed.configureTestingModule({
    imports: [KeelScreenComponent],
    providers: [
      providePhoenixIcons(),
      provideKeelPanel(),
      provideRouter([{ path: 'f/:func', children: [] }]),
      { provide: KeelClient, useValue: client },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const screen = jest.spyOn(TestBed.inject(KeelNavigation), 'screen').mockResolvedValue(true);
  const fixture = TestBed.createComponent(KeelScreenComponent);
  fixture.componentRef.setInput('func', SITE_LIST);
  fixture.componentRef.setInput('params', {});
  fixture.detectChanges();
  await settle(fixture);
  return { root: fixture.nativeElement as HTMLElement, screen };
}

describe('the list of websites without any website', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('offers a ready application and a website of one’s own to an administrator', async () => {
    const { root, screen } = await render('admin');
    root.querySelector<HTMLButtonElement>('[data-way="app"] button')?.click();
    root.querySelector<HTMLButtonElement>('[data-way="own"] button')?.click();
    expect(screen.mock.calls).toEqual([
      [{ screen: HOSTING_CATALOG, params: {} }],
      [{ screen: SITE_CREATE, params: {} }],
    ]);
  });

  it('stays the plain empty list below an administrator', async () => {
    const { root } = await render('reseller');
    expect(root.querySelector('keel-list')).not.toBeNull();
    expect(root.querySelector('.ways')).toBeNull();
  });
});

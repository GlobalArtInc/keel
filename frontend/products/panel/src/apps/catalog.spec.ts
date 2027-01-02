import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import { provideKeelPanel } from '@globalart/keel-panel';
import type { Envelope } from '@globalart/keel/meta';
import { KeelActionRunner, KeelNavigation, KeelScreenComponent } from '@globalart/keel/renderer';
import { KeelMockClient, fixturesOf, readDump } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import {
  APP_CATALOG,
  APP_LIST,
  HOSTING_ABOUT,
  HOSTING_CATALOG,
  HOSTING_INSTALL,
  SYSTEM_GET,
  mebibytes,
  sizeText,
} from './apps';
import {
  APP_OFFERS,
  APP_ROWS,
  CATALOG_MISSING,
  CATALOG_OFF,
  CATALOG_ON,
  CATALOG_SMALL,
  DOMAIN,
  SYSTEM,
} from './apps.fixtures';
import { PAGE_RELOAD } from './gate';

const DUMP = resolve(__dirname, '../../../../../contracts/dump');

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-apps' } };
}

const BROKEN: Envelope = {
  ok: false,
  error: { code: 'internal', key: 'keel.error.internal' },
};

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  for (let round = 0; round < 6; round++) {
    await new Promise((done) => setTimeout(done, 0));
    fixture.detectChanges();
  }
}

async function render(
  func: string,
  params: Record<string, string>,
  answers: Record<string, Envelope | Envelope[]>,
) {
  const client = new KeelMockClient({
    ...fixturesOf(readDump(DUMP, 'admin')),
    answers: {
      [APP_LIST]: ok({ data: APP_ROWS, total: APP_ROWS.length }),
      [SYSTEM_GET]: ok(SYSTEM),
      [APP_CATALOG]: ok(APP_OFFERS),
      ...answers,
    },
  });
  const reload = jest.fn();
  TestBed.configureTestingModule({
    imports: [KeelScreenComponent],
    providers: [
      providePhoenixIcons(),
      provideKeelPanel(),
      provideRouter([{ path: 'f/:func', children: [] }]),
      { provide: KeelClient, useValue: client },
      { provide: PAGE_RELOAD, useValue: reload },
    ],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const run = jest.spyOn(TestBed.inject(KeelActionRunner), 'run').mockResolvedValue(ok({}));
  const screen = jest.spyOn(TestBed.inject(KeelNavigation), 'screen').mockResolvedValue(true);
  const fixture = TestBed.createComponent(KeelScreenComponent);
  fixture.componentRef.setInput('func', func);
  fixture.componentRef.setInput('params', params);
  fixture.detectChanges();
  await settle(fixture);
  const root = fixture.nativeElement as HTMLElement;
  return { fixture, client, reload, run, screen, root };
}

function textOf(root: HTMLElement, selector: string): string | null {
  return root.querySelector(selector)?.textContent?.replace(/\s+/g, ' ').trim() ?? null;
}

function buttonOf(root: HTMLElement, selector: string): HTMLButtonElement {
  const button = root.querySelector<HTMLButtonElement>(selector);
  if (button === null) {
    throw new Error(`${selector} is not on the page`);
  }
  return button;
}

function t(key: string, params?: Record<string, unknown>): string {
  return TestBed.inject(KeelI18n).t(key, params);
}

describe('the catalog of applications', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('puts the installed applications above those that can be installed', async () => {
    const { root } = await render(HOSTING_CATALOG, {}, { [HOSTING_CATALOG]: ok(CATALOG_ON) });
    const here = root.querySelector('.here');
    const grid = root.querySelector('.grid');
    expect(here?.textContent).toContain(DOMAIN);
    expect(here?.compareDocumentPosition(grid as Node)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    expect(root.querySelectorAll('.offer')).toHaveLength(3);
    expect(root.querySelector('.off')).toBeNull();
  });

  it('opens the form and the page of an application', async () => {
    const { root, screen } = await render(
      HOSTING_CATALOG,
      {},
      { [HOSTING_CATALOG]: ok(CATALOG_ON) },
    );
    buttonOf(root, '[data-app="gitea"] .install').click();
    buttonOf(root, '[data-app="gitea"] .more').click();
    expect(screen.mock.calls).toEqual([
      [{ screen: HOSTING_INSTALL, params: { app: 'gitea' } }],
      [{ screen: HOSTING_ABOUT, params: { app: 'gitea' } }],
    ]);
  });

  it('says why an application does not fit and does not offer to install it', async () => {
    const { root } = await render(HOSTING_CATALOG, {}, { [HOSTING_CATALOG]: ok(CATALOG_SMALL) });
    expect(buttonOf(root, '[data-app="nextcloud"] .install').disabled).toBe(true);
    expect(textOf(root, '[data-app="nextcloud"] .unfit')).toBe(
      t('hosting.app.unfit.memory', {
        size: sizeText(TestBed.inject(KeelI18n), mebibytes(SYSTEM.system.memory?.total ?? 0)),
      }),
    );
    expect(buttonOf(root, '[data-app="wordpress"] .install').disabled).toBe(false);
  });

  it('offers no installation in a build without containers', async () => {
    const { root } = await render(HOSTING_CATALOG, {}, { [HOSTING_CATALOG]: ok(CATALOG_MISSING) });
    expect(root.querySelector('.missing')).not.toBeNull();
    expect(buttonOf(root, '[data-app="wordpress"] .install').disabled).toBe(true);
  });

  it('turns the containers on with the action of the core and reloads the page once', async () => {
    const { fixture, root, client, run, reload } = await render(
      HOSTING_CATALOG,
      {},
      { [HOSTING_CATALOG]: [ok(CATALOG_OFF), ok(CATALOG_ON)] },
    );
    expect(root.querySelector('.off')).not.toBeNull();
    expect(client.callsOf(APP_LIST)).toHaveLength(0);
    buttonOf(root, '.alone').click();
    await settle(fixture);
    expect(run).toHaveBeenCalledTimes(1);
    expect(run.mock.calls[0][0].action.id).toBe('enable');
    expect(run.mock.calls[0][0].rows).toEqual([{ id: 'containers' }]);
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it('shows what failed and reads again', async () => {
    const { fixture, root } = await render(
      HOSTING_CATALOG,
      {},
      { [HOSTING_CATALOG]: [BROKEN, ok(CATALOG_ON)] },
    );
    expect(root.querySelectorAll('.offer')).toHaveLength(0);
    buttonOf(root, 'phx-error button').click();
    await settle(fixture);
    expect(root.querySelectorAll('.offer')).toHaveLength(3);
  });

  it('refuses an application on its own page with the memory it needs', async () => {
    const { root } = await render(
      HOSTING_ABOUT,
      { app: 'nextcloud' },
      { [HOSTING_CATALOG]: ok(CATALOG_SMALL) },
    );
    expect(root.querySelector('.refused')).not.toBeNull();
    expect(buttonOf(root, '.install').disabled).toBe(true);
    expect(root.querySelector('.verdict')).toBeNull();
  });

  it('says that there is no such application', async () => {
    const { root } = await render(
      HOSTING_ABOUT,
      { app: 'nothing' },
      { [HOSTING_CATALOG]: ok(CATALOG_ON) },
    );
    expect(root.querySelector('.unknown')).not.toBeNull();
    expect(root.querySelector('.install')).toBeNull();
  });
});

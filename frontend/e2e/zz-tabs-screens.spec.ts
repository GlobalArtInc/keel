import type { Id, Messages } from '@globalart/keel/meta';
import { lookup } from '@globalart/keel/meta';
import { API_PREFIX, expect, keelBaseUrl, keelTest } from '@globalart/keel/testing/playwright';
import type { Page, TestInfo } from '@playwright/test';
import { join } from 'node:path';
import { areaLink, openArea } from './system-menu';

type Lang = 'en' | 'ru';
type Scheme = 'light' | 'dark';

const LANGS: readonly Lang[] = ['en', 'ru'];
const WIDTHS: readonly number[] = [1440, 1084];
const SCHEMES: readonly Scheme[] = ['light', 'dark'];
const PHONE = { width: 390, height: 844 };
const STORAGE_PREFIX = 'keel.workspace.v2.';
const TAB = 'phx-tab-bar [role="tab"]';
const MORE = 'phx-tab-bar .tally';
const LEAD_INDEX = 3;

interface Zone {
  id: Id;
  name: string;
}

interface Seed {
  id: string;
  label: string;
  group?: string;
  pinned?: boolean;
  data: { url: string; func: string | null; lastActive: number; opener?: string };
}

function seedOf(func: string, order: number, extra: Partial<Seed> = {}): Seed {
  return {
    id: `/f/${func}`,
    label: func,
    data: { url: `/f/${func}`, func, lastActive: order },
    ...extra,
  };
}

function home(): Seed {
  return {
    id: 'home',
    label: 'keel.shell.home.title',
    pinned: true,
    data: { url: '/', func: null, lastActive: 1 },
  };
}

function zoneUrl(zone: Zone): string {
  return `/f/dns.record.list?zone_id=${zone.id}`;
}

function sectionSeed(path: string, label: string, func: string, order: number): Seed {
  return { id: path, label, data: { url: `/f/${func}`, func, lastActive: order } };
}

function twelve(zone: Zone): Seed[] {
  const lead = '/dns/zones';
  return [
    home(),
    seedOf('audit.list', 2, { pinned: true }),
    seedOf('notify.problem.list', 3, { pinned: true }),
    { ...sectionSeed(lead, 'dns.zone.menu.dns', 'dns.zone.browse', 4), group: lead },
    {
      id: zoneUrl(zone),
      label: zone.name,
      group: lead,
      data: { url: zoneUrl(zone), func: 'dns.record.list', lastActive: 5, opener: lead },
    },
    sectionSeed('/access/users', 'keel.menu.access', 'keel.principal.list', 6),
    sectionSeed('/system/settings', 'keel.menu.settings', 'settings.list', 7),
    seedOf('cron.job.list', 8),
    seedOf('task.list', 9),
    seedOf('keel.logs.stream', 10),
    sectionSeed('/system/install', 'keel.menu.install', 'keel.component.list', 11),
    seedOf('backup.list', 12),
    seedOf('note.list', 13),
  ];
}

async function store(page: Page, tabs: Seed[]): Promise<void> {
  await page.waitForFunction(
    (prefix) => Object.keys(localStorage).some((key) => key.startsWith(prefix)),
    STORAGE_PREFIX,
  );
  await page.evaluate(
    ({ prefix, state }) => {
      for (const key of Object.keys(localStorage)) {
        if (key.startsWith(prefix)) {
          localStorage.setItem(key, state);
        }
      }
    },
    { prefix: STORAGE_PREFIX, state: JSON.stringify({ v: 2, tabs, active: null, lists: {} }) },
  );
}

async function show(page: Page, url: string): Promise<void> {
  await page.goto(url);
  await expect(page.locator(TAB).first()).toBeAttached();
  await expect(page.locator('phx-layout phx-loader')).toHaveCount(0);
  await page.waitForTimeout(700);
}

async function picture(page: Page, info: TestInfo, name: string): Promise<void> {
  await page.screenshot({
    path: join(info.config.rootDir, 'screens', 'tabs', `${name}.png`),
    animations: 'disabled',
  });
}

async function catalogue(lang: Lang): Promise<Messages> {
  const response = await fetch(`${keelBaseUrl()}${API_PREFIX}/i18n?lang=${lang}`);
  const envelope = (await response.json()) as { ok: true; data: { messages: Messages } };
  return envelope.data.messages;
}

async function switchLanguage(page: Page, lang: Lang): Promise<void> {
  const [en, ru] = await Promise.all([catalogue('en'), catalogue('ru')]);
  const either = (key: string): RegExp =>
    new RegExp(`${lookup(en, key) ?? key}|${lookup(ru, key) ?? key}`);
  await page.goto('/');
  await page.locator('keel-rail [data-rail="user"] button').click();
  const menu = page.locator('phx-user-menu');
  await menu.getByRole('menuitem', { name: either('keel.shell.user.language') }).click();
  await menu
    .getByRole('menuitemradio', { name: either(`keel.shell.language.${lang}`), exact: false })
    .click();
  await page.keyboard.press('Escape');
  await page.waitForTimeout(500);
}

async function scheme(page: Page, value: Scheme): Promise<void> {
  await page.emulateMedia({ colorScheme: value });
}

keelTest.describe('tab strip screens', () => {
  keelTest('pictures of the strip', async ({ page, keel, keelApi }, info) => {
    keelTest.setTimeout(600_000);
    const reseller = await keelApi.as('reseller');
    const name = `tabs-shots-${Date.now().toString(36)}.e2e.test`;
    const created = await reseller.call<{ id: Id }>('dns.zone.create', { name });
    if (!created.ok) {
      throw new Error(`dns.zone.create refused: ${created.error.key}`);
    }
    const zone: Zone = { id: created.data.id, name };
    await keel.asAdmin();
    for (const lang of LANGS) {
      await switchLanguage(page, lang);
      for (const width of WIDTHS) {
        for (const value of SCHEMES) {
          const tag = `${lang}-${width}-${value}`;
          await page.setViewportSize({ width, height: 700 });
          await scheme(page, value);
          await page.goto('/');
          await store(page, twelve(zone));

          await show(page, '/f/settings.list');
          await picture(page, info, `${tag}-1-strip`);

          await show(page, '/f/dns.zone.browse');
          await picture(page, info, `${tag}-2-pair-first`);
          await page.locator(TAB).nth(LEAD_INDEX).click({ button: 'right' });
          await page.waitForTimeout(400);
          await picture(page, info, `${tag}-4-menu`);
          await page.keyboard.press('Escape');

          await show(page, zoneUrl(zone));
          await picture(page, info, `${tag}-3-pair-second`);
          await page.locator(TAB).last().click({ button: 'right' });
          await page.waitForTimeout(400);
          await picture(page, info, `${tag}-5-menu-right-edge`);
          await page.keyboard.press('Escape');

          await page.locator(MORE).click();
          await page.waitForTimeout(400);
          await picture(page, info, `${tag}-6-list`);
          await page.locator('.finder__input').fill('dns');
          await page.waitForTimeout(300);
          await picture(page, info, `${tag}-7-list-search`);
          await page.keyboard.press('Escape');
        }
      }
      for (const value of SCHEMES) {
        await page.setViewportSize(PHONE);
        await scheme(page, value);
        await page.goto('/');
        await store(page, twelve(zone));
        await show(page, '/f/settings.list');
        await picture(page, info, `${lang}-390-${value}-phone`);
      }
      await page.setViewportSize({ width: 1440, height: 700 });
    }
    await switchLanguage(page, 'en');
    expect((await reseller.call('dns.zone.delete', { ids: [zone.id] })).ok).toBe(true);
    await reseller.logout();
  });

  keelTest('pictures of an area with problems', async ({ page, keel }, info) => {
    await page.route(new RegExp(`${API_PREFIX}/call/notify\\.problem\\.list`), (route) =>
      route.fulfill({
        json: {
          ok: true,
          data: {
            data: [1, 2, 3].map((index) => ({
              id: `01J9ZX000000000000000000P${index}`,
              key: 'note.overdue',
              subject: `subject-${index}`,
              severity: 'warning',
              params: { count: 1 },
              source: 'note',
              count: 1,
              open: true,
              raisedAt: '2026-12-30T10:00:00Z',
              updatedAt: '2026-12-30T10:00:00Z',
            })),
            total: 3,
          },
          meta: { requestId: 'stub' },
        },
      }),
    );
    await keel.asAdmin();
    for (const value of SCHEMES) {
      await page.setViewportSize({ width: 1440, height: 700 });
      await scheme(page, value);
      await show(page, '/f/audit.list');
      await openArea(areaLink(page, 'system'));
      await page.mouse.move(900, 500);
      await page.waitForTimeout(500);
      await picture(page, info, `en-1440-${value}-area-dot-and-count-stubbed`);
    }
  });
});

keelTest.describe('banner screens', { tag: '@panel' }, () => {
  keelTest('pictures of a banner with a button', async ({ page, keel }, info) => {
    const answer = async (func: string, data: unknown): Promise<void> => {
      await page.route(
        new RegExp(`${API_PREFIX}/call/${func.replaceAll('.', '\\.')}(\\?|$)`),
        (route) => route.fulfill({ json: { ok: true, data, meta: { requestId: 'stub' } } }),
      );
    };
    await keel.asUser();
    await answer('hosting.mail.record.list', {
      records: [{ name: 'mail-shots.e2e.test', type: 'MX', value: 'mail', priority: 10 }],
      zone: null,
    });
    await answer('hosting.mail.key.get', { keys: [], signing: 'none', startsByItself: false });
    await answer('hosting.mail.domain.check', {
      rows: [{ record: 'spf', status: 'error', key: 'hosting.mail.check.spf.missing', params: {} }],
    });
    for (const value of SCHEMES) {
      await page.setViewportSize({ width: 1440, height: 700 });
      await scheme(page, value);
      await page.goto('/f/hosting.mail.domain.check?id=01J9ZX0000000000000000000M');
      await expect(page.locator('phx-banner.elsewhere')).toBeVisible();
      await page.waitForTimeout(500);
      await picture(page, info, `en-1440-${value}-banner-stubbed`);
    }
  });
});

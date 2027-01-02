import type { Envelope } from '@globalart/keel/meta';
import { API_PREFIX, expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Page, TestInfo } from '@playwright/test';
import { join } from 'node:path';
import {
  APP_OFFERS,
  APP_ROWS,
  CATALOG_OFF,
  CATALOG_ON,
  CATALOG_SMALL,
  DEFAULTS,
  DOMAIN,
  SYSTEM,
  ZONE,
} from '../products/panel/src/apps/apps.fixtures';

type Lang = 'en' | 'ru';

type Scheme = 'dark' | 'light';

interface Theme {
  scheme: Scheme;
  suffix: string;
}

interface Heights {
  wide: number;
  phone: number;
}

interface Stubs {
  [func: string]: unknown;
}

const WIDE = 1440;
const PHONE = 390;
const HEIGHT = 900;
const GIB = 1024 * 1024 * 1024;
const LANGS: readonly Lang[] = ['en', 'ru'];
const THEMES: readonly Theme[] = [
  { scheme: 'dark', suffix: '' },
  { scheme: 'light', suffix: '-light' },
];
const SMALL_SYSTEM = {
  system: {
    memory: { total: 1.9 * GIB, used: 0.9 * GIB },
    disks: SYSTEM.system.disks,
  },
};
const ON: Stubs = {
  'hosting.app.catalog': CATALOG_ON,
  'containers.app.list': { data: [], total: 0 },
  'containers.app.catalog': APP_OFFERS,
  'containers.app.defaults': DEFAULTS,
  'hosting.app.zone': { zone: ZONE },
  'host.system.get': SYSTEM,
};
const SMALL: Stubs = {
  ...ON,
  'hosting.app.catalog': CATALOG_SMALL,
  'host.system.get': SMALL_SYSTEM,
};
const REFUSAL: Envelope = {
  ok: false,
  error: {
    code: 'conflict',
    key: 'containers.app.error.domain_taken',
    params: { domain: `www.${ZONE}` },
    fields: [
      { path: 'domain' },
      {
        path: 'fields.adminEmail',
        key: 'containers.app.error.email',
        params: { name: 'adminEmail' },
      },
    ],
  },
};

async function stub(page: Page, stubs: Stubs): Promise<void> {
  await page.unrouteAll({ behavior: 'ignoreErrors' });
  for (const [func, data] of Object.entries(stubs)) {
    await page.route(
      new RegExp(`${API_PREFIX}/call/${func.replaceAll('.', '\\.')}(\\?|$)`),
      (route) => route.fulfill({ json: { ok: true, data, meta: { requestId: 'stub' } } }),
    );
  }
}

async function shot(
  page: Page,
  info: TestInfo,
  state: string,
  lang: Lang,
  heights: Heights,
): Promise<void> {
  for (const theme of THEMES) {
    await page.emulateMedia({ colorScheme: theme.scheme });
    for (const size of [
      { width: WIDE, height: heights.wide },
      { width: PHONE, height: heights.phone },
    ]) {
      await page.setViewportSize(size);
      await page.screenshot({
        path: join(
          info.config.rootDir,
          'screens',
          `${state}${theme.suffix}-${lang}-${size.width}.png`,
        ),
        animations: 'disabled',
      });
    }
  }
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.setViewportSize({ width: WIDE, height: HEIGHT });
}

keelTest.use({
  viewport: { width: WIDE, height: HEIGHT },
  deviceScaleFactor: 2,
  colorScheme: 'dark',
  trace: 'off',
});

keelTest.describe('the catalog of applications', { tag: '@panel' }, () => {
  keelTest.describe.configure({ mode: 'serial' });

  keelTest.afterEach(async ({ keelApi }) => {
    const admin = await keelApi.as('admin');
    expect((await admin.call('settings.pref.set', { key: 'lang', value: 'en' })).ok).toBe(true);
  });

  for (const lang of LANGS) {
    keelTest(
      `shows the catalog, the page of an application and the form in ${lang}`,
      async ({ page, keel, keelApi }, info) => {
        keelTest.setTimeout(300_000);
        const admin = await keelApi.as('admin');
        expect((await admin.call('settings.pref.set', { key: 'lang', value: lang })).ok).toBe(true);
        await keel.asAdmin();
        const catalog = page.locator('panel-apps-catalog');
        const cards = catalog.locator('.offer');

        await stub(page, ON);
        await page.goto('/f/hosting.app.catalog');
        await expect(cards).toHaveCount(3);
        await shot(page, info, '01-catalog-empty', lang, { wide: 900, phone: 1400 });

        await stub(page, { ...ON, 'containers.app.list': { data: APP_ROWS, total: 3 } });
        await page.goto('/f/hosting.app.catalog');
        await expect(catalog.locator('.here')).toBeVisible();
        await shot(page, info, '02-catalog-installed', lang, { wide: 1200, phone: 2000 });

        await stub(page, { ...ON, 'hosting.app.catalog': CATALOG_OFF });
        await page.goto('/f/hosting.app.catalog');
        await expect(catalog.locator('.off')).toBeVisible();
        await expect(cards).toHaveCount(3);
        await shot(page, info, '19-entry-containers-off', lang, { wide: 900, phone: 1600 });

        await stub(page, SMALL);
        await page.goto('/f/hosting.app.catalog');
        await expect(catalog.locator('[data-app="nextcloud"] .unfit')).toBeVisible();
        await shot(page, info, '22-catalog-small-server', lang, { wide: 900, phone: 1500 });

        await page.goto('/f/hosting.app.about?app=nextcloud');
        await expect(page.locator('panel-apps-about .refused')).toBeVisible();
        await shot(page, info, '05-app-refused', lang, { wide: 1100, phone: 1900 });

        await stub(page, ON);
        await page.goto('/f/hosting.app.about?app=wordpress');
        await expect(page.locator('panel-apps-about panel-app-meter .bar')).toHaveCount(2);
        await shot(page, info, '04-app', lang, { wide: 1100, phone: 1800 });

        const form = page.locator('panel-apps-install');
        const field = (name: string) => form.locator(`[data-field="${name}"] input`);
        await page.goto('/f/hosting.app.install?app=wordpress');
        await field('domain').fill(DOMAIN);
        await field('title').fill('My blog');
        await field('adminEmail').fill(`admin@${ZONE}`);
        await expect(form.locator('[data-field="dns"]')).toBeVisible();
        await shot(page, info, '06-form', lang, { wide: 1300, phone: 1800 });

        await stub(page, ON);
        await page.route(
          new RegExp(`${API_PREFIX}/call/containers\\.app\\.install(\\?|$)`),
          (route) => route.fulfill({ status: 422, json: REFUSAL }),
        );
        await field('domain').fill(`www.${ZONE}`);
        await field('adminEmail').fill('admin@');
        await form.locator('button.install').click();
        await expect(form.locator('.refused')).toBeVisible();
        await shot(page, info, '07-form-errors', lang, { wide: 1400, phone: 1900 });

        await stub(page, { 'hosting.site.list': { data: [], total: 0 } });
        await page.goto('/f/hosting.site.list');
        await expect(page.locator('panel-sites .ways')).toBeVisible();
        await shot(page, info, '17-entry-sites', lang, { wide: 900, phone: 1200 });
      },
    );
  }
});

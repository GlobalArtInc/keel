import { API_PREFIX, expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Page, TestInfo } from '@playwright/test';
import { join } from 'node:path';
import { APP_ID } from '../products/panel/src/apps/apps.fixtures';
import type { AppShown } from '../products/panel/src/apps/apps';
import {
  ADMIN_LOGIN,
  ADMIN_SECRET,
  APP_STACK,
  FAILED_INSTALL,
  INSTALLED,
  INSTALLING,
  KEPT_APP,
  NO_CERTIFICATE,
  OPERATION,
  SHOW_OFFERS,
  WAITING,
} from '../products/panel/src/apps/show.fixtures';

const TAG = '@panel';
const PAGE = `/f/hosting.app.show?id=${APP_ID}`;
const LANGS = ['en', 'ru'] as const;
const SCHEMES = ['light', 'dark'] as const;
const WIDTHS = [1440, 390];
const HEIGHT = 900;
const PHONE_HEIGHT = 1700;

interface State {
  name: string;
  shown: AppShown;
  ready: string;
  open?: readonly string[];
}

const STATES: readonly State[] = [
  { name: '08-progress', shown: INSTALLING, ready: 'panel-app-progress' },
  { name: '09-progress-failed', shown: FAILED_INSTALL, ready: 'panel-app-progress' },
  { name: '10-installed-first', shown: WAITING, ready: 'panel-app-installed' },
  {
    name: '11-installed-password',
    shown: WAITING,
    ready: 'panel-app-password .secret',
    open: ['button.show-password'],
  },
  { name: '12-installed', shown: INSTALLED, ready: 'panel-app-installed' },
  {
    name: '13-remove-keep-data',
    shown: INSTALLED,
    ready: 'panel-app-remove',
    open: ['button.remove'],
  },
  {
    name: '14-remove-with-data',
    shown: INSTALLED,
    ready: 'panel-app-remove .confirm input',
    open: ['button.remove', 'panel-app-remove .choice.data'],
  },
  { name: '20-installed-no-certificate', shown: NO_CERTIFICATE, ready: 'panel-app-installed' },
  { name: '21-removed-data-kept', shown: KEPT_APP, ready: 'panel-app-kept' },
];

async function answer(page: Page, func: string, data: unknown): Promise<void> {
  await page.route(
    new RegExp(`${API_PREFIX}/call/${func.replaceAll('.', '\\.')}(\\?|$)`),
    (route) => route.fulfill({ json: { ok: true, data, meta: { requestId: 'stub' } } }),
  );
}

async function stand(page: Page, shown: AppShown): Promise<void> {
  await page.unrouteAll({ behavior: 'ignoreErrors' });
  await answer(page, 'containers.app.get', shown);
  await answer(page, 'containers.app.catalog', SHOW_OFFERS);
  await answer(page, 'containers.stack.get', APP_STACK);
  await answer(page, 'task.get', OPERATION);
  await answer(page, 'containers.app.password', { login: ADMIN_LOGIN, password: ADMIN_SECRET });
}

async function shot(page: Page, info: TestInfo, name: string): Promise<void> {
  for (const scheme of SCHEMES) {
    await page.emulateMedia({ colorScheme: scheme });
    for (const width of WIDTHS) {
      await page.setViewportSize({ width, height: width < 600 ? PHONE_HEIGHT : HEIGHT });
      await page.screenshot({
        path: join(info.config.rootDir, 'screens', `${name}-${scheme}-${width}.png`),
        animations: 'disabled',
      });
    }
  }
  await page.setViewportSize({ width: WIDTHS[0], height: HEIGHT });
}

keelTest.use({ viewport: { width: WIDTHS[0], height: HEIGHT }, trace: 'off' });

keelTest.describe('the page of an application', { tag: TAG }, () => {
  keelTest.afterEach(async ({ keelApi }) => {
    const admin = await keelApi.as('admin');
    expect((await admin.call('settings.pref.set', { key: 'lang', value: 'en' })).ok).toBe(true);
  });

  for (const lang of LANGS) {
    keelTest(`shows every state in ${lang}`, async ({ page, keel, keelApi }, info) => {
      keelTest.slow();
      const admin = await keelApi.as('admin');
      expect((await admin.call('settings.pref.set', { key: 'lang', value: lang })).ok).toBe(true);
      await keel.asAdmin();
      for (const state of STATES) {
        await stand(page, state.shown);
        await page.goto(PAGE);
        for (const selector of state.open ?? []) {
          await page.locator(selector).click();
        }
        await expect(page.locator(state.ready).first()).toBeVisible();
        await shot(page, info, `${state.name}-${lang}`);
      }
    });
  }

  keelTest('leaves no password behind the closed window', async ({ page, keel }) => {
    await keel.asAdmin();
    await stand(page, WAITING);
    await page.goto(PAGE);
    await page.locator('button.show-password').click();
    const secret = page.locator('panel-app-password .secret');
    await expect(secret).toHaveText(ADMIN_SECRET);
    await page.keyboard.press('Escape');
    await expect(secret).toBeVisible();
    await page.locator('panel-app-password .saved').click();
    await expect(page.locator('panel-app-password')).toHaveCount(0);
    expect(await page.content()).not.toContain(ADMIN_SECRET);
    const stored = await page.evaluate(() =>
      JSON.stringify([{ ...localStorage }, { ...sessionStorage }, history.state]),
    );
    expect(stored).not.toContain(ADMIN_SECRET);
  });
});

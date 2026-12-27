import { expect, keelApi, keelSite, keelTest } from '@globalart/keel/testing/playwright';
import type { Locator, Page } from '@playwright/test';
import {
  areaLink,
  menuItem,
  openArea,
  openMenuItem,
  openSystemScreen,
  type SystemScreen,
} from './system-menu';

const TAG = '@panel';
const COMPONENTS = 'keel.component.list';
const COMPONENTS_URL = /\/f\/keel\.component\.list$/;
const SITES = 'hosting.site.list';
const SITE_LIST = '/f/hosting.site.list';
const WEB = 'hosting.site';
const WEB_NAME = 'Web server';
const OFF_TITLE = 'Web server is turned off';
const OPEN_COMPONENTS = 'Open Components';

const INSTALLATION: SystemScreen = {
  area: 'system',
  branch: 'system/install',
  title: 'Components',
  func: COMPONENTS,
  view: 'list',
};

function list(page: Page): Locator {
  return page.locator(`keel-list[data-list="${COMPONENTS}"]`);
}

function row(page: Page, name: string): Locator {
  return list(page)
    .locator('phx-list-table .body [role="row"]')
    .filter({ has: page.locator('[data-column="name"]', { hasText: name }) });
}

function state(page: Page, name: string): Locator {
  return row(page, name).locator('[data-column="state"]');
}

keelTest.describe('components', { tag: TAG }, () => {
  keelTest.describe.configure({ mode: 'serial' });

  keelTest.afterAll(async () => {
    const admin = await keelApi(keelSite()).as('admin');
    const envelope = await admin.call('keel.component.on', { ids: [WEB] });
    expect(envelope.ok, JSON.stringify(envelope)).toBe(true);
    await admin.logout();
  });

  keelTest(
    'root turns the web server off without a reload and its old link leads to Components',
    async ({ page, keel }) => {
      await keel.asAdmin();
      await openArea(areaLink(page, 'panel'));
      await expect(menuItem(page, SITES)).toHaveCount(1);
      await openSystemScreen(page, INSTALLATION);
      await expect(
        page.locator('phx-sidebar-item[data-branch="system/install"] phx-sidebar-item').first(),
      ).toHaveAttribute('data-func', COMPONENTS);
      await expect(menuItem(page, COMPONENTS)).toHaveAttribute('aria-current', 'page');
      await expect(state(page, WEB_NAME)).toHaveText('On');
      await expect(row(page, 'nginx')).toHaveAttribute('data-bare', '');
      await row(page, 'nginx').locator('.cell_check label').click();
      for (const action of ['on', 'off', 'install']) {
        await expect(
          list(page).locator(`phx-toolbar button[data-action="${action}"]`),
        ).toBeDisabled();
      }
      await row(page, 'nginx').locator('.cell_check label').click();
      await page.locator('body').evaluate((body) => body.setAttribute('data-kept', 'yes'));

      await row(page, WEB_NAME).locator('.cell_check label').click();
      await list(page).locator('phx-toolbar button[data-action="off"]').click();
      const dialog = page.getByRole('alertdialog');
      await expect(dialog.locator('.title')).toHaveText('Turn off Web server');
      await expect(dialog.locator('phx-banner')).toContainText(
        'nginx and vsftpd stop now and stay stopped after a restart of the server. Sites, files and settings are kept.',
      );
      await expect(
        dialog.locator('.item', {
          hasText:
            'Sites, FTP accounts, Copies, Rules, Schedules and Config files leave the menu for everyone',
        }),
      ).toHaveCount(1);
      await dialog.getByRole('button', { name: 'Turn off', exact: true }).click();

      await expect(state(page, WEB_NAME)).toHaveText('Off');
      await expect(state(page, 'FTP server')).toHaveText('Off with Web server');
      await expect(state(page, 'Site backups')).toHaveText('Off with Web server');
      await openArea(areaLink(page, 'panel'));
      await expect(menuItem(page, 'hosting.user.list')).toBeAttached();
      await expect(menuItem(page, SITES)).toHaveCount(0);
      await expect(page.locator('body')).toHaveAttribute('data-kept', 'yes');

      await page.goto(SITE_LIST);
      await expect(page.getByRole('heading', { name: OFF_TITLE, exact: true })).toBeVisible();
      await page.getByRole('button', { name: OPEN_COMPONENTS, exact: true }).click();
      await expect(page).toHaveURL(COMPONENTS_URL);
      await expect(state(page, WEB_NAME)).toHaveText('Off');
    },
  );

  keelTest(
    'alice has no Sites and the old link refuses her without the button',
    async ({ page, keel }) => {
      await keel.asUser();
      await openArea(areaLink(page, 'panel'));
      await expect(menuItem(page, 'hosting.file-manager')).toBeAttached();
      await expect(menuItem(page, SITES)).toHaveCount(0);
      await page.goto(SITE_LIST);
      await expect(page.getByRole('heading', { name: OFF_TITLE, exact: true })).toBeVisible();
      await expect(
        page.getByText('Web server is turned off on this server. Ask the administrator.'),
      ).toBeVisible();
      await expect(page.getByRole('button', { name: OPEN_COMPONENTS })).toHaveCount(0);
    },
  );

  keelTest(
    'root turns the web server on and Sites and its list are back',
    async ({ page, keel }) => {
      await keel.asAdmin();
      await page.goto(`/f/${COMPONENTS}`);
      await expect(state(page, WEB_NAME)).toHaveText('Off');
      await row(page, WEB_NAME).locator('.cell_check label').click();
      await list(page).locator('phx-toolbar button[data-action="on"]').click();

      await expect(state(page, WEB_NAME)).toHaveText('On');
      await expect(state(page, 'FTP server')).toHaveText(/^On/);
      await openArea(areaLink(page, 'panel'));
      await openMenuItem(page, SITES, 'panel/web');
      await expect(page).toHaveURL(/\/f\/hosting\.site\.list$/);
      await expect(page.locator('keel-list[data-list="hosting.site.list"]')).toBeVisible();
    },
  );
});

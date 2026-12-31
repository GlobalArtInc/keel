import { expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Page, TestInfo } from '@playwright/test';
import { join } from 'node:path';

const WIDE = { width: 1440, height: 760 };
const LOW = { width: 1440, height: 720 };
const PHONE = { width: 390, height: 844 };
const START = '/f/keel.principal.list';
const ZONE_LIST = '/f/dns.zone.browse';
const ZONES = /\/f\/dns\.zone\.browse/;
const MANY_TABS = 12;
const COMPACT_WIDTH = 100;

async function picture(page: Page, info: TestInfo, state: string): Promise<void> {
  const width = page.viewportSize()?.width;
  await page.screenshot({
    path: join(info.config.rootDir, 'screens', `find-${state}-${width}.png`),
    animations: 'disabled',
  });
}

keelTest.describe('find', () => {
  keelTest('Ctrl+K leads from another product to Zones', async ({ page, keel }, info) => {
    await page.setViewportSize(WIDE);
    await keel.asAdmin();
    const active = page.locator('phx-tab-bar [role="tab"][aria-selected="true"]');
    await page.goto(ZONE_LIST);
    await expect(active).toHaveAccessibleName('Zones');
    await page.goto(START);
    await expect(active).toHaveCount(1);

    const search = page.locator('phx-modal');
    const field = search.getByRole('combobox');
    await page.keyboard.press('Control+k');
    await expect(field).toBeFocused();
    await expect(search.getByRole('option').first()).toBeVisible();
    await picture(page, info, 'empty');

    await field.fill('zo');
    await expect(
      search.getByRole('option', { selected: true }).locator('.option__label'),
    ).toHaveText('Zones');
    await picture(page, info, 'query');
    await page.emulateMedia({ colorScheme: 'dark' });
    await picture(page, info, 'dark');

    await field.press('Enter');
    await expect(page).toHaveURL(ZONES);
    await expect(search).toHaveCount(0);
    await expect(active).toHaveAccessibleName('Zones');
  });

  keelTest('a closed tab is found by Ctrl+K and brought back', async ({ page, keel }, info) => {
    await page.setViewportSize(WIDE);
    await keel.asAdmin();
    const active = page.locator('phx-tab-bar [role="tab"][aria-selected="true"]');
    await page.goto(ZONE_LIST);
    await expect(active).toHaveAccessibleName('Zones');
    const zones = page.locator('phx-tab-bar').getByRole('tab', { name: 'Zones', exact: true });
    await zones.hover();
    await zones.locator('.tab__close-button').click();
    await expect(zones).toHaveCount(0);
    await expect(page).not.toHaveURL(ZONES);

    const search = page.locator('phx-modal');
    await page.keyboard.press('Control+k');
    const closed = search.getByRole('group', { name: 'Recently closed' }).getByRole('option');
    await expect(closed).toHaveCount(1);
    await picture(page, info, 'closed');
    await closed.click();

    await expect(page).toHaveURL(ZONES);
    await expect(search).toHaveCount(0);
    await expect(active).toHaveAccessibleName('Zones');
  });

  keelTest(
    'the field of the tab strip opens the same window and Escape gives the focus back',
    async ({ page, keel }, info) => {
      await page.setViewportSize(WIDE);
      await keel.asAdmin();
      await page.goto(START);
      const field = page.locator('phx-tab-bar button[phxPaletteTrigger]');
      await expect(field).toHaveAccessibleName(/Go to/);
      await expect(page.locator('keel-rail [data-rail="find"]')).toHaveCount(0);
      await picture(page, info, 'list');

      await field.click();
      const search = page.locator('phx-modal');
      await expect(search.getByRole('combobox')).toBeFocused();
      await page.keyboard.press('Escape');
      await expect(search).toHaveCount(0);
      await expect(field).toBeFocused();

      await page.goto('/');
      await expect(field).toBeVisible();
      await picture(page, info, 'home');
    },
  );

  keelTest(
    'the field gives its room to many tabs and still opens the window',
    async ({ page, keel }, info) => {
      await page.setViewportSize(WIDE);
      await keel.asAdmin();
      await page.goto(START);
      const field = page.locator('phx-tab-bar button[phxPaletteTrigger]');
      const users = page.locator('phx-sidebar phx-sidebar-item[data-func="keel.principal.list"]');
      for (let added = 0; added < MANY_TABS; added++) {
        await users.hover();
        await users.getByRole('button', { name: 'Open in a new tab' }).click();
      }
      await expect.poll(async () => (await field.boundingBox())?.width).toBeLessThan(COMPACT_WIDTH);
      await picture(page, info, 'many-tabs');

      await field.click();
      await expect(page.locator('phx-modal').getByRole('combobox')).toBeFocused();
    },
  );

  keelTest('eight sections of a long search stay inside the window', async ({ page, keel }) => {
    await page.setViewportSize(LOW);
    await keel.asAdmin();
    await page.goto(START);
    await page.locator('phx-tab-bar button[phxPaletteTrigger]').click();
    const search = page.locator('phx-modal');
    await search.getByRole('combobox').fill('s');
    await expect(search.getByRole('group', { name: 'Sections' }).getByRole('option')).toHaveCount(
      8,
    );
    await expect(search.locator('.footer')).toBeInViewport({ ratio: 1 });
  });

  keelTest(
    'on a phone the magnifier opens a window of the whole width that hints at no keys',
    async ({ page, keel }, info) => {
      await page.setViewportSize(PHONE);
      await keel.asAdmin();
      await page.goto(START);
      const magnifier = page.locator('phx-topbar [data-rail="find"] button');
      await expect(magnifier).toBeVisible();
      await expect(page.locator('phx-tab-bar button[phxPaletteTrigger]')).toBeHidden();
      await picture(page, info, 'phone');

      const search = page.locator('phx-modal');
      await magnifier.click();
      await expect(search.getByRole('combobox')).toBeFocused();
      await expect(search.getByRole('option').first()).toBeVisible();
      await expect(search.locator('.footer')).toBeHidden();
      await picture(page, info, 'empty');

      await search.getByRole('combobox').fill('zo');
      await expect(search.getByRole('option').first()).toBeVisible();
      await picture(page, info, 'query');
    },
  );
});

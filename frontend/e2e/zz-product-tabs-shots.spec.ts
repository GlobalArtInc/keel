import { expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Page, TestInfo } from '@playwright/test';
import { join } from 'node:path';
import { areaLink } from './system-menu';

const WIDE = { width: 1440, height: 900 };
const PHONE = { width: 390, height: 844 };
const OTHERS = [
  'dns.zone.browse',
  'dns.report.zones',
  'dns.template.list',
  'settings.list',
  'note.list',
];
const KUBE = [
  'kube.cluster.overview',
  'kube.node.list',
  'kube.namespace.list',
  'kube.pod.list',
  'kube.event.list',
];

async function visit(page: Page, func: string): Promise<void> {
  await page.goto(`/f/${func}`);
  await expect(page.locator('phx-tab-bar [role="tab"][aria-selected="true"]')).toBeVisible();
  await expect(page.locator('phx-layout phx-loader')).toHaveCount(0);
}

async function picture(page: Page, info: TestInfo, state: string): Promise<void> {
  await page.screenshot({
    path: join(info.config.rootDir, 'screens', `product-tabs-${state}.png`),
    animations: 'disabled',
  });
}

for (const scheme of ['dark', 'light'] as const) {
  keelTest(`pictures of the tabs of a product, ${scheme}`, async ({ page, keel }, info) => {
    await page.setViewportSize(WIDE);
    await page.emulateMedia({ colorScheme: scheme });
    await keel.asAdmin();
    for (const func of [...OTHERS, ...KUBE]) {
      await visit(page, func);
    }
    await picture(page, info, `kubernetes-${scheme}`);
    await areaLink(page, 'dns/zones').click();
    await expect(page).toHaveURL(/dns\.template\.list/);
    await picture(page, info, `dns-${scheme}`);
    await page.locator('phx-tab-bar .tally').click();
    await expect(page.locator('phx-dropdown-item.open-tab').first()).toBeVisible();
    await picture(page, info, `list-${scheme}`);
    await page.locator('.finder__menu').waitFor();
    await page.keyboard.type('no');
    await picture(page, info, `search-${scheme}`);
    await page.keyboard.press('Escape');
    await page.keyboard.press('Escape');
    await page.locator('keel-areas a[data-home]').click();
    await expect(page).toHaveURL(/\/$/);
    await picture(page, info, `home-${scheme}`);
  });
}

keelTest('pictures of a phone', async ({ page, keel }, info) => {
  await page.setViewportSize(PHONE);
  await keel.asAdmin();
  await page.goto('/f/dns.zone.browse');
  await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
  await picture(page, info, 'phone');
  await page.locator('phx-topbar').getByRole('button', { name: 'Menu', exact: true }).click();
  await areaLink(page, 'kube/resources').click();
  await expect(page.locator('phx-sidebar')).toHaveAttribute('data-menu', 'kube/resources');
  await picture(page, info, 'phone-menu');
});

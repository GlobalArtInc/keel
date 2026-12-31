import type { Envelope, Id, Page } from '@globalart/keel/meta';
import { E2E_LOGINS, E2E_SCRIPT, expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Page as BrowserPage, Locator, TestInfo } from '@playwright/test';
import { join } from 'node:path';

interface ZoneRow {
  id: Id;
  name: string;
}

const ACCOUNTS = '/f/keel.account.list';
const ZONES = '/f/dns.zone.browse';
const SIZES = [
  { width: 1440, height: 900 },
  { width: 390, height: 844 },
];
const PHONE = SIZES[1];
const PINNED_LIST = 'hosting.backup.overview';
const CLI_ZONE_VARIABLE = 'KEEL_E2E_DNS_ZONE';
const RECORD = { type: 'A', name: 'beside', value: '192.0.2.20' };
const PREF_SET_CALL = '/call/settings.pref.set';
const ROW_HEADER_LIMIT = 60;
const WIDENED_BY = 50;
const SHOTS = [
  { state: 'list', address: ZONES, screen: 'keel-list[data-list="dns.zone.browse"]' },
  { state: 'tree', address: ACCOUNTS, screen: 'keel-tree[data-tree="keel.account.list"]' },
  {
    state: 'object',
    address: '/f/update.check',
    screen: 'keel-object[data-object="update.check"]',
  },
];

function cliZone(): string {
  const zone = process.env[CLI_ZONE_VARIABLE];
  if (zone === undefined || zone === '') {
    throw new Error(
      `${CLI_ZONE_VARIABLE} is not set; ${E2E_SCRIPT} creates that zone over the CLI`,
    );
  }
  return zone;
}

function zoneId(listed: Envelope<Page<ZoneRow>>, name: string): Id {
  const row = listed.ok ? listed.data.data.find((zone) => zone.name === name) : undefined;
  if (row === undefined) {
    throw new Error(`dns.zone.list does not show the zone ${name} to alice`);
  }
  return row.id;
}

async function picture(page: BrowserPage, info: TestInfo, state: string): Promise<void> {
  const width = page.viewportSize()?.width;
  await page.screenshot({
    path: join(info.config.rootDir, 'screens', `head-${state}-${width}.png`),
    animations: 'disabled',
  });
}

async function boxOf(target: Locator): Promise<{ width: number; height: number }> {
  const box = await target.boundingBox();
  if (box === null) {
    throw new Error('the element has no box');
  }
  return box;
}

async function savedPref(page: BrowserPage, change: () => Promise<void>): Promise<void> {
  const answered = page.waitForResponse((response) => response.url().endsWith(PREF_SET_CALL));
  await change();
  expect((await answered).ok()).toBe(true);
}

keelTest.describe('layouts', () => {
  keelTest(
    'a list keeps its heading in one row and a widened column over a reload',
    async ({ page, keel }) => {
      await page.setViewportSize(SIZES[0]);
      await keel.asUser();
      await page.goto(ZONES);
      const list = page.locator('keel-list[data-list="dns.zone.browse"]');
      const header = list.locator('phx-page-header');
      await expect(header.locator('.count')).toHaveText(/^[\d,]+$/);
      expect((await boxOf(header)).height).toBeLessThanOrEqual(ROW_HEADER_LIMIT);

      const column = list.locator('[role="columnheader"][data-column="name"]');
      const handle = column.getByRole('separator');
      const before = (await boxOf(column)).width;
      await savedPref(page, () => handle.press('Shift+ArrowRight'));
      const widened = (await boxOf(column)).width;
      expect(widened).toBeGreaterThanOrEqual(before + WIDENED_BY - 1);

      await page.reload();
      await expect.poll(async () => (await boxOf(column)).width).toBeCloseTo(widened, 0);
      await savedPref(page, () => handle.press('Home'));
    },
  );

  for (const size of SIZES) {
    keelTest(
      `the heading stands with its path on a list, a tree and an object at ${size.width} px`,
      async ({ page, keel }, info) => {
        await page.setViewportSize(size);
        await keel.asAdmin();
        for (const { state, address, screen } of SHOTS) {
          await page.goto(address);
          const heading = page.locator(screen).getByRole('heading', { level: 1 });
          await expect(heading).toBeVisible();
          if (state === 'tree') {
            await expect(heading).toHaveAccessibleName(
              size === PHONE ? 'Accounts' : 'Access › Accounts',
            );
            await expect(page.locator(`${screen} phx-tree-node`).first()).toBeVisible();
          }
          await picture(page, info, state);
        }
      },
    );

    keelTest(
      `the heading of the files stands alone at ${size.width} px`,
      { tag: '@panel' },
      async ({ page, keel }, info) => {
        await page.setViewportSize(size);
        await keel.asUser();
        await page.goto('/f/hosting.file-manager');
        await expect(page.locator('panel-file-manager phx-select')).toBeVisible();
        await picture(page, info, 'files');
      },
    );
  }

  keelTest(
    'the account tree opens at the root and expands level by level',
    async ({ page, keel }) => {
      await keel.asAdmin();
      await page.goto(ACCOUNTS);
      const tree = page.locator('keel-tree[data-tree="keel.account.list"]');
      await expect(tree).toHaveAttribute('data-phase', 'loaded');
      const nodes = tree.locator('phx-tree-node');
      await expect(nodes).toHaveText([E2E_LOGINS.admin]);

      await nodes.first().locator('.chevron').click();
      await expect(nodes).toHaveCount(2);
      await nodes.nth(1).locator('.chevron').click();
      await expect(nodes).toHaveCount(3);

      await nodes.nth(2).click();
      const bar = tree.locator('phx-selection-bar');
      await expect(bar.getByRole('button', { name: 'Edit' })).toBeVisible();
    },
  );

  for (const size of SIZES) {
    keelTest(
      `a zone name opens its records and back returns to the list at ${size.width} px`,
      async ({ page, keel, keelApi }) => {
        const name = cliZone();
        const record = `beside-${size.width}`;
        const alice = await keelApi.as('user');
        const zone = zoneId(
          await alice.call<Page<ZoneRow>>('dns.zone.list', { search: name }),
          name,
        );
        const created = await alice.call('dns.record.create', { zone, ...RECORD, name: record });
        await alice.logout();
        expect(created.ok).toBe(true);

        await page.setViewportSize(size);
        await keel.asUser();
        await page.goto(ZONES);
        const zones = page.locator('keel-list[data-list="dns.zone.browse"]');
        await zones.locator('a.link', { hasText: name }).click();
        await expect(page).toHaveURL(
          new RegExp(`/f/dns\\.record\\.list\\?zone_id=${zone}&nameservers=1$`),
        );
        await expect(page.getByText(`DNS records: ${name}`)).toBeVisible();
        const records = page.locator('keel-list[data-list="dns.record.list"]');
        await expect(records.locator('a.link', { hasText: record })).toBeVisible();

        await page.goBack();
        await expect(page).toHaveURL(new RegExp(`${ZONES.replace(/\./g, '\\.')}$`));
        await expect(zones.locator('a.link', { hasText: name })).toBeVisible();
        await expect(zones.locator('phx-page-header button.leading')).toHaveCount(0);

        await zones.locator('a.link', { hasText: name }).click();
        await expect(records.locator('a.link', { hasText: record })).toBeVisible();
        await records.locator('phx-page-header button.leading').click();
        await expect(zones.locator('a.link', { hasText: name })).toBeVisible();
      },
    );
  }

  keelTest(
    'a phone keeps the main action under the pinned filter and with its words',
    { tag: '@panel' },
    async ({ page, keel }) => {
      await page.setViewportSize(PHONE);
      await keel.asUser();
      await page.goto(`/f/${PINNED_LIST}`);
      const header = page.locator(`keel-list[data-list="${PINNED_LIST}"] phx-page-header`);
      const pinned = header.locator('button[data-pinned="state"]');
      const action = header.locator('phx-toolbar button[data-action="create"]');
      await expect(pinned).toBeVisible();
      await expect(action).toBeVisible();
      await expect(action).toHaveText(/\S/, { useInnerText: true });
      const above = await pinned.boundingBox();
      const below = await action.boundingBox();
      if (above === null || below === null) {
        throw new Error('the pinned filter or the main action has no box');
      }
      expect(below.y).toBeGreaterThanOrEqual(above.y + above.height);
    },
  );
});

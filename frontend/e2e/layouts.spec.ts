import type { Envelope, Id, Page } from '@globalart/keel/meta';
import { E2E_LOGINS, E2E_SCRIPT, expect, keelTest } from '@globalart/keel/testing/playwright';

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

keelTest.describe('layouts', () => {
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

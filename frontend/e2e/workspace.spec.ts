import type { Id } from '@globalart/keel/meta';
import { expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Locator, Page } from '@playwright/test';
import { areaLink } from './system-menu';

interface ZoneRow {
  id: Id;
}

interface Zone {
  id: Id;
  name: string;
}

const ZONE_LIST = '/f/dns.zone.browse';
const RECORD_LIST = 'dns.record.list';
const OPEN_NEW = 'Open in a new tab';
const HIDDEN = 'Show hidden tabs';
const CLOSE_ALL = 'Close all tabs';
const NARROW = { width: 900, height: 700 };
const MANY = 14;

function openPages(page: Page): Locator {
  return page.locator('phx-tab-bar [role="tab"]');
}

function block(page: Page): Locator {
  return page.locator('phx-tab-bar .cluster_joined [role="tab"]');
}

function dnsItem(page: Page): Locator {
  return page.locator('phx-sidebar phx-sidebar-item[data-func="dns.zone.browse"]');
}

function zones(page: Page): Locator {
  return page.locator('keel-list[data-list="dns.zone.browse"]');
}

function zoneRow(page: Page, zone: string): Locator {
  return zones(page)
    .locator('phx-list-table .body [role="row"]')
    .filter({ has: page.locator('[data-column="name"]', { hasText: zone }) });
}

function searchBox(page: Page): Locator {
  return zones(page).locator('input[type="search"]');
}

async function search(page: Page, text: string): Promise<void> {
  await searchBox(page).fill(text);
  await searchBox(page).press('Enter');
}

async function openRecords(page: Page, zone: string): Promise<void> {
  await zoneRow(page, zone).locator('[data-column="state"]').dblclick();
  await expect(page).toHaveURL(new RegExp(`${RECORD_LIST.replace(/\./g, '\\.')}\\?zone_id=`));
  await expect(page.getByRole('heading', { name: `DNS records: ${zone}` })).toBeVisible();
}

async function openAnother(page: Page): Promise<void> {
  await page.mouse.move(NARROW.width / 2, NARROW.height / 2);
  await areaLink(page, 'dns/zones').hover();
  await dnsItem(page).hover();
  await dnsItem(page).getByRole('button', { name: OPEN_NEW }).click();
}

async function pageEdge(page: Page): Promise<{ gap: number; surface: boolean }> {
  return page.evaluate(() => {
    const strip = document.querySelector('phx-tab-bar');
    const content = document.querySelector('phx-layout .phx-layout__content > .page');
    if (strip === null || content === null) {
      throw new Error('no strip or no page');
    }
    const bottom = strip.getBoundingClientRect().bottom;
    const bounds = content.getBoundingClientRect();
    const probe = document.body.appendChild(document.createElement('div'));
    probe.style.backgroundColor = 'var(--phx-surface)';
    const surface = getComputedStyle(probe).backgroundColor;
    probe.remove();
    let element = document.elementFromPoint(bounds.left + bounds.width / 2, bottom + 2);
    while (element !== null && getComputedStyle(element).backgroundColor === 'rgba(0, 0, 0, 0)') {
      element = element.parentElement;
    }
    if (element === null) {
      return { gap: Number.NaN, surface: false };
    }
    return {
      gap: Math.round(element.getBoundingClientRect().top - bottom),
      surface: getComputedStyle(element).backgroundColor === surface,
    };
  });
}

const test = keelTest.extend<{ zonePair: [Zone, Zone] }>({
  zonePair: async ({ keelApi }, use) => {
    const reseller = await keelApi.as('reseller');
    const suffix = Date.now().toString(36);
    const create = async (name: string): Promise<Zone> => {
      const created = await reseller.call<ZoneRow>('dns.zone.create', { name });
      if (!created.ok) {
        throw new Error(`dns.zone.create refused ${name}: ${created.error.key}`);
      }
      return { id: created.data.id, name };
    };
    const pair: [Zone, Zone] = [
      await create(`tabs-one-${suffix}.e2e.test`),
      await create(`tabs-two-${suffix}.e2e.test`),
    ];
    await use(pair);
    const removed = await reseller.call('dns.zone.delete', { ids: pair.map((zone) => zone.id) });
    await reseller.logout();
    expect(removed.ok).toBe(true);
  },
});

test.describe('workspace', () => {
  test('a zone opened from the list joins its block and the next one replaces it', async ({
    page,
    keel,
    zonePair,
  }) => {
    const [first, second] = zonePair;
    await keel.asReseller();
    await page.goto(ZONE_LIST);
    await openRecords(page, first.name);
    await expect(block(page)).toHaveCount(2);
    const count = await openPages(page).count();

    await block(page).first().click();
    await openRecords(page, second.name);
    await expect(block(page)).toHaveCount(2);
    await expect(openPages(page)).toHaveCount(count);

    await block(page).first().hover();
    await block(page).first().locator('.tab__close-button').click();
    await expect(block(page)).toHaveCount(0);
    await expect(openPages(page)).toHaveCount(count - 2);
    await expect(page).not.toHaveURL(/dns\./);
  });

  test('two tabs of one section keep their own search', async ({ page, keel, zonePair }) => {
    const [first, second] = zonePair;
    await keel.asReseller();
    await page.goto(ZONE_LIST);
    await expect(zoneRow(page, first.name)).toHaveCount(1);
    await openAnother(page);
    await expect(page).toHaveURL(/\/f\/dns\.zone\.browse\?_tab=2$/);
    const tabs = openPages(page).filter({ hasText: 'DNS' });
    await expect(tabs).toHaveCount(2);
    await search(page, second.name);
    await expect(zoneRow(page, first.name)).toHaveCount(0);

    await tabs.first().click();
    await expect(searchBox(page)).toHaveValue('');
    await search(page, first.name);
    await expect(zoneRow(page, second.name)).toHaveCount(0);

    await tabs.last().click();
    await expect(searchBox(page)).toHaveValue(second.name);
    await expect(zoneRow(page, second.name)).toHaveCount(1);
    await tabs.first().click();
    await expect(searchBox(page)).toHaveValue(first.name);
    await expect(zoneRow(page, first.name)).toHaveCount(1);
  });

  test('what does not fit is in the list of hidden tabs, closed one by one or all at once', async ({
    page,
    keel,
    zonePair,
  }) => {
    const [first] = zonePair;
    await page.setViewportSize(NARROW);
    await keel.asReseller();
    await page.goto(ZONE_LIST);
    await expect(zoneRow(page, first.name)).toHaveCount(1);
    for (let tab = 2; tab <= MANY; tab++) {
      await openAnother(page);
      await expect(page).toHaveURL(new RegExp(`_tab=${tab}$`));
    }
    const more = page.getByRole('button', { name: HIDDEN });
    await expect(more).toBeVisible();
    await more.click();
    const rows = page.locator('phx-dropdown-item.hidden-tab');
    const hidden = await rows.count();
    expect(hidden).toBeGreaterThan(1);
    await rows.first().locator('.hidden-tab__close').click();
    await expect(rows).toHaveCount(hidden - 1);

    await page.getByText(CLOSE_ALL, { exact: true }).click();
    await expect(more).toHaveCount(0);
    await expect(openPages(page).filter({ hasText: 'DNS' })).toHaveCount(0);
  });

  test('every screen starts with a surface right where the strip ends', async ({
    page,
    keel,
    zonePair,
  }) => {
    await keel.asAdmin();
    const screens = [
      '/',
      ZONE_LIST,
      `/f/${RECORD_LIST}?zone_id=${zonePair[0].id}`,
      '/f/dns.zone.create',
      '/f/dns.report.zones',
      '/f/keel.account.list',
      '/f/keel.principal.list',
      '/f/keel.logs.stream',
      '/f/update.check',
      '/f/auth.totp.enroll',
      '/f/nothing.at.all',
      '/no-such-page',
    ];
    for (const url of screens) {
      await page.goto(url);
      await expect(page.locator('phx-layout h1, phx-layout phx-not-found').first()).toBeVisible();
      await expect(page.locator('phx-layout phx-loader')).toHaveCount(0);
      expect(await pageEdge(page), url).toEqual({ gap: 0, surface: true });
    }
  });
});

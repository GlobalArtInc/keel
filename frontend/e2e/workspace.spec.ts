import type { Id } from '@globalart/keel/meta';
import { expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Locator, Page, TestInfo } from '@playwright/test';
import { join } from 'node:path';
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
const OPEN_TABS = /^Open tabs: \d+$/;
const FIND_TAB = 'Find among all tabs';
const CLOSE_ALL_TABS = 'Close all in DNS';
const ZONES_TAB = 'Zones';
const ZONES_NAME = /^Zones( \u00b7 .+)?$/;
const RECENTLY_CLOSED = 'Recently closed';
const UNSAVED_TEXT = 'unsaved.e2e.test';
const NARROW = { width: 900, height: 700 };
const WIDE = { width: 1440, height: 900 };
const MANY = 14;

function openPages(page: Page): Locator {
  return page.locator('phx-tab-bar [role="tab"]');
}

function block(page: Page): Locator {
  return page.locator('phx-tab-bar .cluster_joined [role="tab"]');
}

function dnsTabs(page: Page): Locator {
  return page.locator('phx-tab-bar').getByRole('tab', { name: ZONES_NAME });
}

async function fromTabMenu(page: Page, tab: Locator, item: string): Promise<void> {
  await tab.click({ button: 'right' });
  await page.getByRole('menuitem', { name: item, exact: true }).click();
}

async function dragBefore(page: Page, moved: Locator, target: Locator): Promise<void> {
  const from = await moved.boundingBox();
  const to = await target.boundingBox();
  if (from === null || to === null) {
    throw new Error('a tab to drag is not on the screen');
  }
  await page.mouse.move(from.x + from.width / 2, from.y + from.height / 2);
  await page.mouse.down();
  await page.mouse.move(to.x + 4, to.y + to.height / 2, { steps: 12 });
  await page.mouse.up();
}

function stripBlocks(page: Page): Locator {
  return page
    .locator('phx-tab-bar [role="tablist"] [data-cluster]')
    .filter({ has: page.getByRole('tab', { name: ZONES_NAME }) });
}

function listedTabs(page: Page): Locator {
  return page.locator('phx-dropdown-item.open-tab[data-cluster]');
}

async function attributeOfEach(items: Locator, name: string): Promise<string[]> {
  return items.evaluateAll(
    (elements, attribute) => elements.map((element) => element.getAttribute(attribute) ?? ''),
    name,
  );
}

async function holdOver(page: Page, target: Locator): Promise<void> {
  const box = await target.boundingBox();
  if (box === null) {
    throw new Error('a drag has nowhere to go');
  }
  await page.mouse.move(box.x + box.width / 2, box.y + 4, { steps: 12 });
}

async function fillNewForm(page: Page, list: string, form: string): Promise<void> {
  await page.locator(`keel-list[data-list="${list}"] [data-action="create"]`).click();
  const fields = page.locator(`keel-form[data-form="${form}"]`).getByRole('textbox');
  await fields.first().fill(UNSAVED_TEXT);
}

async function picture(page: Page, info: TestInfo, state: string): Promise<void> {
  const width = page.viewportSize()?.width;
  await page.screenshot({
    path: join(info.config.rootDir, 'screens', `tabs-${state}-${width}.png`),
    animations: 'disabled',
  });
}

function noteTabs(page: Page): Locator {
  return page.locator('phx-tab-bar').getByRole('tab', { name: 'Notes', exact: true });
}

function sidebarItem(page: Page, func: string): Locator {
  return page.locator(`phx-sidebar phx-sidebar-item[data-func="${func}"]`);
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

async function openAnother(
  page: Page,
  func = 'dns.zone.browse',
  area = 'dns/zones',
): Promise<void> {
  const size = page.viewportSize() ?? NARROW;
  await page.mouse.move(size.width / 2, size.height / 2);
  await areaLink(page, area).hover();
  await sidebarItem(page, func).hover();
  await sidebarItem(page, func).getByRole('button', { name: OPEN_NEW }).click();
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

    await expect(block(page).last().locator('.tab__icon')).toHaveCount(0);
    await expect(block(page).first().locator('.tab__label')).toHaveCount(0);
    await block(page).first().click();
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
    const tabs = openPages(page).filter({ hasText: ZONES_TAB });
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

  test('equal tabs say how they differ and a closed one comes back with its search', async ({
    page,
    keel,
    zonePair,
  }, info) => {
    const [first, second] = zonePair;
    await page.setViewportSize(WIDE);
    await keel.asReseller();
    await page.goto(ZONE_LIST);
    await expect(zoneRow(page, first.name)).toHaveCount(1);
    await search(page, first.name);
    await openAnother(page);
    await expect(page).toHaveURL(/_tab=2$/);
    await search(page, second.name);
    await expect(dnsTabs(page).first()).toHaveAttribute(
      'aria-label',
      `${ZONES_TAB} \u00b7 \u201c${first.name}\u201d`,
    );
    await expect(dnsTabs(page).last()).toHaveAttribute(
      'aria-label',
      `${ZONES_TAB} \u00b7 \u201c${second.name}\u201d`,
    );
    await expect(zoneRow(page, second.name)).toHaveCount(1);
    await picture(page, info, 'equal');

    await page.emulateMedia({ colorScheme: 'dark' });
    await dnsTabs(page).last().locator('.tab__close-button').click();
    await expect(dnsTabs(page)).toHaveCount(1);
    await expect(dnsTabs(page)).toHaveAttribute('aria-label', ZONES_TAB);

    await page.getByRole('button', { name: OPEN_TABS }).click();
    await expect(page.getByText(RECENTLY_CLOSED, { exact: true })).toBeVisible();
    const closed = page
      .locator('phx-dropdown-item.open-tab')
      .filter({ has: page.locator('.open-tab__reopen') });
    await expect(closed).toHaveCount(1);
    await closed.hover();
    await picture(page, info, 'closed');
    await closed.click();

    await expect(page).toHaveURL(/_tab=2$/);
    await expect(dnsTabs(page)).toHaveCount(2);
    await expect(searchBox(page)).toHaveValue(second.name);
    await expect(zoneRow(page, second.name)).toHaveCount(1);
    await expect(zoneRow(page, first.name)).toHaveCount(0);
  });

  test('what does not fit is found in the list of open tabs and closed there', async ({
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
    await openRecords(page, first.name);
    const child = await block(page).last().getAttribute('aria-label');
    expect(child).not.toBeNull();
    await dnsTabs(page).first().click();
    await expect(block(page)).toHaveCount(0);

    const tally = page.getByRole('button', { name: OPEN_TABS });
    await tally.click();
    const names = page.locator('phx-dropdown-item.open-tab[aria-keyshortcuts] .open-tab__name');
    const listed = await names.count();
    expect(listed).toBeGreaterThanOrEqual(MANY);
    const box = page.getByRole('textbox', { name: FIND_TAB });
    await box.fill(child ?? '');
    await expect(names).toHaveText([`${ZONES_TAB} \u203a ${child}`]);
    await box.press('Enter');
    await expect(page).toHaveURL(new RegExp(`${RECORD_LIST.replace(/\./g, '\\.')}\\?zone_id=`));
    await expect(block(page)).toHaveCount(2);

    await tally.click();
    const rows = page.locator('phx-dropdown-item.open-tab[aria-keyshortcuts]');
    await expect(rows).toHaveCount(listed);
    await rows.first().hover();
    await rows.first().locator('.open-tab__close').click();
    await expect(rows).toHaveCount(listed - 1);

    await page.getByRole('menuitem', { name: CLOSE_ALL_TABS }).click();
    await expect(dnsTabs(page)).toHaveCount(0);
  });

  test('a dragged tab stays where it was dropped after a reload', async ({ page, keel }) => {
    await keel.asReseller();
    await page.goto(ZONE_LIST);
    await openAnother(page);
    await expect(page).toHaveURL(/_tab=2$/);
    await expect(dnsTabs(page)).toHaveCount(2);

    await dragBefore(page, dnsTabs(page).last(), dnsTabs(page).first());
    await dnsTabs(page).last().click();
    await expect(page).toHaveURL(/dns\.zone\.browse$/);

    await page.reload();
    await expect(dnsTabs(page)).toHaveCount(2);
    await dnsTabs(page).first().click();
    await expect(page).toHaveURL(/_tab=2$/);
  });

  test('tabs are dragged between the strip and the list of open tabs', async ({ page, keel }) => {
    await page.setViewportSize(NARROW);
    await keel.asReseller();
    await page.goto(ZONE_LIST);
    for (let tab = 2; tab <= MANY; tab++) {
      await openAnother(page);
      await expect(page).toHaveURL(new RegExp(`_tab=${tab}$`));
    }
    await dnsTabs(page).first().click();
    await expect(page).toHaveURL(/dns\.zone\.browse$/);

    const tally = page.getByRole('button', { name: OPEN_TABS });
    const blocks = stripBlocks(page);
    const rows = listedTabs(page);
    await tally.click();
    await expect(rows).toHaveCount(MANY);
    const shown = await attributeOfEach(blocks, 'data-cluster');
    const listed = await attributeOfEach(rows, 'data-cluster');
    const hidden = listed.filter((tab) => !shown.includes(tab));
    expect(hidden.length).toBeGreaterThan(0);
    const [moved] = hidden;

    const row = rows.and(page.locator(`[data-cluster="${moved}"]`));
    await row.scrollIntoViewIfNeeded();
    await dragBefore(page, row, blocks.nth(1));
    await expect(rows).toHaveCount(0);
    await expect(blocks.nth(1)).toHaveAttribute('data-cluster', moved);
    await page.reload();
    await expect(blocks.nth(0)).toHaveAttribute('data-cluster', shown[0]);
    await expect(blocks.nth(1)).toHaveAttribute('data-cluster', moved);
    await expect(blocks.nth(2)).toHaveAttribute('data-cluster', shown[1]);

    await blocks.first().hover();
    await page.mouse.down();
    await holdOver(page, tally);
    await expect(rows).toHaveCount(MANY);
    const before = await attributeOfEach(rows, 'data-cluster');
    await holdOver(page, rows.nth(3));
    await page.mouse.up();
    const after = [before[1], before[2], before[0], ...before.slice(3)];
    await expect.poll(() => attributeOfEach(rows, 'data-cluster')).toEqual(after);

    await page.reload();
    await tally.click();
    await expect.poll(() => attributeOfEach(rows, 'data-cluster')).toEqual(after);
  });

  test('a pinned tab stands in front and stays through Close all', async ({ page, keel }) => {
    await keel.asReseller();
    await page.goto(ZONE_LIST);
    await openAnother(page);
    await expect(page).toHaveURL(/_tab=2$/);

    await fromTabMenu(page, dnsTabs(page).last(), 'Pin');
    await expect(dnsTabs(page).first().locator('.tab__title')).toHaveCount(0);
    await fromTabMenu(page, dnsTabs(page).last(), 'Close all');
    await expect(dnsTabs(page)).toHaveCount(1);

    await page.reload();
    await expect(dnsTabs(page)).toHaveCount(1);
    await dnsTabs(page).click();
    await expect(page).toHaveURL(/_tab=2$/);
  });

  test('Close to the right asks about unsaved forms once', async ({ page, keel }) => {
    await keel.asReseller();
    await page.goto(ZONE_LIST);
    const first = dnsTabs(page).first();
    await openAnother(page);
    await expect(page).toHaveURL(/_tab=2$/);
    await fillNewForm(page, 'dns.zone.browse', 'dns.zone.create');
    await first.click();
    await expect(page).toHaveURL(/dns\.zone\.browse$/);
    await openAnother(page, 'dns.template.list');
    await expect(page).toHaveURL(/dns\.template\.list$/);
    await fillNewForm(page, 'dns.template.list', 'dns.template.create');
    await first.click();
    await expect(page).toHaveURL(/dns\.zone\.browse$/);
    const count = await openPages(page).count();
    const dialog = page.getByRole('alertdialog');

    await fromTabMenu(page, first, 'Close to the right');
    await expect(dialog).toContainText('in 2 tabs');
    await dialog.getByRole('button', { name: 'Stay', exact: true }).click();
    await expect(openPages(page)).toHaveCount(count);

    await fromTabMenu(page, first, 'Close to the right');
    await dialog.getByRole('button', { name: 'Leave', exact: true }).click();
    await expect(dialog).toHaveCount(0);
    await expect(dnsTabs(page)).toHaveCount(1);
    await expect(openPages(page).last()).toHaveAttribute('aria-label', ZONES_TAB);
  });

  test('each product keeps its own strip and a click on it comes back to its last tab', async ({
    page,
    keel,
  }) => {
    await keel.asReseller();
    await page.goto(ZONE_LIST);
    await expect(dnsTabs(page)).toHaveCount(1);
    await areaLink(page, 'demo').click();
    await expect(page).toHaveURL(/\/f\/note\.list$/);
    await expect(dnsTabs(page)).toHaveCount(0);
    await openAnother(page, 'note.tag.list', 'demo');
    await expect(page).toHaveURL(/\/f\/note\.tag\.list$/);

    await areaLink(page, 'dns/zones').click();
    await expect(page).toHaveURL(/\/f\/dns\.zone\.browse$/);
    await expect(dnsTabs(page)).toHaveCount(1);
    await expect(noteTabs(page)).toHaveCount(0);

    await page.reload();
    await expect(dnsTabs(page)).toHaveCount(1);
    await expect(noteTabs(page)).toHaveCount(0);
    await areaLink(page, 'demo').click();
    await expect(page).toHaveURL(/\/f\/note\.tag\.list$/);
    await expect(noteTabs(page)).toHaveCount(1);
  });

  test('the list finds a tab of another product and Close all leaves the others alone', async ({
    page,
    keel,
  }) => {
    await keel.asReseller();
    await page.goto(ZONE_LIST);
    await expect(dnsTabs(page)).toHaveCount(1);
    await areaLink(page, 'demo').click();
    await expect(noteTabs(page)).toHaveCount(1);

    await page.getByRole('button', { name: OPEN_TABS }).click();
    const box = page.getByRole('textbox', { name: FIND_TAB });
    await box.fill(ZONES_TAB);
    await box.press('Enter');
    await expect(page).toHaveURL(/\/f\/dns\.zone\.browse$/);
    await expect(dnsTabs(page)).toHaveCount(1);
    await expect(noteTabs(page)).toHaveCount(0);

    await fromTabMenu(page, dnsTabs(page), 'Close all');
    await expect(dnsTabs(page)).toHaveCount(0);
    await areaLink(page, 'demo').click();
    await expect(noteTabs(page)).toHaveCount(1);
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

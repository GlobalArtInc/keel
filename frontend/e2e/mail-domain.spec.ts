import { API_PREFIX, expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Locator, Page } from '@playwright/test';
import { menuItem } from './system-menu';

const TAG = '@panel';
const LIST = 'hosting.mail.domain.list';
const LIST_URL = `/f/${LIST}`;
const RECORDS_CALL = new RegExp(`${API_PREFIX}/call/hosting\\.mail\\.record\\.list`);
const HERE = 'mail-here.e2e.test';
const ELSEWHERE = 'mail-elsewhere.e2e.test';

function selectedTab(page: Page): Locator {
  return page.locator('phx-tab-bar [role="tab"][aria-selected="true"]');
}

function listTab(page: Page): Locator {
  return page.locator('phx-tab-bar').getByRole('tab', { name: 'Mail', exact: true });
}

function domainPage(page: Page): Locator {
  return page.locator('panel-mail-domain');
}

async function openFromList(page: Page, domain: string): Promise<void> {
  await page.goto(LIST_URL);
  await page
    .locator(`keel-list[data-list="${LIST}"]`)
    .getByRole('link', { name: domain, exact: true })
    .click();
}

keelTest.describe('the page of a mail domain', { tag: TAG }, () => {
  keelTest.describe.configure({ mode: 'serial' });

  keelTest(
    'publishes into a zone here once and opens that zone',
    async ({ page, keel, keelApi }) => {
      const session = await keelApi.as('user');
      expect((await session.call('dns.zone.create', { name: HERE })).ok).toBe(true);
      expect((await session.call('hosting.mail.domain.create', { name: HERE })).ok).toBe(true);
      await keel.asUser();
      await openFromList(page, HERE);
      const shown = domainPage(page);
      await expect(selectedTab(page)).toHaveText(HERE);
      await expect(menuItem(page, LIST)).toHaveAttribute('aria-current', 'page');
      await expect(listTab(page)).toHaveCount(1);

      const publish = shown.locator('.publish-records');
      const label = (await publish.innerText()).trim();
      await publish.click();
      await page.getByRole('alertdialog').locator('button', { hasText: label }).click();
      await expect(shown.locator('phx-banner.published')).toBeVisible();
      await expect(publish).toHaveCount(0);

      await shown.locator('.lead a').click();
      await expect(page).toHaveURL(/\/f\/dns\.record\.list\?zone_id=/);
      await expect(page.getByRole('heading', { name: `DNS records: ${HERE}` })).toBeVisible();
    },
  );

  keelTest(
    'copies the missing records of a zone elsewhere and keeps its name on the tab',
    async ({ page, context, keel }) => {
      await context.grantPermissions(['clipboard-read', 'clipboard-write']);
      await keel.asAdmin();
      let release = (): void => undefined;
      const held = new Promise<void>((resolve) => (release = resolve));
      await page.route(RECORDS_CALL, async (route) => {
        await held;
        await route.continue();
      });
      await page.goto(LIST_URL);
      await page.locator(`keel-list[data-list="${LIST}"] [data-action="create"]`).click();
      const form = page.locator('keel-form[data-form="hosting.mail.domain.create"]');
      await form.getByRole('textbox').first().fill(ELSEWHERE);
      await form.locator('button.save').click();
      await expect(page).toHaveURL(/\/f\/hosting\.mail\.domain\.check\?id=/);
      await expect(selectedTab(page)).not.toHaveText(ELSEWHERE);
      await listTab(page).first().click();
      await expect(page).toHaveURL(new RegExp(`${LIST.replaceAll('.', '\\.')}$`));
      release();
      await page.locator('phx-tab-bar [role="tab"]').last().click();
      await expect(selectedTab(page)).toHaveText(ELSEWHERE);

      await domainPage(page).locator('.copy-all').click();
      await expect
        .poll(() => page.evaluate(() => navigator.clipboard.readText()))
        .toContain(`_dmarc.${ELSEWHERE}\tTXT\tv=DMARC1; p=none`);
      const lines = (await page.evaluate(() => navigator.clipboard.readText())).split('\n');
      expect(lines.map((line) => line.split('\t').slice(0, 2).join(' '))).toEqual([
        `${ELSEWHERE} MX`,
        `${ELSEWHERE} TXT`,
        `_dmarc.${ELSEWHERE} TXT`,
      ]);
    },
  );
});

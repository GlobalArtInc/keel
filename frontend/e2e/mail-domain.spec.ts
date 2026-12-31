import { API_PREFIX, expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Locator, Page } from '@playwright/test';
import { menuItem } from './system-menu';

const TAG = '@panel';
const LIST = 'hosting.mail.domain.list';
const LIST_URL = `/f/${LIST}`;
const RECORDS_CALL = new RegExp(`${API_PREFIX}/call/hosting\\.mail\\.record\\.list`);
const HERE = 'mail-here.e2e.test';
const ELSEWHERE = 'mail-elsewhere.e2e.test';
const CHECK = 'hosting.mail.domain.check';
const CREATE = 'hosting.mail.domain.create';
const STUBBED = 'mail-stubbed.e2e.test';
const STUBBED_PAGE = `/f/${CHECK}?id=01J9ZX0000000000000000000M`;
const NO_KEY = { keys: [], signing: 'none', startsByItself: false };
const PHONE = { width: 390, height: 844 };
const WORKSPACE_PREFIX = 'keel.workspace.v2.';
const SPF = 'v=spf1 mx ip4:203.0.113.10 ip6:2001:db8:1111:2222:3333:4444:5555:6666 -all';
const RECORDS = [
  { name: STUBBED, type: 'MX', value: STUBBED, priority: 10 },
  { name: STUBBED, type: 'TXT', value: SPF },
  { name: `keel20261229._domainkey.${STUBBED}`, type: 'TXT', value: 'v=DKIM1; k=rsa; p=QUJD' },
  { name: `_dmarc.${STUBBED}`, type: 'TXT', value: 'v=DMARC1; p=none' },
];

function selectedTab(page: Page): Locator {
  return page.locator('phx-tab-bar [role="tab"][aria-selected="true"]');
}

function listTab(page: Page): Locator {
  return page.locator('phx-tab-bar').getByRole('tab', { name: 'Mail domains', exact: true });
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

function ok(data: unknown): object {
  return { ok: true, data, meta: { requestId: 'stub' } };
}

function finding(record: string, key: string): object {
  return { record, status: 'error', key: `hosting.mail.check.${key}`, params: {} };
}

async function answer(page: Page, func: string, ...envelopes: object[]): Promise<void> {
  await page.route(
    new RegExp(`${API_PREFIX}/call/${func.replaceAll('.', '\\.')}(\\?|$)`),
    (route) => {
      const next = envelopes.length > 1 ? envelopes.shift() : envelopes[0];
      const refused = next !== undefined && 'error' in next;
      return route.fulfill({ status: refused ? 409 : 200, json: next });
    },
  );
}

async function fitsPhone(element: Locator): Promise<void> {
  await expect
    .poll(() =>
      element.evaluate((node) => {
        const box = node.getBoundingClientRect();
        return box.left >= 0 && box.right <= innerWidth && node.scrollWidth <= node.clientWidth + 1;
      }),
    )
    .toBe(true);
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
      await page.goto(LIST_URL);
      const list = page.locator(`keel-list[data-list="${LIST}"]`);
      await expect(list.getByText('Signature', { exact: true })).toBeVisible();
      await expect(list.getByText('No key yet', { exact: true }).first()).toBeVisible();
      await expect(list.locator('keel-list-notice')).toBeVisible();
      await openFromList(page, HERE);
      const shown = domainPage(page);
      await expect(shown.locator('panel-mail-key')).toHaveText('No key yet');
      await expect(shown.locator('[data-record="dkim"]')).toHaveAttribute('data-status', 'admin');
      await expect(shown.locator('.check__setup')).toHaveCount(0);
      await expect(selectedTab(page)).toHaveText(HERE);
      await expect(menuItem(page, LIST)).toHaveAttribute('aria-current', 'page');
      await expect(listTab(page)).toHaveCount(1);

      const publish = shown.locator('.publish-records');
      const label = (await publish.innerText()).trim();
      await publish.click();
      await page.getByRole('alertdialog').locator('button', { hasText: label }).click();
      await expect(shown.locator('phx-banner.published')).toBeVisible();
      await expect(publish).toHaveCount(0);

      const wide = page.viewportSize() ?? PHONE;
      await page.setViewportSize(PHONE);
      await fitsPhone(shown.locator('phx-banner.published'));
      await page.setViewportSize(wide);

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

      await expect(
        domainPage(page).locator('[data-record="dkim"] .check__setup a'),
      ).toHaveAttribute('href', /keel\.component\.list/);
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

  keelTest(
    'says nothing about a hidden zone and keeps a record readable on a phone',
    async ({ page, keel }) => {
      await page.setViewportSize(PHONE);
      await keel.asUser();
      await answer(
        page,
        'hosting.mail.record.list',
        ok({ records: RECORDS, zone: null, zoneHidden: true }),
      );
      await answer(page, 'hosting.mail.key.get', ok(NO_KEY));
      await answer(
        page,
        CHECK,
        ok({ rows: [finding('spf', 'spf.missing'), finding('dkim', 'dkim.missing_here')] }),
      );
      await page.goto(STUBBED_PAGE);
      const shown = domainPage(page);

      const note = shown.locator('phx-banner.elsewhere');
      await expect(note).toContainText('Records of the domain');
      await expect(shown.locator('.lead')).toHaveCount(0);
      await expect(shown.locator('.publish-records')).toHaveCount(0);
      await expect(shown.locator('[data-record="dkim"] .check__say')).toContainText(
        'add the one shown',
      );
      await fitsPhone(note);

      const spf = shown.locator('[data-record="spf"] panel-mail-record');
      await fitsPhone(spf);
      const end = spf.locator('.record__value .whole', { hasText: '-all' });
      await expect(end).toHaveText('-all');
      expect(await end.evaluate((node) => node.getClientRects().length)).toBe(1);
    },
  );

  keelTest(
    'waits for the answer while the domain is already being checked',
    async ({ page, keel }) => {
      await keel.asUser();
      await answer(page, 'hosting.mail.record.list', ok({ records: RECORDS, zone: null }));
      await answer(page, 'hosting.mail.key.get', ok(NO_KEY));
      await answer(
        page,
        CHECK,
        {
          ok: false,
          error: { code: 'conflict', key: 'hosting.mail.domain.error.checking', requestId: 'stub' },
        },
        ok({ rows: [finding('dmarc', 'dmarc.missing')] }),
      );
      const refused = page.waitForResponse((response) => response.status() === 409);
      await page.goto(STUBBED_PAGE);
      const shown = domainPage(page);
      await refused;
      await expect(shown.locator('[data-status="running"]')).toHaveCount(5);
      await expect(shown.locator('phx-error')).toHaveCount(0);
      await expect(shown.locator('[data-record="dmarc"]')).toHaveAttribute('data-status', 'error');
      await expect(shown.locator('phx-error')).toHaveCount(0);
    },
  );

  keelTest('offers no cancel on a pinned tab', async ({ page, keel }) => {
    await keel.asAdmin();
    await page.goto(`/f/${CREATE}`);
    const form = page.locator(`keel-form[data-form="${CREATE}"]`);
    await expect(form.locator('button.save')).toBeVisible();
    await expect(form.locator('button.cancel')).toBeVisible();

    await page.addInitScript(
      ({ prefix, func }) => {
        for (const key of Object.keys(localStorage)) {
          if (!key.startsWith(prefix)) {
            continue;
          }
          const state = JSON.parse(localStorage.getItem(key) ?? 'null') as {
            tabs: { pinned?: boolean; data: { func: string | null } }[];
          };
          for (const tab of state.tabs) {
            if (tab.data.func === func) {
              tab.pinned = true;
            }
          }
          localStorage.setItem(key, JSON.stringify(state));
        }
      },
      { prefix: WORKSPACE_PREFIX, func: CREATE },
    );
    await page.reload();
    await expect(form.locator('button.save')).toBeVisible();
    await expect(form.locator('button.cancel')).toHaveCount(0);
  });
});

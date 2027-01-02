import { expect, Locator, Page, test as base } from '@playwright/test';

interface Reporting {
  reported(violation: string): void;
}

const LOGIN = process.env['KEEL_E2E_MAIL_LOGIN'] ?? '';
const PASSWORD = process.env['KEEL_E2E_MAIL_PASSWORD'] ?? '';
const LINKED = 'https://example.org/offer';
const POLICY = /content.security.policy/i;
const NOTE = /Ignoring .x-frame-options/;
const PIECE = 524_288;
const SHEET = {
  name: 'sheet.bin',
  mimeType: 'application/octet-stream',
  buffer: Buffer.from(Uint8Array.from({ length: PIECE + 1000 }, (_, index) => index % 251)),
};

const test = base.extend<{ refused: string[] }>({
  refused: [
    async ({ page, context }, use) => {
      const refused: string[] = [];
      await context.exposeFunction('reported', (violation: string) => refused.push(violation));
      await context.addInitScript(() => {
        document.addEventListener('securitypolicyviolation', (event) => {
          (globalThis as unknown as Reporting).reported(
            `${event.violatedDirective} ${event.blockedURI} ${event.originalPolicy}`,
          );
        });
      });
      page.on('console', (message) => {
        if (POLICY.test(message.text()) && !NOTE.test(message.text())) {
          refused.push(message.text());
        }
      });
      page.on('pageerror', (error) => refused.push(error.message));
      await use(refused);
      expect(refused, 'what a policy refused, and errors').toEqual([]);
    },
    { auto: true },
  ],
});

async function signIn(page: Page): Promise<void> {
  await page.goto('/webmail');
  await page.getByTestId('login').locator('input').fill(LOGIN);
  await page.getByTestId('password').locator('input').fill(PASSWORD);
  await page.getByTestId('submit').click();
  await expect(page.getByTestId('letter-row').first()).toBeVisible();
}

function row(page: Page, subject: string): Locator {
  return page.getByTestId('letter-row').filter({ hasText: subject });
}

async function chooseFolder(page: Page, name: string): Promise<void> {
  await page.locator(`[data-testid="folder"][data-folder="${name}"]`).getByRole('button').click();
}

async function expectTheSheet(page: Page, subject: string): Promise<void> {
  await expect(row(page, subject)).toHaveCount(1);
  await row(page, subject).locator('.hit').click();
  await expect(page.getByTestId('attachment')).toHaveCount(1);
  const href = (await page.getByTestId('attachment').getAttribute('href')) ?? '';
  const file = await page.request.get(new URL(href, page.url()).href);
  expect((await file.body()).equals(SHEET.buffer)).toBe(true);
}

test('a person reads a letter and follows its link', async ({ page, context }) => {
  await context.route(`${LINKED}**`, (route) =>
    route.fulfill({ contentType: 'text/html', body: '<!doctype html><title>The offer</title>' }),
  );

  await signIn(page);
  await row(page, 'link').locator('.hit').click();
  const link = page.frameLocator('[data-testid="letter-body"]').getByRole('link');
  await expect(link).toHaveText('the offer');

  const opening = context.waitForEvent('page');
  await link.click();
  const opened = await opening;
  await expect(opened).toHaveTitle('The offer');
  expect(opened.url()).toBe(LINKED);
  expect(await opened.evaluate(() => window.opener === null)).toBe(true);
  await opened.close();

  await page.reload();
  await expect(page.getByTestId('letter-row').first()).toBeVisible();
  expect(new URL(page.url()).pathname).toBe('/webmail/');
});

test('a person sends a letter with a file and finds it in both folders', async ({
  page,
}, testInfo) => {
  const subject = `A sheet from ${testInfo.project.name}`;
  await signIn(page);
  await page.getByTestId('compose').click();
  const to = page.getByTestId('compose-to').locator('input');
  await to.fill(LOGIN);
  await to.press('Enter');
  await page.getByTestId('compose-subject').locator('input').fill(subject);
  await page.getByTestId('compose-text').locator('textarea').fill('The sheet is attached.');
  await page.getByTestId('compose-files').locator('input[type="file"]').setInputFiles(SHEET);
  await page.getByTestId('compose-send').click();
  await expect(page.getByTestId('compose-window')).toHaveCount(0);

  await chooseFolder(page, 'Sent');
  await expectTheSheet(page, subject);
  await chooseFolder(page, 'INBOX');
  await expectTheSheet(page, subject);
});

test(
  'a person is offered nothing to write with, as the server cannot send',
  { tag: '@reads-only' },
  async ({ page }) => {
    await signIn(page);
    await row(page, 'enclosure').locator('.hit').click();
    await expect(page.getByTestId('attachment')).toHaveCount(1);

    await expect(page.getByTestId('compose')).toHaveCount(0);
    await expect(page.getByTestId('reply')).toHaveCount(0);
    await expect(page.getByTestId('forward')).toHaveCount(0);
  },
);

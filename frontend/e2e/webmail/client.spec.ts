import { expect, Page, test } from '@playwright/test';

interface Reporting {
  reported(violation: string): void;
}

const LOGIN = process.env['KEEL_E2E_MAIL_LOGIN'] ?? '';
const PASSWORD = process.env['KEEL_E2E_MAIL_PASSWORD'] ?? '';
const LINKED = 'https://example.org/offer';
const POLICY = /content.security.policy/i;
const NOTE = /Ignoring .x-frame-options/;

async function signIn(page: Page): Promise<void> {
  await page.goto('/webmail');
  await page.getByTestId('login').locator('input').fill(LOGIN);
  await page.getByTestId('password').locator('input').fill(PASSWORD);
  await page.getByTestId('submit').click();
}

test('a person reads a letter and follows its link, and the policies refuse nothing', async ({
  page,
  context,
}) => {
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
  await context.route(`${LINKED}**`, (route) =>
    route.fulfill({ contentType: 'text/html', body: '<!doctype html><title>The offer</title>' }),
  );

  await signIn(page);
  await page.getByTestId('letter-row').filter({ hasText: 'link' }).locator('.hit').click();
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
  expect(refused).toEqual([]);
});

test('a person is offered nothing to write with, as the server cannot send', async ({ page }) => {
  await signIn(page);
  await page.getByTestId('letter-row').filter({ hasText: 'enclosure' }).locator('.hit').click();
  await expect(page.getByTestId('attachment')).toBeVisible();

  await expect(page.getByTestId('compose')).toHaveCount(0);
  await expect(page.getByTestId('reply')).toHaveCount(0);
  await expect(page.getByTestId('forward')).toHaveCount(0);
});

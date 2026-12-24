import { expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Locator, Page } from '@playwright/test';

const WIDTH = 1280;
const WHEEL_STEP = 200;
const EDGE = 8;

async function wheelScrolls(page: Page, target: Locator, side: 'middle' | 'left'): Promise<void> {
  const scroller = page.locator('.phx-layout__content > .page');
  await scroller.evaluate((element) => element.scrollTo(0, 0));
  await expect
    .poll(() => scroller.evaluate((element) => element.scrollHeight - element.clientHeight))
    .toBeGreaterThan(0);
  const box = await target.boundingBox();
  const view = await scroller.boundingBox();
  if (box === null || view === null) {
    throw new Error('the page or the target of the wheel is not rendered');
  }
  const top = Math.max(box.y, view.y);
  const bottom = Math.min(box.y + box.height, view.y + view.height);
  if (bottom <= top) {
    throw new Error('the target of the wheel is not inside the visible part of the page');
  }
  await page.mouse.move(side === 'left' ? box.x + EDGE : box.x + box.width / 2, (top + bottom) / 2);
  await page.mouse.wheel(0, WHEEL_STEP);
  await expect.poll(() => scroller.evaluate((element) => element.scrollTop)).toBeGreaterThan(0);
}

keelTest.describe('mouse wheel', () => {
  keelTest('scrolls a long form over a field and over empty space', async ({ page, keel }) => {
    await page.setViewportSize({ width: WIDTH, height: 360 });
    await keel.asAdmin();
    await page.goto('/f/keel.principal.create');
    const sheet = page.locator('keel-form phx-form-sheet');
    const field = sheet.getByRole('textbox').first();
    await expect(field).toBeVisible();
    await wheelScrolls(page, field, 'middle');
    await wheelScrolls(page, sheet, 'left');
  });

  keelTest('scrolls a wizard over a field and over empty space', async ({ page, keel }) => {
    await page.setViewportSize({ width: WIDTH, height: 360 });
    await keel.asUser();
    await page.goto('/f/note.import');
    const wizard = page.locator('keel-wizard[data-wizard="note.import"]');
    await expect(wizard).toHaveAttribute('data-step', 'source');
    const field = wizard.getByRole('textbox').first();
    await expect(field).toBeVisible();
    await wheelScrolls(page, field, 'middle');
    await wheelScrolls(page, wizard.locator('phx-form-sheet'), 'left');
  });

  keelTest('scrolls the page of a short list over its rows', async ({ page, keel }) => {
    await page.setViewportSize({ width: WIDTH, height: 320 });
    await keel.asAdmin();
    await page.goto('/f/keel.principal.list');
    const row = page.locator('keel-list phx-list-table .body [role="row"]').first();
    await expect(row).toBeVisible();
    await wheelScrolls(page, row, 'middle');
  });
});

import { expect, keelTest } from '@globalart/keel/testing/playwright';
import { openSystemScreen, systemScreen } from './system-menu';

const STREAM = 'keel.logs.stream';

keelTest.describe('stream', () => {
  keelTest('root opens the kernel log from the menu and sees it live', async ({ page, keel }) => {
    await keel.asAdmin();
    await openSystemScreen(page, systemScreen(STREAM));

    const stream = page.locator(`keel-stream[data-stream="${STREAM}"]`);
    await expect(stream).toHaveAttribute('data-phase', 'live');
    await expect(stream.getByRole('heading', { level: 1 })).toHaveText('Log');
    await expect(stream.locator('phx-log-view .log__state')).toHaveText('Live');
    const log = stream.getByRole('region', { name: 'Log' });
    await expect(log).toBeVisible();
    await expect(log.locator('.log__row').first()).toBeVisible();

    await stream.locator('phx-log-view [data-action="pause"]').click();
    await expect(stream.locator('phx-log-view [data-action="pause"]')).toHaveText('Resume');
  });
});

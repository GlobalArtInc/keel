import type { Envelope, Id, Page } from '@globalart/keel/meta';
import { expect, keelTest, type KeelApiSession } from '@globalart/keel/testing/playwright';
import type { Locator, Page as BrowserPage } from '@playwright/test';

const CHANNELS = '/f/notify.channel.list';
const SIZES = [
  { width: 1440, height: 900 },
  { width: 390, height: 844 },
];
const SETTINGS = {
  host: 'mail.e2e.test',
  port: 587,
  security: 'starttls',
  username: 'keel',
  from: 'keel@example.org',
  to: 'ops@example.org',
};
const PASSWORD = 'e2e-mail-password';
const CHANGED_TO = 'oncall@example.org';
const BROKEN = '[object Object]';
const LABELS = {
  host: 'Mail server',
  port: 'Port',
  security: 'Encryption',
  username: 'Login',
  password: 'Password',
  from: 'From address',
  to: 'To address',
};

interface ChannelRow {
  id: Id;
  name: string;
  kind: string;
  enabled: boolean;
  email: (typeof SETTINGS & { hasPassword: boolean }) | null;
}

function field(scope: Locator, label: string): Locator {
  return scope.getByRole('group', { name: label, exact: true });
}

function part(scope: Locator, property: string): Locator {
  return scope.locator(`keel-field[data-field="email.${property}"]`);
}

async function fill(scope: Locator, label: string, value: string): Promise<void> {
  await field(scope, label).locator('input').fill(value);
}

async function choose(
  page: BrowserPage,
  scope: Locator,
  label: string,
  option: string,
): Promise<void> {
  await field(scope, label).getByRole('combobox').click();
  await page.getByRole('option', { name: option, exact: true }).click();
}

async function save(page: BrowserPage, form: Locator): Promise<void> {
  const answered = page.waitForResponse(
    (response) =>
      response.url().endsWith('/api/v1/call/notify.channel.set') &&
      response.request().method() === 'POST',
  );
  await form.locator('button.save').click();
  const envelope = (await (await answered).json()) as Envelope<unknown>;
  expect(envelope.ok, JSON.stringify(envelope)).toBe(true);
}

async function channelsNamed(admin: KeelApiSession, name: string): Promise<ChannelRow[]> {
  const listed = await admin.call<Page<ChannelRow>>('notify.channel.list', { search: name });
  if (!listed.ok) {
    throw new Error(`notify.channel.list refused: ${listed.error.key}`);
  }
  return listed.data.data.filter((row) => row.name === name);
}

async function stored(admin: KeelApiSession, name: string): Promise<ChannelRow> {
  const [row] = await channelsNamed(admin, name);
  if (row === undefined) {
    throw new Error(`notify.channel.list does not show the channel ${name}`);
  }
  const read = await admin.call<ChannelRow>('notify.channel.get', { id: row.id });
  if (!read.ok) {
    throw new Error(`notify.channel.get refused: ${read.error.key}`);
  }
  return read.data;
}

keelTest.describe('delivery channels', () => {
  for (const size of SIZES) {
    keelTest(
      `an email channel is added and edited in the form at ${size.width} px`,
      async ({ page, keel, keelApi }) => {
        const name = `mail-${size.width}`;
        const admin = await keelApi.as('admin');
        try {
          await page.setViewportSize(size);
          await keel.asAdmin();
          await page.goto(CHANNELS);
          const list = page.locator('keel-list[data-list="notify.channel.list"]');
          await list.locator('[data-action="create"]').click();

          const created = page.locator('keel-form[data-form="notify.channel.set"]');
          await choose(page, created, 'Kind', 'Email');
          await fill(created, 'Name', name);
          const enabled = field(created, 'Enabled').getByRole('switch');
          await expect(enabled).toBeChecked();
          await field(created, 'Enabled').locator('phx-toggle label').click();
          await expect(enabled).not.toBeChecked();
          const parts = created.locator('keel-field[data-field^="email."] .label__text');
          await expect(parts).toHaveCount(Object.keys(LABELS).length);
          expect.soft(await parts.allInnerTexts()).toEqual(Object.values(LABELS));
          await part(created, 'host').locator('input').fill(SETTINGS.host);
          await part(created, 'port').locator('input').fill(String(SETTINGS.port));
          await part(created, 'security').getByRole('combobox').click();
          await page.getByRole('option', { name: /starttls/i }).click();
          await part(created, 'username').locator('input').fill(SETTINGS.username);
          await part(created, 'password').locator('input').fill(PASSWORD);
          await part(created, 'from').locator('input').fill(SETTINGS.from);
          await part(created, 'to').locator('input').fill(SETTINGS.to);
          await save(page, created);

          const added = await stored(admin, name);
          expect(added.enabled).toBe(false);
          expect(added.email).toEqual({ ...SETTINGS, hasPassword: true });

          await page.goto(CHANNELS);
          await list.locator('a.link', { hasText: name }).click();
          const edited = page.locator(
            'keel-form[data-form="notify.channel.set"][data-mode="edit"]',
          );
          await expect(part(edited, 'host').locator('input')).toHaveValue(SETTINGS.host);
          await expect(part(edited, 'password').locator('input')).toHaveValue('');
          await expect(edited).not.toContainText(BROKEN);
          for (const input of await edited.locator('input:not([type="checkbox"])').all()) {
            await expect(input).not.toHaveValue(BROKEN);
          }
          await part(edited, 'to').locator('input').fill(CHANGED_TO);
          await save(page, edited);

          const changed = await stored(admin, name);
          expect(changed.email).toEqual({ ...SETTINGS, to: CHANGED_TO, hasPassword: true });
        } finally {
          for (const row of await channelsNamed(admin, name)) {
            const deleted = await admin.call('notify.channel.delete', { id: row.id });
            expect.soft(deleted.ok, JSON.stringify(deleted)).toBe(true);
          }
          await admin.logout();
        }
      },
    );
  }
});

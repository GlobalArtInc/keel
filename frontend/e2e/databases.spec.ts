import type { Envelope } from '@globalart/keel/meta';
import { API_PREFIX, E2E_SCRIPT, expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Locator, Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';

const TAG = '@panel';
const HOSTING_USER_VARIABLE = 'KEEL_E2E_HOSTING_USER';
const DATABASE_VARIABLE = 'KEEL_TEST_DATABASE_URL';
const SERVERS = '/f/hosting.database.server.list';
const DATABASES = '/f/hosting.database.list';
const LOGINS = '/f/hosting.database.user.list';

function variable(name: string): string {
  const value = process.env[name];
  if (value === undefined || value === '') {
    throw new Error(`${name} is not set; ${E2E_SCRIPT} sets it before the ${TAG} run`);
  }
  return value;
}

function sql(statement: string): string[] {
  return execFileSync(
    'psql',
    [variable(DATABASE_VARIABLE), '-v', 'ON_ERROR_STOP=1', '-qAtc', statement],
    { encoding: 'utf8' },
  )
    .split('\n')
    .filter((line) => line !== '');
}

const run = Date.now().toString(36);
const serverName = `pg-${run}`;
const service = `e2edb_${run}`;
const servicePassword = `Pw-${run}-service`;
const loginPassword = `Pw-${run}-login`;
const legacy = [`${service}_legacy_a`, `${service}_legacy_b`];

function field(scope: Locator, label: string): Locator {
  return scope.getByRole('group', { name: label, exact: true });
}

function screen(page: Page, name: string): Locator {
  return page.locator(`[data-form-screen="${name}"]`);
}

function rows(page: Page, list: string, name: string): Locator {
  return page
    .locator(`keel-list[data-list="${list}"] phx-list-table .body [role="row"]`)
    .filter({ has: page.getByText(name, { exact: true }) });
}

async function press(page: Page, list: string, action: string): Promise<void> {
  const view = page.locator(`keel-list[data-list="${list}"]`);
  const button = view.locator(`phx-toolbar button[data-action="${action}"]`);
  await expect(button).toBeAttached();
  await expect(async () => {
    if (await button.isVisible()) {
      await button.click({ timeout: 1000 });
      return;
    }
    const caption = ((await button.textContent()) ?? '').trim();
    const name = caption || ((await button.getAttribute('aria-label')) ?? '');
    await view.locator('phx-toolbar button.more').click({ timeout: 1000 });
    await page.getByRole('menuitem', { name, exact: true }).click({ timeout: 1000 });
  }).toPass();
}

async function choose(page: Page, scope: Locator, label: string, option: string): Promise<void> {
  await field(scope, label).getByRole('combobox').click();
  await page.getByRole('option', { name: new RegExp(`^${option}\\b`) }).click();
}

async function text(scope: Locator, label: string, value: string): Promise<void> {
  await field(scope, label).locator('input').first().fill(value);
}

async function submit(page: Page, form: Locator, label: string, func: string): Promise<void> {
  const answered = page.waitForResponse(
    (response) =>
      response.url().endsWith(`${API_PREFIX}/call/${func}`) &&
      response.request().method() === 'POST',
  );
  await form.getByRole('button', { name: label, exact: true }).click();
  const envelope = (await (await answered).json()) as Envelope<unknown>;
  expect(envelope.ok, JSON.stringify(envelope)).toBe(true);
}

async function openLogin(page: Page, name: string): Promise<void> {
  await page.goto(LOGINS);
  await rows(page, 'hosting.database.user.list', name).getByRole('link', { name }).click();
}

async function openDatabaseForm(page: Page, name: string): Promise<Locator> {
  await page.goto(DATABASES);
  await press(page, 'hosting.database.list', 'create');
  const form = screen(page, 'hosting.database.create');
  await text(form, 'Name', name);
  await choose(page, form, 'Owner', variable(HOSTING_USER_VARIABLE));
  await choose(page, form, 'Server', serverName);
  return form;
}

keelTest.describe('databases on a server of your own', { tag: TAG }, () => {
  keelTest.describe.configure({ mode: 'serial' });

  keelTest.beforeAll(() => {
    sql(`CREATE ROLE "${service}" LOGIN CREATEDB CREATEROLE PASSWORD '${servicePassword}'`);
    sql(`GRANT pg_read_all_stats TO "${service}"`);
    sql(`CREATE ROLE "${service}_own" LOGIN PASSWORD '${servicePassword}'`);
    sql(`GRANT "${service}_own" TO "${service}" WITH ADMIN OPTION`);
    for (const name of legacy) {
      sql(`CREATE DATABASE "${name}" OWNER "${service}_own"`);
    }
  });

  keelTest.afterAll(() => {
    const own = `datname LIKE '%${run}%'`;
    for (const name of sql(`SELECT datname FROM pg_database WHERE ${own}`)) {
      sql(`DROP DATABASE "${name}" WITH (FORCE)`);
    }
    for (const name of sql(
      `SELECT rolname FROM pg_roles WHERE rolname LIKE '%${run}%' ORDER BY rolname = '${service}'`,
    )) {
      sql(`DROP ROLE "${name}"`);
    }
  });

  keelTest('the administrator adds a PostgreSQL server', async ({ page, keel }) => {
    const address = new URL(variable(DATABASE_VARIABLE));
    await keel.asAdmin();
    await page.goto(SERVERS);
    await press(page, 'hosting.database.server.list', 'create');
    const form = screen(page, 'hosting.database.server.create');
    await text(form, 'Name', serverName);
    await text(form, 'Address', address.hostname);
    await expect(field(form, 'Port').locator('input')).toHaveValue('');
    await expect(field(form, 'Port').getByRole('switch')).toHaveCount(0);
    await text(form, 'Port', address.port);
    await text(form, 'Login', service);
    await text(form, 'Password', servicePassword);
    await field(form, 'TLS').getByText('Off', { exact: true }).click();
    await submit(page, form, 'Check and save', 'hosting.database.server.create');
    await page.goto(SERVERS);
    await expect(rows(page, 'hosting.database.server.list', serverName)).toContainText('Connected');
  });

  keelTest('a database is created together with a new user', async ({ page, keel }) => {
    const name = `${service}_shop`;
    await keel.asAdmin();
    const form = await openDatabaseForm(page, name);
    await expect(field(form, 'Existing user')).toHaveCount(0);
    await text(form, 'Login', `${service}_app`);
    await text(form, 'Password', loginPassword);
    await submit(page, form, 'Create', 'hosting.database.create');
    await expect(async () => {
      await page.goto(DATABASES);
      const row = rows(page, 'hosting.database.list', name);
      await expect(row).toContainText('Active', { timeout: 1000 });
      await expect(row).toContainText(variable(HOSTING_USER_VARIABLE), { timeout: 1000 });
    }).toPass();
  });

  keelTest('a second database is created for the user that exists', async ({ page, keel }) => {
    const name = `${service}_blog`;
    await keel.asAdmin();
    const form = await openDatabaseForm(page, name);
    await field(form, 'User').getByText('Existing user', { exact: true }).click();
    await expect(field(form, 'Password')).toHaveCount(0);
    await choose(page, form, 'Existing user', `${service}_app`);
    await submit(page, form, 'Create', 'hosting.database.create');
    await expect(async () => {
      await page.goto(LOGINS);
      const row = rows(page, 'hosting.database.user.list', `${service}_app`);
      await expect(row).toContainText(`${service}_blog`, { timeout: 1000 });
      await expect(row).toContainText(`${service}_shop`, { timeout: 1000 });
    }).toPass();
  });

  keelTest('the name of a database leads to its users', async ({ page, keel }) => {
    const name = `${service}_blog`;
    await keel.asAdmin();
    await page.goto(DATABASES);
    await rows(page, 'hosting.database.list', name).getByRole('link', { name }).click();
    await expect(page.getByText(`Database users of ${name}`)).toBeVisible();
    await expect(rows(page, 'hosting.database.user.list', `${service}_app`)).toHaveCount(1);
  });

  keelTest('the matrix takes the write right away', async ({ page, keel }) => {
    await keel.asAdmin();
    await openLogin(page, `${service}_app`);
    const form = screen(page, 'hosting.database.user.edit');
    const write = form.getByRole('checkbox', { name: `${service}_blog, Write` });
    await expect(write).toBeChecked();
    await expect(form).toContainText(`owner ${variable(HOSTING_USER_VARIABLE)}`);
    await form
      .getByRole('row')
      .filter({ hasText: `${service}_blog` })
      .locator('phx-checkbox')
      .nth(1)
      .locator('label')
      .click();
    await expect(write).not.toBeChecked();
    await submit(page, form, 'Save', 'hosting.database.user.edit');
    await expect(async () => {
      await openLogin(page, `${service}_app`);
      await expect(write).not.toBeChecked({ timeout: 1000 });
      await expect(form.getByRole('checkbox', { name: `${service}_blog, Read` })).toBeChecked({
        timeout: 1000,
      });
    }).toPass();
  });

  keelTest(
    'two databases are taken over from a selection that a filter does not drop',
    async ({ page, keel }) => {
      await keel.asAdmin();
      await page.goto(SERVERS);
      await press(page, 'hosting.database.server.list', 'unassigned');
      const list = 'keel-list[data-list="hosting.database.unassigned.list"]';
      const search = page.locator(`${list} input[type="search"]`);
      for (const name of legacy) {
        await search.fill(name);
        await expect(rows(page, 'hosting.database.unassigned.list', name)).toHaveCount(1);
        await rows(page, 'hosting.database.unassigned.list', name)
          .locator('phx-checkbox label')
          .click();
      }
      await page.getByRole('button', { name: 'Take over 2' }).click();
      const form = screen(page, 'hosting.database.adopt');
      for (const name of legacy) {
        await expect(field(form, 'Databases')).toContainText(name);
      }
      await expect(field(form, 'Databases')).not.toContainText('/');
      await expect(field(form, 'Server')).toHaveCount(0);
      await expect(
        form.getByRole('switch', { name: 'Also take over owner logins as database users' }),
      ).toBeChecked();
      await choose(page, form, 'Owner', variable(HOSTING_USER_VARIABLE));
      await submit(page, form, 'Take over', 'hosting.database.adopt');
      await expect(async () => {
        await page.goto(DATABASES);
        for (const name of legacy) {
          await expect(rows(page, 'hosting.database.list', name)).toContainText(
            variable(HOSTING_USER_VARIABLE),
            { timeout: 1000 },
          );
        }
      }).toPass();
    },
  );

  keelTest(
    'a database and a database user that were taken over are released from their lists',
    async ({ page, keel }) => {
      const confirm = page.getByRole('alertdialog');
      await keel.asAdmin();
      await page.goto(DATABASES);
      const database = rows(page, 'hosting.database.list', legacy[0]!);
      await database.locator('.cell_actions button').click();
      await page.getByRole('menuitem', { name: 'Release from the panel', exact: true }).click();
      await expect(confirm).toContainText(legacy[0]!);
      await submit(page, confirm, 'Release from the panel', 'hosting.database.release');
      await expect(database).toHaveCount(0);

      await page.goto(LOGINS);
      const login = rows(page, 'hosting.database.user.list', `${service}_own`);
      await login.locator('.cell_check label').click();
      await press(page, 'hosting.database.user.list', 'release');
      await expect(confirm).toContainText(`${service}_own`);
      await submit(page, confirm, 'Release from the panel', 'hosting.database.user.release');
      await expect(login).toHaveCount(0);
    },
  );

  keelTest('a take over says which database it left where it was', async ({ page, keel }) => {
    const taken = legacy[0]!;
    const gone = `${service}_legacy_c`;
    sql(`CREATE DATABASE "${gone}" OWNER "${service}_own"`);
    await keel.asAdmin();
    await page.goto(SERVERS);
    await press(page, 'hosting.database.server.list', 'unassigned');
    for (const name of [taken, gone]) {
      await rows(page, 'hosting.database.unassigned.list', name)
        .locator('phx-checkbox label')
        .click();
    }
    await page.getByRole('button', { name: 'Take over 2' }).click();
    const form = screen(page, 'hosting.database.adopt');
    await expect(field(form, 'Databases')).toContainText(`${gone} · ${serverName}`);
    await choose(page, form, 'Owner', variable(HOSTING_USER_VARIABLE));
    sql(`DROP DATABASE "${gone}" WITH (FORCE)`);
    await submit(page, form, 'Take over', 'hosting.database.adopt');
    const notice = page.locator('phx-toast').filter({ hasText: gone });
    await expect(notice).toContainText(`${gone} was not taken over: Not on the server any more`);
    await expect(page.locator('phx-toast').filter({ hasText: 'completed' })).toHaveCount(0);
    await page.goto(DATABASES);
    await expect(rows(page, 'hosting.database.list', taken)).toHaveCount(1);
    await expect(rows(page, 'hosting.database.list', gone)).toHaveCount(0);
  });
});

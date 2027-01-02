import { spawn } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { createRequire } from 'node:module';
import { join } from 'node:path';

const { STAND_FRONTEND, STAND_SCREENS, STAND_KEY, STAND_SSH_PORT, STAND_PANEL_PORT } = process.env;
const { chromium } = createRequire(join(STAND_FRONTEND, 'package.json'))('@playwright/test');

const PANEL = `https://127.0.0.1:${STAND_PANEL_PORT}`;
const VIEW = { width: 1440, height: 900 };
const TALL = { width: 1440, height: 2200 };
const NAME = 'screen-01';
const SIZE = { vcpu: '1', memoryGib: '1', diskGib: '5' };
const FOR_A_CHANGE = 300_000;
const PASSWORD_SHAPE = /[2-9A-HJ-NP-Za-km-z]{4}(?:-[2-9A-HJ-NP-Za-km-z]{4}){3}/;
const RAW_KEY =
  /\b(?:auth|keel|menu|notify|phx|settings|task|vm)\.[a-z0-9_]+(?:\.[A-Za-z0-9_]+)*\b/g;
const SECRET_WINDOW = 'vm-machine-password';
const SECRET_ROWS = 'vm-machine-password phx-prop-list';

const secrets = [];
const uncaught = [];
const consoleErrors = new Set();
const screenFaults = new Set();
let shots = 0;
let page;
let messages = {};

function redacted(text) {
  return secrets
    .reduce((held, secret) => held.replaceAll(secret, '***'), String(text))
    .replace(/key=[^&\s"']+/g, 'key=***');
}

function tell(status, id, what, fact) {
  const flat = redacted(`${what} — ${fact}`)
    .replace(/\s*\n\s*/g, ' ')
    .replaceAll('|', '/');
  console.log(`${status} ${id} ${flat}`);
}

function secret(value) {
  if (typeof value === 'string' && value !== '') {
    secrets.push(value);
  }
  return value;
}

function lookedUp(held, key) {
  if (typeof held?.[key] === 'string') {
    return held[key];
  }
  const parts = key.split('.');
  for (let taken = 1; taken < parts.length; taken += 1) {
    const inner = held?.[parts.slice(0, taken).join('.')];
    const found = typeof inner === 'object' && lookedUp(inner, parts.slice(taken).join('.'));
    if (found) {
      return found;
    }
  }
  return undefined;
}

function word(key) {
  const found = lookedUp(messages, key);
  if (found === undefined) {
    throw new Error(`the Russian catalogue has no ${key}`);
  }
  return found;
}

function path() {
  return new URL(page.url()).pathname;
}

async function faultsOfTheScreen(name) {
  const text = await page.locator('body').innerText();
  for (const key of text.match(RAW_KEY) ?? []) {
    screenFaults.add(`${name}: the key ${key} instead of words`);
  }
  const wide = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  if (wide > 0) {
    screenFaults.add(`${name}: the page is ${wide} wider than the window`);
  }
}

async function shoot(name, { tall = false } = {}) {
  const rows = page.locator(SECRET_ROWS);
  if ((await page.locator(SECRET_WINDOW).count()) > 0 && (await rows.count()) === 0) {
    screenFaults.add(`${name}: not taken, the rows of the password could not be covered`);
    return;
  }
  if (tall) {
    await page.setViewportSize(TALL);
  }
  await page.waitForTimeout(800);
  shots += 1;
  const file = `${String(shots).padStart(2, '0')}-${name}.png`;
  await page.screenshot({ path: join(STAND_SCREENS, file), mask: [rows] });
  await faultsOfTheScreen(name);
  if (tall) {
    await page.setViewportSize(VIEW);
  }
}

async function check(id, what, holds, act) {
  try {
    const fact = await act();
    tell('ok', id, what, fact ?? holds);
    return true;
  } catch (error) {
    tell('FAIL', id, what, error.message.split('\n')[0]);
    console.log(redacted(error.stack));
    await shoot(`failed-${id}`).catch((failure) => console.log(redacted(failure.message)));
    return false;
  }
}

function onTheServer(command, input = '') {
  const args = [
    ['-i', STAND_KEY],
    ['-p', STAND_SSH_PORT],
    ['-o', 'StrictHostKeyChecking=no'],
    ['-o', 'UserKnownHostsFile=/dev/null'],
    ['-o', 'LogLevel=ERROR'],
    ['-o', 'ServerAliveInterval=10'],
    ['-o', 'ServerAliveCountMax=6'],
  ].flat();
  return new Promise((resolve, reject) => {
    const child = spawn('ssh', [...args, 'root@127.0.0.1', command]);
    let out = '';
    child.stdout.on('data', (piece) => (out += piece));
    child.stderr.on('data', (piece) => (out += piece));
    child.on('error', reject);
    child.on('close', (code) => resolve({ code, out }));
    child.stdin.end(input);
  });
}

async function phaseOnTheServer(phase, args, input) {
  const { code, out } = await onTheServer(
    `bash /root/stand/inside.sh ${phase} ${args.join(' ')}`,
    input,
  );
  console.log(redacted(out.trimEnd()));
  if (code !== 0) {
    throw new Error(`the phase ${phase} on the server ended with ${code}`);
  }
}

async function setupLink() {
  const { code, out } = await onTheServer('journalctl -b -u keel.service -o cat');
  const links = out.match(/https:\/\/[^\s"\\]+\/setup\?key=[^\s"\\&]+/g);
  if (code !== 0 || links === null) {
    throw new Error(`the journal of keel.service has no setup link, journalctl ended with ${code}`);
  }
  const link = links.at(-1);
  secret(new URL(link).searchParams.get('key'));
  return link;
}

async function speaksRussian() {
  await page.locator('keel-rail [data-rail="user"] button').click();
  const menu = page.locator('phx-user-menu');
  await menu.getByRole('menuitem', { name: /Language|Язык/ }).click();
  await menu.getByRole('menuitemradio', { name: /^(Russian|Русский)$/ }).click();
  await page.keyboard.press('Escape');
  const answered = await page.request.get('/api/v1/i18n?lang=ru');
  messages = (await answered.json()).data.messages;
  await page.getByText(word('vm.node.menu.machines')).filter({ visible: true }).first().waitFor();
}

async function openTheList() {
  const onTheRail = page
    .locator('keel-areas a[data-area]')
    .filter({ hasText: word('vm.node.menu.machines') });
  const inTheMenu = page.locator('phx-sidebar-item[data-func="vm.machine.list"] a');
  await (path().startsWith('/f/vm.') ? inTheMenu : onTheRail).click();
  await page.waitForURL((url) => url.pathname === '/f/vm.machine.list');
  await page.mouse.move(VIEW.width / 2, VIEW.height / 2);
  await page.locator('[data-action="create"]').filter({ visible: true }).first().waitFor();
}

function linkOfTheMachine() {
  return page.getByRole('link', { name: NAME, exact: true }).filter({ visible: true });
}

function theCard() {
  return page.locator('keel-object').filter({ visible: true });
}

async function choose(field, option) {
  await page.locator(`vm-machine-new [data-field="${field}"]`).getByRole('combobox').click();
  await page.getByRole('option', { name: option }).click();
}

async function ticked(box, what) {
  if (!(await box.isChecked())) {
    throw new Error(`the checkbox ${what} is not ticked by itself`);
  }
}

async function filled() {
  const form = page.locator('vm-machine-new');
  const image = form.locator('[data-field="image"] phx-radio').filter({ hasText: 'Debian' });
  await image.locator('.image__title').click();
  if (!(await image.locator('input[type="radio"]').isChecked())) {
    throw new Error('the click on the card of Debian does not choose it');
  }
  await form.locator('[data-field="name"] input').fill(NAME);
  for (const [field, value] of Object.entries(SIZE)) {
    const input = form.locator(`[data-field="${field}"] input`);
    await input.fill(value);
    await input.press('Tab');
  }
  await choose('network', /^lan\b/);
  await form.locator('[data-field="address4"]').waitFor();
  await choose('storage', /^local\b/);
  const boxes = form.locator('[data-field="password"] input[type="checkbox"]');
  await ticked(boxes.nth(0), 'of the password');
  await ticked(boxes.nth(1), 'of the password over SSH');
  if ((await form.locator('[data-field="keys"] textarea').inputValue()) !== '') {
    throw new Error('the field of the keys is not empty');
  }
}

function answerOf(func) {
  return page.waitForResponse((response) => response.url().endsWith(`/api/v1/call/${func}`));
}

async function clickedFor(button, func) {
  const [response] = await Promise.all([answerOf(func), button.click()]);
  const envelope = await response.json();
  if (!envelope.ok) {
    throw new Error(
      `refused: ${envelope.error.key} ${JSON.stringify(envelope.error.fields ?? [])}`,
    );
  }
  return envelope.data;
}

async function created() {
  const data = await clickedFor(page.locator('vm-machine-new button.save'), 'vm.machine.create');
  secret(data.password);
  return data;
}

async function shownPassword(data) {
  const window = page.locator(SECRET_WINDOW);
  await window.waitFor();
  const text = await window.innerText();
  const shown = secret(text.match(PASSWORD_SHAPE)?.[0]);
  if (shown === undefined) {
    throw new Error('the window shows no password of four groups of four');
  }
  if (shown !== data.password) {
    throw new Error('the window shows another password than the one of the answer');
  }
  if (!text.includes(data.login)) {
    throw new Error(`the window does not name the user ${data.login}`);
  }
  await shoot('password');
  await page.getByRole('button', { name: word('vm.machine.new.password.saved') }).click();
  await window.waitFor({ state: 'detached' });
  return shown;
}

async function runningOnTheCard() {
  const running = theCard().getByText(word('vm.machine.state.running'), { exact: true });
  const failed = theCard().getByText(word('vm.machine.state.error'), { exact: true });
  try {
    await running.or(failed).first().waitFor({ timeout: FOR_A_CHANGE });
  } catch {
    await page.reload();
    await theCard().waitFor();
    const after = (await running.count()) > 0 ? 'it does after a reload' : 'nor after a reload';
    throw new Error(
      `the card does not say by itself within ${FOR_A_CHANGE / 1000} s that the machine runs, ${after}`,
    );
  }
  if ((await failed.count()) > 0) {
    throw new Error('the card says that the creation failed');
  }
}

async function deletedWithTheName() {
  const button = page.locator('[data-action="delete"]').filter({ visible: true });
  const label =
    (await button.innerText()).trim() || ((await button.getAttribute('aria-label')) ?? '');
  await button.click();
  const dialog = page.locator('.cdk-overlay-container phx-confirm');
  await dialog.waitFor();
  await shoot('delete');
  const confirm = page
    .locator('.cdk-overlay-container')
    .getByRole('button', { name: label, exact: true });
  if (await confirm.isEnabled()) {
    throw new Error('the window lets the machine be deleted before its name is typed');
  }
  await dialog.locator('input').fill(NAME);
  await shoot('delete-name-typed');
  await clickedFor(confirm, 'vm.machine.delete');
  await dialog.waitFor({ state: 'detached' });
  await shoot('after-delete');
}

async function leftTheCard() {
  await page.waitForURL((url) => url.pathname === '/f/vm.machine.list', { timeout: FOR_A_CHANGE });
  await page.locator('[data-action="create"]').filter({ visible: true }).first().waitFor();
  await shoot('list-instead-of-the-card');
}

async function goneFromTheList() {
  await openTheList();
  let byItself = true;
  await linkOfTheMachine()
    .waitFor({ state: 'detached', timeout: FOR_A_CHANGE })
    .catch(() => (byItself = false));
  const [response] = await Promise.all([answerOf('vm.machine.list'), page.reload()]);
  const rows = (await response.json()).data.data;
  await page.locator('[data-action="create"]').filter({ visible: true }).first().waitFor();
  await shoot('list-after-delete');
  if (rows.some((row) => row.name === NAME) || (await linkOfTheMachine().count()) > 0) {
    throw new Error('the machine is still in the list after a reload');
  }
  if (!byItself) {
    throw new Error(
      `the list does not drop the machine by itself within ${FOR_A_CHANGE / 1000} s, only a reload does`,
    );
  }
}

async function walk() {
  const signedIn = await check(
    'B1',
    'the setup link in a browser',
    'the first administrator is made and signed in, the panel speaks Russian',
    async () => {
      const link = await setupLink();
      await page.goto(link);
      const form = page.locator('keel-setup form[data-step="setup"]');
      await form.waitFor();
      await shoot('setup');
      await form.locator('input[autocomplete="username"]').fill('admin');
      await form
        .locator('input[autocomplete="new-password"]')
        .fill(secret(randomBytes(16).toString('hex')));
      await form.locator('button[type="submit"]').click();
      await page.locator('keel-layout').waitFor();
      await shoot('home-before-the-language');
      await speaksRussian();
      await shoot('home');
    },
  );
  if (!signedIn) {
    return;
  }

  const listed = await check('B2', 'the machines in the menu', 'the list opens', async () => {
    await openTheList();
    await shoot('list');
  });
  if (!listed) {
    return;
  }

  const ready = await check(
    'B3',
    'the screen of a new machine',
    'the image, the size, the network, the storage and the password are chosen',
    async () => {
      await page.locator('[data-action="create"]').filter({ visible: true }).first().click();
      await page.locator('vm-machine-new [data-field="network"]').waitFor();
      await shoot('new', { tall: true });
      await filled();
      await shoot('new-filled', { tall: true });
    },
  );
  if (!ready) {
    return;
  }

  const machine = {};
  const accepted = await check(
    'B4',
    'the button that creates',
    'the window shows the user and a password of four groups of four',
    async () => {
      const data = await created();
      Object.assign(machine, data, { password: await shownPassword(data) });
    },
  );
  if (!accepted) {
    return;
  }

  const runs = await check('B5', 'the card of the machine', 'it says it runs', async () => {
    await page.waitForURL((url) => url.pathname === '/f/vm.machine.get');
    await theCard().waitFor();
    await shoot('card-creating');
    await runningOnTheCard();
    await shoot('card-running');
    machine.address = (await theCard().innerText()).match(/10\.88\.0\.\d{1,3}/)?.[0];
    if (machine.address === undefined) {
      throw new Error('the card shows no address of the network');
    }
    await openTheList();
    await linkOfTheMachine().waitFor();
    await shoot('list-with-the-machine');
    await linkOfTheMachine().click();
    await page.locator('[data-action="delete"]').filter({ visible: true }).waitFor();
    return `it says it runs at ${machine.address}`;
  });
  if (!runs) {
    return;
  }

  if (!/^[a-z_][a-z0-9_-]*$/.test(machine.login) || !/^[0-9A-Z]{26}$/.test(machine.id)) {
    throw new Error('the login or the id of the answer has characters a shell would read');
  }
  await phaseOnTheServer(
    'screen_in',
    [machine.login, machine.address, NAME, machine.id],
    `${machine.password}\n`,
  );

  const deleted = await check(
    'B8',
    'delete on the card, with the name typed',
    'accepted',
    deletedWithTheName,
  );
  if (!deleted) {
    return;
  }
  await check(
    'B15',
    'the card once the machine is deleted',
    'the panel goes to the list by itself',
    leftTheCard,
  );
  await check('B9', 'the list of machines after it', 'the machine is not there', goneFromTheList);
  await phaseOnTheServer('screen_gone', [machine.id, machine.address], '');
}

const browser = await chromium.launch({ args: ['--ignore-certificate-errors'] });
const context = await browser.newContext({
  baseURL: PANEL,
  ignoreHTTPSErrors: true,
  viewport: VIEW,
  locale: 'ru-RU',
});
page = await context.newPage();
page.setDefaultTimeout(30_000);
page.on('pageerror', (error) => uncaught.push(`${path()}: ${error.message}`));
page.on('console', (message) => {
  if (message.type() === 'error') {
    consoleErrors.add(`${path()}: ${message.text()}`);
  }
});
page.on('response', (response) => {
  if (response.status() >= 400) {
    consoleErrors.add(`${path()}: ${response.status()} from ${new URL(response.url()).pathname}`);
  }
});

try {
  await walk();
} finally {
  await browser.close();
  for (const error of consoleErrors) {
    tell('note', 'B14', 'an error in the console of the browser', error);
  }
  for (const fault of screenFaults) {
    tell('note', 'B14', 'a fault of a screen', fault);
  }
  tell(
    uncaught.length === 0 ? 'ok' : 'FAIL',
    'B14',
    'uncaught errors of the browser',
    uncaught.length === 0 ? 'none' : uncaught.join('; '),
  );
}

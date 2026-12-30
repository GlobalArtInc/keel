import { execFileSync, spawn } from 'node:child_process';
import { createRequire } from 'node:module';
import { join } from 'node:path';

const {
  STAND_FRONTEND,
  STAND_LANG,
  STAND_SCREENS,
  STAND_URL,
  STAND_PASSWORD,
  STAND_SSH_PORT,
  STAND_SSH_KEY,
} = process.env;
const { chromium } = createRequire(join(STAND_FRONTEND, 'package.json'))('@playwright/test');

const WIDE = { width: 1440, height: 900 };
const NARROW = { width: 390, height: 844 };
const THEMES = [
  { colorScheme: 'light', suffix: '' },
  { colorScheme: 'dark', suffix: '-dark' },
];
const LOCALES = { ru: 'ru-RU', en: 'en-US' };
const TALLEST = 4000;
const SMALLEST_TEXT = 14;
const SHARED_TEXT = 'keel-list .under, keel-list [role="columnheader"]';
const SETTLE = 700;
const SESSION_START = 3000;
const ACTION_LIMIT = 30_000;
const LOAD_LIMIT = 60_000;
const SERVER_LIMIT = 300_000;
const ROLLBACK_PATIENCE = 200_000;
const OWN_ADDRESS = '10.0.2.2';
const OTHER_ADDRESS = '192.0.2.7';
const STATE = '**/api/v1/call/guard.firewall.get';
const PAGE = 'keel-guard-firewall';
const DIALOGS = 'keel-guard-enable, keel-guard-edit, keel-guard-open, keel-guard-consent';
const SSH = [
  '-i',
  STAND_SSH_KEY,
  '-p',
  STAND_SSH_PORT,
  '-o',
  'StrictHostKeyChecking=no',
  '-o',
  'UserKnownHostsFile=/dev/null',
  '-o',
  'LogLevel=ERROR',
  '-o',
  'ConnectTimeout=10',
  'root@127.0.0.1',
];

const faults = [];
const shared = new Set();
let taking = 'login';

function server(command) {
  execFileSync('ssh', [...SSH, command], { stdio: 'inherit', timeout: SERVER_LIMIT });
}

function within(limit, what, work) {
  let timer;
  const late = new Promise((_, refuse) => {
    timer = setTimeout(() => refuse(new Error(`${what} did not finish within ${limit} ms`)), limit);
  });
  return Promise.race([work, late]).finally(() => clearTimeout(timer));
}

const browser = await chromium.launch();
const context = await browser.newContext({
  baseURL: STAND_URL,
  ignoreHTTPSErrors: true,
  colorScheme: 'light',
  locale: LOCALES[STAND_LANG],
  viewport: WIDE,
  deviceScaleFactor: 2,
});
context.setDefaultTimeout(ACTION_LIMIT);
context.setDefaultNavigationTimeout(LOAD_LIMIT);
const page = await context.newPage();

async function fit(size) {
  await page.setViewportSize(size);
  await page.waitForTimeout(SETTLE);
  for (let round = 0; round < 3; round++) {
    const scroll = page.evaluate(() => {
      let most = document.documentElement.scrollHeight - window.innerHeight;
      for (const element of document.querySelectorAll('*')) {
        const { overflowY } = getComputedStyle(element);
        if ((overflowY === 'auto' || overflowY === 'scroll') && element.clientHeight > 0) {
          most = Math.max(most, element.scrollHeight - element.clientHeight);
        }
      }
      return most;
    });
    const extra = await within(ACTION_LIMIT, 'reading the height of the page', scroll);
    if (extra <= 1) {
      return;
    }
    const height = Math.min(page.viewportSize().height + extra, TALLEST);
    await page.setViewportSize({ width: size.width, height });
    await page.waitForTimeout(SETTLE);
  }
}

async function measure(name, size) {
  const reading = page.evaluate(
    ({ roots, smallest, kit }) => {
      const wrong = [];
      const theirs = [];
      if (document.documentElement.scrollWidth > window.innerWidth) {
        wrong.push('the page scrolls sideways');
      }
      for (const root of document.querySelectorAll(roots)) {
        const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
        while (walker.nextNode()) {
          const element = walker.currentNode.parentElement;
          const text = walker.currentNode.textContent.trim().slice(0, 40);
          if (text === '' || !element.checkVisibility()) {
            continue;
          }
          const size = parseFloat(getComputedStyle(element).fontSize);
          if (size < smallest) {
            (element.closest(kit) === null ? wrong : theirs).push(`${size}px text: ${text}`);
          }
          const box = element.getBoundingClientRect();
          if (box.width > 1 && box.right > window.innerWidth + 1) {
            wrong.push(`text past the right edge: ${text}`);
          }
        }
      }
      return { wrong, theirs };
    },
    { roots: `${PAGE}, ${DIALOGS}`, smallest: SMALLEST_TEXT, kit: SHARED_TEXT },
  );
  const found = await within(ACTION_LIMIT, 'measuring the text', reading);
  for (const fault of new Set(found.wrong)) {
    faults.push(`${name}: ${fault}`);
  }
  for (const fault of found.theirs) {
    shared.add(`${size}: ${fault}`);
  }
}

async function shoot(state) {
  await page.mouse.move(0, 0);
  for (const size of [WIDE, NARROW]) {
    const name = `${state}-${size.width}-${STAND_LANG}`;
    taking = name;
    await fit(size);
    await measure(name, size.width);
    for (const { colorScheme, suffix } of THEMES) {
      taking = `${name}${suffix}`;
      await page.emulateMedia({ colorScheme });
      await page.waitForTimeout(SETTLE);
      await page.screenshot({ path: join(STAND_SCREENS, `${name}${suffix}.png`) });
      console.log(`taken ${name}${suffix}`);
    }
    await page.emulateMedia({ colorScheme: THEMES[0].colorScheme });
  }
  await page.setViewportSize(WIDE);
  await page.waitForTimeout(SETTLE);
}

function seen(selector, timeout = 30_000) {
  return page.locator(selector).first().waitFor({ timeout });
}

function gone(selector, timeout = 30_000) {
  return page.locator(selector).first().waitFor({ state: 'detached', timeout });
}

function listed(service) {
  return seen(`${PAGE} keel-list [role="row"]:has-text("${service}")`);
}

async function login() {
  await page.goto('/login');
  const form = page.locator('keel-login form[data-step="password"]');
  await form.locator('input[autocomplete="username"]').fill('root');
  await form.locator('input[autocomplete="current-password"]').fill(STAND_PASSWORD);
  await form.locator('button[type="submit"]').click();
  await page.locator('keel-layout').waitFor();
}

async function open(state) {
  await page.goto('/f/guard.firewall');
  await seen(`${PAGE} ${state}`);
  await listed('SSH');
}

async function editOf(service) {
  const row = page.locator(`${PAGE} keel-list [role="row"]`).filter({ hasText: service });
  await row.first().locator('.kebab').click();
  await page.getByRole('menuitem').first().click();
  await seen('keel-guard-edit');
}

async function pickIn(select, nth) {
  await select.click();
  await page.getByRole('option').nth(nth).click();
}

function line(service) {
  return page.locator('keel-guard-enable li').filter({ hasText: service });
}

async function asIfWaiting(route) {
  try {
    const response = await route.fetch();
    const body = await response.json();
    if (body.data?.trial) {
      body.data.trial.isEntered = false;
      body.data.trial.sshSeen = [];
    }
    await route.fulfill({ response, json: body });
  } catch (error) {
    console.log(`the state was not read: ${error.message}`);
    await route.abort();
  }
}

async function off() {
  taking = '01-off';
  await open('button.on');
  await shoot('01-off');

  taking = '02-foreign';
  server('bash /root/stand/server.sh foreign-on');
  await open('[data-foreign]');
  await shoot('02-foreign');
  server('bash /root/stand/server.sh foreign-off');

  taking = '03-enable';
  await open('button.on');
  await page.locator(`${PAGE} button.on`).click();
  await seen('keel-guard-enable li');
  await shoot('03-enable');
}

async function trial() {
  taking = '04-trial-waiting';
  for (const service of ['SSH', 'PostgreSQL']) {
    await pickIn(line(service).locator('phx-select'), 1);
    await line(service).locator('textarea').fill(`${OWN_ADDRESS}\n${OTHER_ADDRESS}`);
  }
  await pickIn(line('Redis').locator('phx-select'), 2);
  await page.route(STATE, asIfWaiting);
  await page.locator('keel-guard-enable button.submit').click();
  await seen('keel-guard-trial [data-state="waiting"]');
  await seen('keel-guard-trial [data-move]');
  await shoot('04-trial-waiting');
  await page.unroute(STATE, asIfWaiting);

  taking = '05-trial-ready';
  await seen('keel-guard-trial [data-state="entered"]');
  server('true');
  await page
    .locator('keel-guard-trial [data-ssh]')
    .filter({ hasText: OWN_ADDRESS })
    .waitFor({ timeout: 30_000 });
  await shoot('05-trial-ready');

  taking = '06-trial-lost';
  await page.route(STATE, (route) => route.abort());
  await seen('keel-guard-trial [data-state="lost"]');
  await shoot('06-trial-lost');
  await page.unroute(STATE);
  await gone('keel-guard-trial [data-state="lost"]');

  taking = '08-on';
  await page.locator('keel-guard-trial button.keep').click();
  await seen(`${PAGE} button.open`);
}

async function on() {
  await page.locator(`${PAGE} button.open`).click();
  await seen('keel-guard-open');
  await page.locator('keel-guard-open phx-select').first().click();
  await page.getByRole('option', { name: 'FTP', exact: true }).click();
  await page.locator('keel-guard-open button.submit').click();
  await gone('keel-guard-open');
  await listed('FTP');
  await gone('phx-toast');
  await shoot('08-on');

  taking = '09-who';
  await editOf('PostgreSQL');
  await shoot('09-who');
  await page.locator('keel-guard-edit button.cancel').click();
  await gone('keel-guard-edit');

  taking = '10-lockout';
  const session = spawn('ssh', [...SSH, 'sleep 300'], { stdio: 'ignore' });
  try {
    await page.waitForTimeout(SESSION_START);
    await editOf('SSH');
    await page.locator('keel-guard-edit textarea').fill(OTHER_ADDRESS);
    await page.locator('keel-guard-edit button.submit').click();
    await seen('keel-guard-consent');
    await page.locator('keel-guard-consent input[type="checkbox"]').dispatchEvent('click');
    await shoot('10-lockout');
    await page.locator('keel-guard-consent button.cancel').click();
    await gone('keel-guard-consent');
    await page.locator('keel-guard-edit button.cancel').click();
    await gone('keel-guard-edit');
  } finally {
    session.kill();
  }
}

async function rolledBack() {
  taking = '07-rolled-back';
  await editOf('PostgreSQL');
  await page
    .locator('keel-guard-edit phx-radio[data-choice="server"] input')
    .dispatchEvent('click');
  await page.locator('keel-guard-edit button.submit').click();
  await seen('keel-guard-trial');
  await seen(`${PAGE} [data-rolled-back]`, ROLLBACK_PATIENCE);
  await listed('SSH');
  await shoot('07-rolled-back');
}

try {
  await login();
  await off();
  await trial();
  await on();
  await rolledBack();
} catch (error) {
  const picture = page.screenshot({ path: join(STAND_SCREENS, `failure-${STAND_LANG}.png`) });
  await within(ACTION_LIMIT, 'the picture of the failure', picture).catch((second) =>
    console.error(second.message),
  );
  throw new Error(`screen ${taking}: ${error.message}`, { cause: error });
} finally {
  await within(ACTION_LIMIT, 'closing the browser', browser.close()).catch((error) =>
    console.error(error.message),
  );
}

if (shared.size > 0) {
  console.log(`text of the shared list below ${SMALLEST_TEXT}px:`);
  console.log([...shared].join('\n'));
}
if (faults.length > 0) {
  console.error(faults.join('\n'));
  process.exit(1);
}

import { spawn } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { join } from 'node:path';

const { STAND_FRONTEND, STAND_SCREENS, STAND_KEY, STAND_SSH_PORT, STAND_PANEL_PORT, STAND_PASSWORD } =
  process.env;
const { chromium } = createRequire(join(STAND_FRONTEND, 'package.json'))('@playwright/test');

const step = process.argv[2];
const ID = { setup: 'UM1', updated: 'UM2', enabled: 'UM3', machines: 'UM4' }[step];

function onTheServer(command) {
  return new Promise((resolve, reject) => {
    const child = spawn('ssh', [
      '-i',
      STAND_KEY,
      '-p',
      STAND_SSH_PORT,
      '-o',
      'StrictHostKeyChecking=no',
      '-o',
      'UserKnownHostsFile=/dev/null',
      '-o',
      'LogLevel=ERROR',
      'root@127.0.0.1',
      command,
    ]);
    let out = '';
    child.stdout.on('data', (piece) => (out += piece));
    child.on('error', reject);
    child.on('close', () => resolve(out));
  });
}

const browser = await chromium.launch({ args: ['--ignore-certificate-errors'] });
const context = await browser.newContext({
  baseURL: `https://127.0.0.1:${STAND_PANEL_PORT}`,
  ignoreHTTPSErrors: true,
  viewport: { width: 1440, height: 900 },
  locale: 'en-US',
});
const page = await context.newPage();
page.setDefaultTimeout(45_000);
const uncaught = [];
page.on('pageerror', (error) => uncaught.push(error.message));

async function signIn() {
  if (step === 'setup') {
    const journal = await onTheServer('journalctl -b -u keel.service -o cat');
    const links = journal.match(/https:\/\/[^\s"\\]+\/setup\?key=[^\s"\\&]+/g);
    if (links === null) {
      throw new Error('the journal has no setup link');
    }
    await page.goto(links.at(-1)).catch(() => {
      throw new Error('the setup link does not open');
    });
    const form = page.locator('keel-setup form[data-step="setup"]');
    await form.locator('input[autocomplete="username"]').fill('admin');
    await form.locator('input[autocomplete="new-password"]').fill(STAND_PASSWORD);
    await form.locator('button[type="submit"]').click();
  } else {
    await page.goto('/login');
    const form = page.locator('keel-login form[data-step="password"]');
    await form.locator('input[autocomplete="username"]').fill('admin');
    await form.locator('input[autocomplete="current-password"]').fill(STAND_PASSWORD);
    await form.locator('button[type="submit"]').click();
  }
  await page.locator('keel-layout').waitFor();
  await page.waitForTimeout(3000);
}

async function looked() {
  const areas = await page
    .locator('keel-areas a[data-area]')
    .evaluateAll((found) => found.map((a) => `${a.dataset.area}:${a.innerText.trim()}`));
  const answer = await page.request.get('/api/v1/functions');
  const names = [...new Set((await answer.text()).match(/"name":"[a-z][a-z0-9_.]*"/g) ?? [])];
  const machines = names.filter((name) => name.startsWith('"name":"vm.')).length;
  const version = (await (await page.request.get('/api/v1/boot')).json()).keel.version;
  await page.screenshot({ path: join(STAND_SCREENS, `${ID}-${step}.png`) });
  return { areas, machines, functions: names.length, version };
}

let status = 'ok';
let fact;
try {
  await signIn();
  const seen = await looked();
  const hasMachines = seen.areas.some((area) => /Machines/i.test(area));
  fact = `${seen.version}; areas of the menu [${seen.areas.join(', ')}]; ${seen.machines} vm functions of ${seen.functions}`;
  const saved = join(STAND_SCREENS, 'areas-before.json');
  if (step === 'setup') {
    writeFileSync(saved, JSON.stringify(seen.areas));
    if (seen.areas.length === 0 || hasMachines || seen.machines !== 0) {
      status = 'FAIL';
    }
  } else if (step === 'updated') {
    const same = readFileSync(saved, 'utf8') === JSON.stringify(seen.areas);
    if (!same || hasMachines || seen.machines !== 0) {
      status = 'FAIL';
    }
  } else if (!hasMachines || seen.machines === 0) {
    status = 'FAIL';
  }
  if (step === 'machines') {
    await page.goto('/f/vm.machine.list');
    await page.waitForTimeout(3000);
    await page.screenshot({ path: join(STAND_SCREENS, `${ID}-list.png`) });
  }
} catch (error) {
  status = 'FAIL';
  fact = error.message.split('\n')[0].replace(/key=[^&\s"']+/g, 'key=***');
  await page.screenshot({ path: join(STAND_SCREENS, `${ID}-failed.png`) }).catch(() => {});
} finally {
  await browser.close();
}
console.log(`${status} ${ID} the panel in a browser, ${step} — ${fact.replaceAll('|', '/')}`);
if (uncaught.length > 0) {
  console.log(`note ${ID}a uncaught errors of the browser — ${uncaught.join('; ')}`);
}
process.exit(status === 'ok' ? 0 : 1);

import { mkdirSync, readFileSync, readdirSync, existsSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';

const WIDE = { width: 1440, height: 900 };
const NARROW = { width: 390, height: 844 };
const ROLES = {
  admin: { login: 'root', lang: 'ru', locale: 'ru-RU', theme: 'dark', sizes: [WIDE, NARROW] },
  'admin-en': { login: 'walk-en', lang: 'en', locale: 'en-US', theme: 'light', sizes: [WIDE] },
  reseller: { login: 'res1', lang: 'ru', locale: 'ru-RU', theme: 'dark', sizes: [WIDE, NARROW] },
  user: { login: 'alice', lang: 'ru', locale: 'ru-RU', theme: 'dark', sizes: [WIDE, NARROW] },
  guest: { login: null, lang: 'ru', locale: 'ru-RU', theme: 'dark', sizes: [WIDE, NARROW] },
};
const GUEST_PAGES = [
  ['login', '/login'],
  ['reset', '/reset'],
  ['reset-bad-key', '/reset?key=walk-no-such-key'],
  ['verify-bad-key', '/verify?key=walk-no-such-key'],
  ['setup-closed', '/setup'],
  ['callback-empty', '/callback'],
  ['screen-without-session', '/f/keel.principal.list'],
  ['unknown-address', '/walk-no-such-page'],
];
const ALLOWED_WRITES = new Set(['auth.login', 'auth.logout', 'settings.pref.set']);
const ENDLESS = /^\/api\/v1\/(events|pipe|x\/)/;
const TALLEST = 5000;
const SMALLEST_TEXT = 14;
const SETTLE_LIMIT = 10_000;
const QUIET_ROUNDS = 3;
const ROUND = 150;
const AFTER_RESIZE = 400;
const ACTION_LIMIT = 8000;
const LOAD_LIMIT = 45_000;
const ROWS_TRIED = 10;
const WIZARD_STEPS = 8;
const SAMPLES = 25;
const LONG_KEY = /(?<![\w@/.-])[a-z][a-z0-9_]*(?:\.[a-z][a-z0-9_]*){2,}(?![\w@-]|\.\w)/g;
const LABEL_KEY = /^[a-z][a-z0-9_]*\.[a-z][A-Za-z0-9_]*$/;
const NOT_KEYS = /\.(example|test|conf|log|com|hu)$/;

const MAIN = 'phx-layout keel-screen';
const DIALOG = '[role="alertdialog"], .cdk-overlay-container [role="dialog"]';
const ASIDE = 'keel-aside section[role="dialog"]';
const OVERLAYS = '[role="alertdialog"]:visible, [role="dialog"]:visible, [role="menu"]:visible';
const ROWS = `${MAIN} [role="row"]:has([role="cell"], [role="gridcell"])`;
const KEBAB = '.kebab:visible';

function flatten(messages, prefix, into) {
  for (const [key, value] of Object.entries(messages)) {
    const path = prefix === '' ? key : `${prefix}.${key}`;
    if (value !== null && typeof value === 'object') {
      flatten(value, path, into);
    } else {
      into.set(path, String(value));
    }
  }
  return into;
}

function translate(words, key) {
  const own = words.get(key);
  if (own !== undefined) {
    return own;
  }
  const segments = key.split('.');
  for (const depth of [2, 1, 3]) {
    const shared = words.get(['keel', ...segments.slice(depth)].join('.'));
    if (segments.length > depth && shared !== undefined) {
      return shared;
    }
  }
  return key;
}

function merge(dir, out) {
  const parts = readdirSync(dir)
    .filter((name) => /^walk-.+\.json$/.test(name))
    .sort();
  const runs = parts.map((name) => JSON.parse(readFileSync(join(dir, name), 'utf8')));
  const lines = ['# walk stand', '', '| product | role | screens | shots | failed to open | with console errors | with failed requests | raw keys | overflow | small text | cut text |', '|---|---|---|---|---|---|---|---|---|---|---|'];
  const raw = new Map();
  const wide = [];
  const broken = [];
  const errors = new Map();
  const skipped = new Map();
  for (const run of runs) {
    const shots = run.screens.flatMap((screen) => screen.shots.map((shot) => ({ screen, shot })));
    const count = (test) => run.screens.filter(test).length;
    lines.push(
      `| ${run.product} | ${run.role} | ${run.screens.length} | ${shots.length} | ${count((s) => s.error !== null)} | ${count((s) => s.consoleErrors.length > 0)} | ${count((s) => s.failedRequests.length > 0)} | ${count((s) => s.shots.some((x) => x.rawKeys.length > 0))} | ${count((s) => s.shots.some((x) => x.overflow > 0))} | ${count((s) => s.shots.some((x) => x.smallText.length > 0))} | ${count((s) => s.shots.some((x) => x.cutText.length > 0))} |`,
    );
    const here = `${run.product}/${run.role}`;
    for (const { screen, shot } of shots) {
      for (const key of shot.rawKeys) {
        raw.set(key, `${here} ${screen.name}`);
      }
      if (shot.overflow > 0) {
        wide.push(`${here} ${screen.name} at ${shot.width}: ${shot.overflow}px`);
      }
    }
    for (const screen of run.screens) {
      if (screen.error !== null) {
        broken.push(`${here} ${screen.name}: ${screen.error}`);
      }
      for (const message of screen.consoleErrors) {
        errors.set(message, `${here} ${screen.name}`);
      }
      for (const message of screen.failedRequests) {
        errors.set(message, `${here} ${screen.name}`);
      }
    }
    for (const entry of run.notOpened) {
      skipped.set(`${run.product} ${entry.screen} ${entry.action}`, entry.reason);
    }
    if (run.truncated) {
      broken.push(`${here}: the walk did not finish`);
    }
  }
  const section = (title, items) => {
    lines.push('', `## ${title} (${items.length})`, '', ...items.slice(0, 80).map((item) => `- ${item}`));
  };
  section('screens that did not open', broken);
  section('raw translation keys', [...raw].map(([key, place]) => `\`${key}\` first at ${place}`));
  section('horizontal overflow', wide);
  section('console errors and failed requests', [...errors].map(([text, place]) => `\`${text.replaceAll('`', "'")}\` at ${place}`));
  section('actions not opened', [...skipped].map(([action, reason]) => `${action}: ${reason}`));
  writeFileSync(out, `${JSON.stringify(runs, null, 2)}\n`);
  console.log(lines.join('\n'));
}

if (process.argv[2] === 'merge') {
  merge(process.argv[3], process.argv[4]);
  process.exit(0);
}

const {
  STAND_FRONTEND,
  STAND_OUT,
  STAND_URL,
  STAND_PASSWORD,
  STAND_PRODUCT,
  STAND_ROLE,
  STAND_PHASE,
  STAND_SETUP_KEY,
  STAND_SECONDS,
} = process.env;
const role = ROLES[STAND_ROLE];
if (role === undefined) {
  throw new Error(`STAND_ROLE is ${STAND_ROLE}, not one of ${Object.keys(ROLES).join(', ')}`);
}
const { chromium } = createRequire(join(STAND_FRONTEND, 'package.json'))('@playwright/test');

const shotsDir = join(STAND_OUT, 'screens');
mkdirSync(shotsDir, { recursive: true });
const journal = join(shotsDir, `walk-${STAND_PRODUCT}-${STAND_ROLE}.json`);
const walk = existsSync(journal)
  ? JSON.parse(readFileSync(journal, 'utf8'))
  : { product: STAND_PRODUCT, role: STAND_ROLE, truncated: false, screens: [], notOpened: [] };
const deadline = Date.now() + Number(STAND_SECONDS ?? 1500) * 1000;

const modes = new Map();
const descriptors = new Map();
const answers = new Map();
const inflight = new Set();
const held = new Set();
let words = new Map();
let namespaces = new Set();
let current = null;

const browser = await chromium.launch();
const context = await browser.newContext({
  baseURL: STAND_URL,
  ignoreHTTPSErrors: true,
  colorScheme: role.theme,
  locale: role.locale,
  timezoneId: 'UTC',
  viewport: WIDE,
});
context.setDefaultTimeout(ACTION_LIMIT);
context.setDefaultNavigationTimeout(LOAD_LIMIT);
const page = await context.newPage();

const pathOf = (url) => new URL(url).pathname;
const funcOf = (url) => decodeURIComponent(pathOf(url).split('/').pop());

await context.route(/\/api\/v1\/(call|x)\//, async (route) => {
  const func = funcOf(route.request().url());
  const streamed = pathOf(route.request().url()).startsWith('/api/v1/x/');
  if (streamed ? route.request().method() === 'GET' : modes.size === 0 || ALLOWED_WRITES.has(func) || modes.get(func) === 'read') {
    await route.continue();
    return;
  }
  held.add(route.request());
  current?.blockedWrites.push(func);
  await route.abort('blockedbyclient');
});

page.on('dialog', (dialog) => dialog.accept());
page.on('request', (request) => {
  if (!ENDLESS.test(pathOf(request.url())) && request.resourceType() !== 'eventsource') {
    inflight.add(request);
  }
});
page.on('requestfinished', (request) => inflight.delete(request));
page.on('requestfailed', (request) => {
  inflight.delete(request);
  const reason = request.failure()?.errorText ?? 'failed';
  if (!held.has(request) && reason !== 'net::ERR_ABORTED') {
    current?.failedRequests.push(`${reason} ${request.method()} ${pathOf(request.url())}`);
  }
});
page.on('response', async (response) => {
  const path = pathOf(response.url());
  if (response.status() >= 400) {
    current?.failedRequests.push(`${response.status()} ${response.request().method()} ${path}`);
    return;
  }
  if (!path.startsWith('/api/v1/call/') || response.status() !== 200) {
    return;
  }
  try {
    const body = await response.json();
    const func = funcOf(response.url());
    const held = answers.get(func);
    if (!Array.isArray(held?.data) || body.data?.data?.length >= held.data.length) {
      answers.set(func, body.data);
    }
  } catch (error) {
    if (!/No resource with given identifier|Target closed|navigation/.test(error.message)) {
      current?.notes.push(`the answer of ${path} was not read: ${error.message}`);
    }
  }
});
page.on('console', (message) => {
  if (message.type() === 'error' && !message.text().includes('ERR_BLOCKED_BY_CLIENT')) {
    current?.consoleErrors.push(message.text().slice(0, 300));
  }
});
page.on('pageerror', (error) => current?.consoleErrors.push(`pageerror: ${error.message.slice(0, 300)}`));

const save = () => writeFileSync(journal, `${JSON.stringify(walk, null, 2)}\n`);

async function settle() {
  const until = Date.now() + SETTLE_LIMIT;
  let quiet = 0;
  while (Date.now() < until) {
    const loading = await page
      .locator('phx-loader:visible, phx-skeleton:visible, keel-screen[data-phase="loading"]')
      .count();
    quiet = inflight.size === 0 && loading === 0 ? quiet + 1 : 0;
    if (quiet >= QUIET_ROUNDS) {
      return;
    }
    await page.waitForTimeout(ROUND);
  }
  current?.notes.push(`still busy after ${SETTLE_LIMIT} ms`);
}

async function fit(size) {
  await page.setViewportSize(size);
  await page.waitForTimeout(AFTER_RESIZE);
  await settle();
  for (let round = 0; round < 3; round++) {
    const extra = await page.evaluate(() => {
      let most = document.documentElement.scrollHeight - window.innerHeight;
      for (const element of document.querySelectorAll('*')) {
        const { overflowY } = getComputedStyle(element);
        if ((overflowY === 'auto' || overflowY === 'scroll') && element.clientHeight > 0) {
          most = Math.max(most, element.scrollHeight - element.clientHeight);
        }
      }
      return most;
    });
    const height = page.viewportSize().height;
    if (extra <= 1 || height >= TALLEST) {
      return;
    }
    await page.setViewportSize({ width: size.width, height: Math.min(height + extra, TALLEST) });
    await page.waitForTimeout(AFTER_RESIZE);
  }
}

async function measure() {
  const found = await page.evaluate(
    ({ smallest, samples }) => {
      const small = new Set();
      const shared = new Set();
      const cut = new Set();
      const past = new Set();
      const texts = [];
      const isKit = (node) =>
        node.tagName.toLowerCase().startsWith('phx-') ||
        [...node.attributes].some((attribute) => attribute.name.startsWith('phx'));
      const ownerOf = (element) => {
        const mark = [...element.attributes].find((a) => a.name.startsWith('_ngcontent-'));
        if (mark !== undefined) {
          const host = mark.name.replace('_ngcontent-', '_nghost-');
          for (let node = element; node !== null; node = node.parentElement) {
            if (node.hasAttribute(host)) {
              return node;
            }
          }
          const author = document.querySelector(`[${host}]`);
          if (author !== null) {
            return author;
          }
        }
        for (let node = element; node !== null; node = node.parentElement) {
          if (/^(phx|keel)-/i.test(node.tagName)) {
            return node;
          }
        }
        return element;
      };
      const scrolled = (element) => {
        for (let node = element.parentElement; node !== null; node = node.parentElement) {
          if (getComputedStyle(node).overflowX !== 'visible' && node.scrollWidth > node.clientWidth) {
            return true;
          }
        }
        return false;
      };
      const isCut = (element) => {
        let node = element;
        for (let depth = 0; node !== null && depth < 3; depth++, node = node.parentElement) {
          const style = getComputedStyle(node);
          const hidden = style.overflowX === 'hidden' || style.overflowX === 'clip';
          if (hidden && node.clientWidth > 1 && node.scrollWidth > node.clientWidth + 1) {
            return true;
          }
          if (style.webkitLineClamp !== 'none' && node.scrollHeight > node.clientHeight + 1) {
            return true;
          }
        }
        return false;
      };
      const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
      while (walker.nextNode()) {
        const element = walker.currentNode.parentElement;
        const text = walker.currentNode.textContent.trim();
        if (text === '' || element === null || element.closest('script, style') !== null) {
          continue;
        }
        if (!element.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) {
          continue;
        }
        const box = element.getBoundingClientRect();
        if (box.width <= 1 || box.height <= 1 || box.right <= 0) {
          continue;
        }
        texts.push(text);
        const short = text.slice(0, 60);
        const size = parseFloat(getComputedStyle(element).fontSize);
        if (size < smallest) {
          const owner = ownerOf(element);
          (isKit(owner) ? shared : small).add(`${size}px ${owner.tagName.toLowerCase()}: ${short}`);
        }
        if (box.right > window.innerWidth + 1 && !scrolled(element)) {
          past.add(short);
        }
        if (element.closest('[title]') === null && isCut(element)) {
          cut.add(short);
        }
      }
      for (const input of document.querySelectorAll('input[placeholder], textarea[placeholder]')) {
        texts.push(input.getAttribute('placeholder'));
      }
      let overflow = document.documentElement.scrollWidth - window.innerWidth;
      for (const content of document.querySelectorAll('.phx-layout__content')) {
        overflow = Math.max(overflow, content.scrollWidth - content.clientWidth);
      }
      return {
        overflow: Math.max(0, overflow),
        texts,
        smallText: [...small].slice(0, samples),
        sharedSmallText: shared.size,
        cutText: [...cut].slice(0, samples),
        pastEdge: [...past].slice(0, samples),
      };
    },
    { smallest: SMALLEST_TEXT, samples: SAMPLES },
  );
  const { texts, ...rest } = found;
  const keys = new Set();
  for (const text of texts) {
    for (const key of [...(text.match(LONG_KEY) ?? []), ...(text.match(LABEL_KEY) ?? [])]) {
      if (namespaces.has(key.split('.')[0]) && !modes.has(key) && !NOT_KEYS.test(key)) {
        keys.add(key);
      }
    }
  }
  return { ...rest, rawKeys: [...keys] };
}

async function titleNow() {
  return page.evaluate((dialog) => {
    const top = [...document.querySelectorAll(dialog)].pop();
    const scope = top ?? document.querySelector('phx-layout keel-screen') ?? document.body;
    const heading = scope.querySelector('h1, h2, h3, [role="heading"]');
    return heading?.textContent.trim() || document.title;
  }, DIALOG);
}

async function shoot(entry, width) {
  const number = String(entry.number).padStart(3, '0');
  const file = join(STAND_PRODUCT, STAND_ROLE, String(width), `${number}-${entry.name}.png`);
  mkdirSync(dirname(join(shotsDir, file)), { recursive: true });
  const measured = await measure();
  await page.screenshot({ path: join(shotsDir, file) });
  entry.shots.push({ width, file, ...measured });
}

async function capture(entry) {
  entry.title = await titleNow();
  await page.mouse.move(WIDE.width - 1, WIDE.height - 1);
  await page.waitForTimeout(AFTER_RESIZE);
  const opened = await page.locator(OVERLAYS).count();
  for (const size of role.sizes) {
    await fit(size);
    if (opened > 0 && (await page.locator(OVERLAYS).count()) === 0) {
      entry.notes.push(`what was opened closed when the window became ${size.width} wide`);
    }
    await shoot(entry, size.width);
  }
  await page.setViewportSize(WIDE);
  await page.waitForTimeout(AFTER_RESIZE);
}

async function screen(name, work) {
  if (Date.now() > deadline) {
    walk.truncated = true;
    return null;
  }
  const entry = {
    number: walk.screens.length + 1,
    name,
    address: '',
    title: '',
    error: null,
    consoleErrors: [],
    failedRequests: [],
    blockedWrites: [],
    notes: [],
    shots: [],
  };
  current = entry;
  let found;
  try {
    found = await work(entry);
  } catch (error) {
    entry.error = error.message.split('\n')[0].slice(0, 300);
  }
  if (entry.shots.length === 0 && entry.error === null) {
    current = null;
    return found;
  }
  if (entry.shots.length === 0) {
    try {
      await capture(entry);
    } catch (error) {
      entry.notes.push(`not photographed: ${error.message.split('\n')[0]}`);
    }
  }
  entry.address = entry.address || new URL(page.url()).pathname + new URL(page.url()).search;
  for (const list of ['consoleErrors', 'failedRequests', 'blockedWrites', 'notes']) {
    entry[list] = [...new Set(entry[list])];
  }
  walk.screens.push(entry);
  save();
  console.log(`${entry.number} ${name}${entry.error === null ? '' : ` FAILED: ${entry.error}`}`);
  current = null;
  return found;
}

const note = (screenName, action, reason) => walk.notOpened.push({ screen: screenName, action, reason });

async function go(address) {
  await page.setViewportSize(WIDE);
  if (page.url().startsWith('http')) {
    await page.evaluate(() => {
      localStorage.clear();
      sessionStorage.clear();
    });
  }
  inflight.clear();
  await page.goto(address);
  await settle();
}

async function api(path) {
  return page.evaluate(async (target) => {
    const response = await fetch(target);
    if (!response.ok) {
      throw new Error(`${target} answered ${response.status}`);
    }
    const body = await response.json();
    return body.data ?? body;
  }, path);
}

async function login() {
  await page.goto('/login');
  const form = page.locator('keel-login form[data-step="password"]');
  await form.locator('input[autocomplete="username"]').fill(role.login);
  await form.locator('input[autocomplete="current-password"]').fill(STAND_PASSWORD);
  await form.locator('button[type="submit"]').click();
  await page.locator('keel-layout').waitFor({ timeout: LOAD_LIMIT });
  await settle();
}

const queue = [];
const seen = new Set();

function enqueue(func, params = {}) {
  const query = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== undefined && value !== null) {
      query.set(key, typeof value === 'object' ? JSON.stringify(value) : String(value));
    }
  }
  const text = query.toString();
  const mark = text === '' ? func : `${func}?`;
  if (seen.has(mark)) {
    return;
  }
  seen.add(mark);
  queue.push({ func, address: `/f/${func}${text === '' ? '' : `?${text}`}` });
}

function tokens(params, row, key, screenParams) {
  const body = {};
  for (const [name, value] of Object.entries(params)) {
    let resolved = value;
    if (typeof value === 'string' && value.startsWith('$screen.params.')) {
      resolved = screenParams[value.slice('$screen.params.'.length).replace('?', '')];
    } else if (value === '$id') {
      resolved = row?.[key];
    } else if (typeof value === 'string' && value.startsWith('$')) {
      resolved = row?.[value.slice(1)];
    }
    if (resolved !== undefined && resolved !== null) {
      body[name] = resolved;
    }
  }
  return body;
}

const usesRows = (params) =>
  Object.values(params).some((value) => typeof value === 'string' && value.startsWith('$') && !value.startsWith('$screen.'));

const labelOf = (descriptor, action) => {
  const prefix = descriptor.name.slice(0, descriptor.name.lastIndexOf('.'));
  return translate(words, action.label ?? `${prefix}.action.${action.id}`);
};

async function shut() {
  const dialog = page.locator(DIALOG);
  if ((await dialog.count()) === 0) {
    return;
  }
  await page.keyboard.press('Escape');
  await dialog.first().waitFor({ state: 'detached', timeout: 2000 }).catch(() => {
    current?.notes.push('the dialog did not close on Escape');
  });
}

async function confirmation(entry) {
  await page.locator(DIALOG).first().waitFor();
  await settle();
  await capture(entry);
  await shut();
}

function holds(expression, row) {
  const [[operator, operand]] = Object.entries(expression);
  if (operator === 'and') {
    return operand.every((item) => holds(item, row));
  }
  if (operator === 'or') {
    return operand.some((item) => holds(item, row));
  }
  if (operator === 'not') {
    return !holds(operand, row);
  }
  if (operator === 'truthy') {
    return Boolean(row[operand]);
  }
  if (operator === 'empty') {
    const value = row[operand];
    return value === undefined || value === null || value === '' || (Array.isArray(value) && value.length === 0);
  }
  const [field, expected] = operand;
  const value = row[field];
  const tests = {
    eq: () => value === expected,
    ne: () => value !== expected,
    gt: () => value > expected,
    lt: () => value < expected,
    in: () => expected.includes(value),
    matches: () => new RegExp(expected).test(String(value)),
  };
  return tests[operator]?.() ?? false;
}

function followLinks(descriptor, rows, params) {
  const ui = descriptor.ui ?? {};
  const key = descriptor.key ?? 'id';
  const open = rows.filter((row) => !ui.fixed_if || !holds(ui.fixed_if, row)).slice(0, ROWS_TRIED);
  const targets = (row) => [
    ...(ui.columns ?? []).map((column) => {
      const chosen = (column.links ?? []).find((link) => row !== undefined && holds(link.when, row));
      return chosen === undefined ? column.to : chosen.screen ? chosen : undefined;
    }),
    ui.detail,
  ];
  for (const row of open.length > 0 ? open : [undefined]) {
    for (const link of targets(row).filter(Boolean)) {
      const wanted = link.params ?? {};
      if (row !== undefined || !usesRows(wanted)) {
        enqueue(link.screen, tokens(wanted, row, key, params));
      } else {
        note(descriptor.name, `link to ${link.screen}`, 'the list has no row that opens');
      }
    }
  }
}

async function openMenuOfRow(index) {
  await page.locator(ROWS).nth(index).locator(KEBAB).first().click();
  await page.getByRole('menuitem').first().waitFor();
}

async function rowActions(descriptor, actions, rows, params, home) {
  await go(home);
  const count = Math.min(await page.locator(ROWS).count(), ROWS_TRIED);
  let menus = 0;
  const left = new Map(actions.map((action) => [action.id, action]));
  for (let index = 0; index < count && left.size > 0 && Date.now() < deadline; index++) {
    let offered;
    try {
      await go(home);
      if ((await page.locator(ROWS).nth(index).locator(KEBAB).count()) === 0) {
        continue;
      }
      menus++;
      await openMenuOfRow(index);
      offered = (await page.getByRole('menuitem').allInnerTexts()).map((text) => text.trim());
    } catch (error) {
      note(descriptor.name, `row ${index + 1}`, `the menu of the row did not open: ${error.message.split('\n')[0]}`);
      continue;
    }
    await page.keyboard.press('Escape');
    for (const action of [...left.values()]) {
      const label = labelOf(descriptor, action);
      const row = rows[index];
      if (!offered.includes(label) || (row !== undefined && action.hidden_if && holds(action.hidden_if, row))) {
        continue;
      }
      left.delete(action.id);
      const key = descriptor.key ?? 'id';
      if (action.screen) {
        enqueue(action.screen, tokens(action.params ?? { [key]: '$id' }, rows[index], key, params));
      } else if (action.function && action.confirm && action.role !== 'download') {
        await screen(`${descriptor.name}+${action.id}`, async (entry) => {
          await go(home);
          await openMenuOfRow(index);
          await page.getByRole('menuitem', { name: label, exact: true }).click();
          await confirmation(entry);
        });
      } else {
        note(descriptor.name, action.id, action.role === 'download' ? 'downloads a file' : action.role === 'external' ? 'leaves for another address' : 'runs at once, without a form or a confirmation');
      }
    }
  }
  for (const action of left.values()) {
    note(descriptor.name, action.id, menus === 0 ? 'the list has no row with a menu' : `none of the first ${menus} rows with a menu offers it`);
  }
}

async function pickFirstRow() {
  await page.locator(`${MAIN} [role="row"] input[type="checkbox"]`).nth(1).dispatchEvent('click');
  await page.waitForTimeout(AFTER_RESIZE);
}

async function toolbarAction(descriptor, action, rows, params, home, onRows) {
  const picks = action.role === 'delete' || action.role === 'group' || Object.values(action.params ?? {}).includes('$selected');
  const button = `${MAIN} [data-action="${action.id}"]`;
  if (action.screen && !picks) {
    if (rows.length === 0 && usesRows(action.params ?? {})) {
      note(descriptor.name, action.id, 'needs a row and there is none');
      return;
    }
    enqueue(action.screen, tokens(action.params ?? {}, rows[0], descriptor.key ?? 'id', params));
    return;
  }
  if (onRows) {
    return;
  }
  if (!action.screen && !(action.function && action.confirm)) {
    if (action.role !== 'refresh' && action.role !== 'export') {
      note(descriptor.name, action.id, 'runs at once, without a form or a confirmation');
    }
    return;
  }
  await screen(`${descriptor.name}+${action.id}`, async (entry) => {
    await go(home);
    if (picks) {
      if (rows.length === 0) {
        note(descriptor.name, action.id, 'needs a picked row and the list is empty');
        return;
      }
      await pickFirstRow();
    }
    const found = page.locator(button).first();
    if ((await found.count()) === 0 || (await found.isDisabled())) {
      note(descriptor.name, action.id, 'the button is not offered on this screen');
      return;
    }
    if (await found.isVisible()) {
      await found.click();
    } else {
      await found.dispatchEvent('click');
    }
    await settle();
    if (action.screen) {
      await capture(entry);
    } else {
      await confirmation(entry);
    }
  });
}

async function card(descriptor, home) {
  const opened = await screen(`${descriptor.name}+card`, async (entry) => {
    await go(home);
    const cells = page.locator(`${MAIN} [role="row"]:has([role="cell"], [role="gridcell"])`).first().locator('[role="cell"], [role="gridcell"]');
    const count = await cells.count();
    if (count === 0) {
      return null;
    }
    await cells.nth(Math.min(1, count - 1)).click();
    await settle();
    const beside =
      (await page.locator(ASIDE).count()) > 0 ||
      (await page.locator(`${MAIN} keel-master-detail .detail[data-selected]`).count()) > 0;
    if (!beside) {
      return null;
    }
    await capture(entry);
    return new URL(page.url()).pathname + new URL(page.url()).search;
  });
  if (opened) {
    await tabs(descriptor.name, opened);
  }
}

async function tabs(name, address) {
  const selector = `${ASIDE} [role="tab"], ${MAIN} [role="tab"]`;
  await go(address);
  const count = await page.locator(selector).count();
  for (let index = 1; index < count; index++) {
    await screen(`${name}+tab-${index + 1}`, async (entry) => {
      await go(address);
      await page.locator(selector).nth(index).click();
      await settle();
      await capture(entry);
    });
  }
}

async function fill(wizard, entry) {
  for (const box of await wizard.getByRole('combobox').all()) {
    if (!(await box.isVisible()) || !(await box.isEnabled())) {
      continue;
    }
    const written = await box.evaluate((element) => (element.value ?? element.textContent ?? '').trim());
    if (written !== '' && !/выбер|select|choose/i.test(written)) {
      continue;
    }
    try {
      await box.click();
      await page.getByRole('option').first().click({ timeout: 2000 });
      await settle();
    } catch {
      entry.notes.push('a choice of the wizard had nothing to pick');
      await page.keyboard.press('Escape');
    }
  }
  for (const input of await wizard.locator('input:not([type="checkbox"]):not([type="radio"]):not([role="combobox"])').all()) {
    const type = await input.getAttribute('type');
    if (type === 'file' || !(await input.isVisible()) || !(await input.isEditable()) || (await input.inputValue()) !== '') {
      continue;
    }
    const group = await input.evaluate((element) => element.closest('[role="group"]')?.getAttribute('aria-label') ?? element.closest('[role="group"]')?.textContent ?? '');
    if (type === 'password') {
      await input.fill('Walk-probe-1234567');
    } else if (type === 'number') {
      await input.fill('1');
    } else {
      await input.fill(/домен|domain/i.test(group) ? 'probe-walk.example' : 'walkprobe');
    }
  }
}

async function steps(func, address) {
  const taken = new Set();
  for (let step = 0; step < WIZARD_STEPS; step++) {
    const more = await screen(`${func}+step-${step + 2}`, async (entry) => {
      await go(address);
      const wizard = page.locator(`${MAIN} keel-wizard`).first();
      for (let passed = 0; passed <= step; passed++) {
        const before = await wizard.getAttribute('data-step');
        const next = wizard.locator('button.next');
        if ((await next.count()) === 0) {
          return false;
        }
        await fill(wizard, entry);
        await next.click();
        await settle();
        const after = await wizard.getAttribute('data-step');
        if (after === before) {
          note(func, `step after ${before}`, 'the wizard did not go on with probe values');
          return false;
        }
        if (passed === step && !taken.has(after)) {
          taken.add(after);
          entry.name = `${func}+step-${after}`;
          await capture(entry);
          return true;
        }
      }
      return false;
    });
    if (more !== true) {
      return;
    }
  }
}

async function walkScreen({ func, address }) {
  const descriptor = descriptors.get(func) ?? null;
  answers.delete(func);
  let phase = null;
  let arrived = '';
  await screen(func, async (entry) => {
    entry.address = address;
    await go(address);
    if (pathOf(page.url()) === '/login') {
      entry.notes.push('the session was lost, signed in again');
      await login();
      await go(address);
    }
    arrived = new URL(page.url()).pathname + new URL(page.url()).search;
    const main = page.locator(MAIN).first();
    if ((await main.count()) > 0) {
      phase = await main.getAttribute('data-phase');
      if (phase === 'failed' || phase === 'missing' || phase === 'off') {
        entry.error = `the screen stands in the state ${phase}: ${(await main.innerText()).trim().slice(0, 200)}`;
      }
    } else if ((await page.locator('keel-home').count()) === 0) {
      entry.error = 'no screen is drawn';
    }
    if ((await page.locator('keel-not-found, phx-not-found').count()) > 0 && entry.error === null) {
      entry.error = 'the address is not found';
    }
    await capture(entry);
    await shut();
  });
  if (phase !== 'screen' && phase !== 'view') {
    return;
  }
  if (descriptor === null) {
    await tabs(func, arrived);
    return;
  }
  const ui = descriptor.ui ?? {};
  const params = Object.fromEntries(new URL(arrived, STAND_URL).searchParams);
  const actions = ui.actions ?? [];
  const byId = new Map(actions.map((action) => [action.id, action]));
  if (descriptor.kind === 'wizard') {
    await steps(func, arrived);
  }
  if (descriptor.kind === 'list') {
    const answer = answers.get(ui.read ?? func);
    const rows = Array.isArray(answer?.data) ? answer.data : [];
    const onRows = new Set(ui.row_actions ?? []);
    followLinks(descriptor, rows, params);
    if (answer?.notice?.open) {
      enqueue(answer.notice.open.screen, answer.notice.open.params ?? {});
    }
    for (const action of actions.filter((item) => item.row_only !== true && item.notice_only !== true)) {
      if (!onRows.has(action.id)) {
        await toolbarAction(descriptor, action, rows, params, arrived, false);
      }
    }
    const listed = [...onRows].map((id) => byId.get(id)).filter((action) => action !== undefined);
    if (listed.length > 0) {
      await rowActions(descriptor, listed, rows, params, arrived);
    }
    if (rows.length > 0) {
      await card(descriptor, arrived);
    }
  } else {
    const data = answers.get(func);
    for (const action of actions) {
      await toolbarAction(descriptor, action, data ? [data] : [], params, arrived, false);
    }
    await tabs(func, arrived);
  }
}

function menuFuncs(items, into) {
  for (const item of items) {
    const { switcher } = item;
    into.push(
      item.func,
      switcher?.func,
      switcher?.all?.func,
      switcher?.create?.func,
      switcher?.narrow?.func,
      ...(switcher?.narrow?.also ?? []),
    );
    menuFuncs(item.children ?? [], into);
  }
  return into.filter((func) => func !== undefined);
}

async function overlay(name, open) {
  await screen(`shell+${name}`, async (entry) => {
    await go('/');
    if ((await open()) === false) {
      return;
    }
    await settle();
    await capture(entry);
    await page.keyboard.press('Escape');
  });
}

async function shell() {
  await screen('home', async (entry) => {
    await go('/');
    await capture(entry);
  });
  await overlay('home-settings', async () => {
    const button = page.locator('keel-home-settings button').first();
    if ((await button.count()) === 0) {
      return false;
    }
    await button.click();
    return true;
  });
  for (const rail of ['user', 'notifications', 'tasks', 'help']) {
    await overlay(rail, async () => {
      const item = page.locator(`phx-rail-item[data-rail="${rail}"]`);
      if ((await item.count()) === 0) {
        note('shell', rail, 'the rail has no such item');
        return false;
      }
      await item.locator('button, a').first().click();
      return true;
    });
  }
  await overlay('find', async () => {
    await page.locator('phx-tab-bar [phxPaletteTrigger], phx-tab-bar button[phxtabbartools]').first().click();
    return true;
  });
  await overlay('act-as', async () => {
    await page.locator('phx-rail-item[data-rail="user"]').locator('button, a').first().click();
    const entry = page.getByRole('menuitem', { name: translate(words, 'keel.shell.user.act_as'), exact: true });
    if ((await entry.count()) === 0) {
      return false;
    }
    await entry.click();
    return true;
  });
  if (role.sizes.includes(NARROW)) {
    await screen('shell+menu', async (entry) => {
      await go('/');
      await page.setViewportSize(NARROW);
      await settle();
      await page.locator('phx-topbar button').first().click();
      await settle();
      entry.title = 'menu';
      await shoot(entry, NARROW.width);
      await page.setViewportSize(WIDE);
    });
  }
}

async function signedIn() {
  await login();
  for (const descriptor of await api('/api/v1/functions')) {
    descriptors.set(descriptor.name, descriptor);
    modes.set(descriptor.name, descriptor.mode);
  }
  const catalogue = await api(`/api/v1/i18n?lang=${role.lang}`);
  words = flatten(catalogue.messages, '', new Map());
  namespaces = new Set([...words.keys()].map((key) => key.split('.')[0]));
  const boot = await api('/api/v1/boot');
  if (boot.principal?.lang !== role.lang) {
    throw new Error(`${role.login} speaks ${boot.principal?.lang}, the role ${STAND_ROLE} wants ${role.lang}`);
  }
  await shell();
  for (const group of boot.menu) {
    for (const func of menuFuncs(group.items, [])) {
      enqueue(func);
    }
  }
  for (const shortcut of boot.shortcuts ?? []) {
    enqueue(shortcut.screen);
  }
  for (const func of ['auth.session.list', 'auth.token.list', 'auth.totp.enroll']) {
    enqueue(func);
  }
  walk.menu = queue.map((item) => item.func);
  while (queue.length > 0 && !walk.truncated) {
    await walkScreen(queue.shift());
    if (Date.now() > deadline) {
      walk.truncated = true;
    }
  }
}

async function guest() {
  const pages =
    STAND_PHASE === 'setup'
      ? [
          ['setup', `/setup?key=${STAND_SETUP_KEY}`, '/setup?key=<redacted>'],
          ['setup-login-before-admin', '/login'],
        ]
      : GUEST_PAGES;
  const index = await (async () => {
    await page.goto('/login');
    return api('/api/v1/i18n?lang=ru');
  })();
  words = flatten(index.messages, '', new Map());
  namespaces = new Set([...words.keys()].map((key) => key.split('.')[0]));
  for (const [name, address, shown] of pages) {
    await screen(name, async (entry) => {
      entry.address = shown ?? address;
      await go(address);
      await capture(entry);
    });
  }
}

try {
  await (role.login === null ? guest() : signedIn());
} finally {
  save();
  await browser.close();
}

if (walk.truncated) {
  console.error(`the walk did not finish in ${STAND_SECONDS} s, ${queue.length} screens were left`);
  process.exit(1);
}
if (walk.screens.length === 0) {
  console.error('no screen was photographed');
  process.exit(1);
}

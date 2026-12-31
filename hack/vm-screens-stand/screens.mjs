import { createRequire } from 'node:module';
import { join } from 'node:path';

const { STAND_FRONTEND, STAND_SCREENS, STAND_URL, STAND_PASSWORD } = process.env;
const { chromium } = createRequire(join(STAND_FRONTEND, 'package.json'))('@playwright/test');

const SIZES = [
  { width: 1440, height: 2200 },
  { width: 390, height: 3600 },
];
const WINDOW = { width: 1440, height: 900 };
const POWER_SIZES = [
  { width: 1440, height: 900 },
  { width: 390, height: 1400 },
];
const THEMES = ['light', 'dark'];
const ID = (tail) => `01J9ZX00000000000000000${tail}`;
const NETWORK = ID('NET');
const POOL4 = ID('P40');
const POOL6 = ID('P60');
const NODE = ID('N01');
const STORAGE = ID('S01');
const ACCOUNT = ID('ACC');
const MACHINE = ID('VM0');
const IMAGES = [
  [ID('DEB'), 'debian', '13'],
  [ID('UBN'), 'ubuntu', '26.04'],
  [ID('ALM'), 'almalinux', '10'],
  [ID('RCK'), 'rocky', '10'],
  [ID('ALP'), 'alpine', '3.23'],
];
const KEY = 'ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIExampleExampleExample alice@acme';
const NODE_MEMORY_MIB = 48128;
const LIMITS = {
  machines: { max: 3, free: 2 },
  vcpu: { max: 16, free: 7 },
  memory: { max: 32768, free: 6144 },
  disk: { max: 512000, free: 92160 },
  ipv4: { max: 2, free: 1 },
};
const REFUSAL = {
  code: 'conflict',
  key: 'vm.machine.error.name',
  fields: [
    { path: 'name', key: 'vm.machine.error.name' },
    {
      path: 'ip4',
      key: 'vm.address.error.taken',
      params: { address: '203.0.113.22' },
    },
    { path: 'keys', key: 'vm.machine.error.key', params: { line: 2 } },
    { path: 'userData', key: 'vm.machine.error.user_data' },
  ],
};

const MACHINES = [
  { id: ID('VM1'), name: 'web-01', state: 'running', tone: 'success', address: '203.0.113.21' },
  { id: ID('VM2'), name: 'db-01', state: 'stopped', tone: 'neutral', address: '203.0.113.22' },
];

const NODE_WORDS = {
  ru: {
    memory: 'занято 17 ГиБ из 64 ГиБ, 2 ГиБ оставлено узлу',
    storage: 'local-nvme: занято 500 ГиБ из 2 ТиБ (24 %), мгновенные копии',
    full: 'На узле не хватает памяти',
  },
  en: {
    memory: '17 GiB of 64 GiB in use, 2 GiB kept for the node',
    storage: 'local-nvme: 500 GiB of 2 TiB in use (24%), instant copies',
    full: 'The node has not enough memory left',
  },
};

const browser = await chromium.launch();
const broken = [];

function formOf(admin, lang, body) {
  const { values, changed } = body;
  const full = (values.memoryMib ?? 0) > NODE_MEMORY_MIB;
  const answer = {
    values: changed === 'network' ? { pool4: POOL4, ip4: null, pool6: POOL6, ip6: null } : {},
    options: { network: [{ value: NETWORK, label: 'public' }] },
    limits: admin ? {} : LIMITS,
    pools: [
      {
        id: POOL4,
        subnet: '203.0.113.0/24',
        next: '203.0.113.25',
        reserved: ['203.0.113.22'],
      },
      { id: POOL6, subnet: '2001:db8:10::/64', reserved: [] },
    ],
    image: values.source ? { id: values.source.image, minDiskMib: 4096, login: 'debian' } : null,
  };
  if (admin) {
    answer.options.node = [{ value: NODE, label: 'node-1' }];
    answer.options.storage = [{ value: STORAGE, label: 'local-nvme' }];
    answer.nodes = [
      {
        id: NODE,
        name: 'node-1',
        reason: full ? NODE_WORDS[lang].full : null,
      },
    ];
    answer.place = full ? null : { node: NODE, storage: STORAGE };
  }
  return answer;
}

async function answerData(page, admin, lang, created) {
  const answer = (func, data) =>
    page.route(`**/api/v1/call/${func}`, (route) =>
      route.fulfill({
        json: {
          ok: true,
          data: data(route),
          meta: { requestId: 'stand' },
        },
      }),
    );
  await answer('vm.machine.form', (route) => formOf(admin, lang, route.request().postDataJSON()));
  await answer('vm.machine.image.options', () => ({
    data: IMAGES.map(([value, family, version]) => ({
      value,
      label: `${family}-${version}`,
    })),
    more: false,
  }));
  await answer('vm.image.list', () => ({
    data: IMAGES.map(([id, family, version]) => ({ id, family, version })),
    total: IMAGES.length,
  }));
  await answer('keel.account.options', () => ({
    data: [{ value: ACCOUNT, label: 'acme' }],
    more: false,
  }));
  await answer('vm.node.get', () => ({
    name: 'node-1',
    threads: 32,
    memory: NODE_WORDS[lang].memory,
    storages: [NODE_WORDS[lang].storage],
  }));
  await answer('vm.network.get', () => ({ bridge: 'br0', vlan: 120 }));
  await page.route('**/api/v1/call/vm.machine.create', (route) =>
    route.fulfill({
      status: created.ok ? 200 : 409,
      json: { ...created, meta: { requestId: 'stand' } },
    }),
  );
}

async function signedIn(login, size) {
  const context = await browser.newContext({
    baseURL: STAND_URL,
    ignoreHTTPSErrors: true,
    viewport: size,
  });
  const page = await context.newPage();
  page.on('pageerror', (error) => broken.push(`${login} ${size.width}: ${error.message}`));
  await page.goto('/login');
  const form = page.locator('keel-login form[data-step="password"]');
  await form.locator('input[autocomplete="username"]').fill(login);
  await form.locator('input[autocomplete="current-password"]').fill(STAND_PASSWORD);
  await form.locator('button[type="submit"]').click();
  await page.locator('keel-layout').waitFor();
  return { context, page };
}

async function faultsOf(page) {
  return page.evaluate(() => {
    const found = [];
    if (document.documentElement.scrollWidth > window.innerWidth) {
      found.push(`the page is ${document.documentElement.scrollWidth} wide`);
    }
    for (const element of document.querySelectorAll('vm-machine-new *, vm-machine-password *')) {
      const text = [...element.childNodes].some(
        (node) => node.nodeType === Node.TEXT_NODE && node.textContent.trim() !== '',
      );
      const size = Number.parseFloat(getComputedStyle(element).fontSize);
      if (text && size < 14) {
        found.push(`${size}px: ${element.textContent.trim().slice(0, 40)}`);
      }
    }
    for (const element of document.querySelectorAll('vm-machine-new *')) {
      const clipped = getComputedStyle(element).textOverflow === 'ellipsis';
      if (clipped && element.scrollWidth > element.clientWidth) {
        found.push(`cut: ${element.textContent.trim().slice(0, 60)}`);
      }
    }
    return [...new Set(found)];
  });
}

async function shoot(page, name) {
  for (const theme of THEMES) {
    await page.emulateMedia({ colorScheme: theme });
    await page.waitForTimeout(800);
    await page.screenshot({
      path: join(STAND_SCREENS, `${name}-${theme}.png`),
    });
  }
  for (const fault of await faultsOf(page)) {
    console.log(`${name}: ${fault}`);
  }
}

async function filled(page) {
  await page.locator('vm-machine-new [data-field="network"]').waitFor();
  await page.locator('vm-machine-new [data-field="address4"]').waitFor();
  await page.locator('[data-field="name"] input').fill('web-02');
  await page.locator('[data-field="keys"] textarea').fill(KEY);
  await page.locator('[data-field="userData"] textarea').fill('#cloud-config\npackages: [nginx]');
}

async function scrolled(page, name, size) {
  await page.setViewportSize(WINDOW);
  await page.mouse.move(WINDOW.width / 2, WINDOW.height / 2);
  await page.mouse.wheel(0, WINDOW.height / 2);
  await shoot(page, name);
  await page.setViewportSize(size);
}

async function submittedByKeyboard(page, name) {
  const expected = await page.evaluate(() =>
    [...document.querySelectorAll('vm-machine-new [data-field]')]
      .filter((field) =>
        field.querySelector(
          'input:not([disabled]), textarea:not([disabled]), button:not([disabled]), [tabindex="0"]',
        ),
      )
      .map((field) => field.dataset.field),
  );
  const images = page.locator('vm-machine-new input[type="radio"]');
  await images.first().focus();
  await page.keyboard.press('ArrowRight');
  if (!(await images.nth(1).isChecked())) {
    throw new Error('keyboard: the arrows do not choose an image');
  }
  await page.keyboard.press('ArrowLeft');
  const reached = new Set(['image']);
  let at = null;
  for (let step = 0; step < 80 && at !== 'save'; step++) {
    await page.keyboard.press('Tab');
    at = await page.evaluate(() => {
      const held = document.activeElement;
      return held.matches('button.save')
        ? 'save'
        : (held.closest('[data-field]')?.dataset.field ?? null);
    });
    reached.add(at);
  }
  const missed = expected.filter((field) => !reached.has(field));
  if (at !== 'save' || missed.length > 0) {
    throw new Error(`keyboard: stopped at ${at}, not reached: ${missed.join(', ')}`);
  }
  console.log(`keyboard ${name}: ${[...reached].filter(Boolean).join(' ')}`);
  await page.keyboard.press('Enter');
}

async function screens(role, lang, size) {
  const login = `${role}-${lang}`;
  const admin = role === 'admin';
  const name = (state) => `${role}-${lang}-${state}-${size.width}`;
  const created = {
    ok: true,
    data: {
      id: MACHINE,
      login: 'debian',
      password: 'example-only-password',
    },
  };

  const first = await signedIn(login, size);
  await first.page.goto('/f/vm.machine.list');
  await first.page.locator('[data-action="create"]').first().waitFor();
  await shoot(first.page, name('list'));
  await answerData(first.page, admin, lang, created);
  await first.page.locator('[data-action="create"]').first().click();
  await filled(first.page);
  await shoot(first.page, name('new'));
  if (size.width === WINDOW.width) {
    await scrolled(first.page, name('scrolled'), size);
    await submittedByKeyboard(first.page, name('new'));
  } else {
    await first.page.locator('vm-machine-new button.save').click();
  }
  await first.page.locator('vm-machine-password').waitFor();
  await shoot(first.page, name('password'));
  await first.context.close();

  const second = await signedIn(login, size);
  await answerData(second.page, admin, lang, { ok: false, error: REFUSAL });
  await second.page.goto('/f/vm.machine.create');
  await filled(second.page);
  await second.page.locator('vm-machine-new button.save').click();
  await second.page.locator('[data-field="name"] phx-field-error').waitFor();
  for (const [field, value] of [
    ['vcpu', '8'],
    ['memoryGib', '64'],
    ['diskGib', '2'],
  ]) {
    await second.page.locator(`[data-field="${field}"] input`).fill(value);
  }
  await shoot(second.page, name('errors'));
  await second.context.close();
}

function rowOf(admin, machine) {
  const { id, name, state, address } = machine;
  return {
    id,
    name,
    state,
    address,
    system: 'Debian 13',
    vcpu: 2,
    memory: 4 * 2 ** 30,
    disk: 40 * 2 ** 30,
    operation: null,
    nodeId: admin ? NODE : null,
    accountId: admin ? ACCOUNT : null,
  };
}

function cardOf(admin, machine) {
  const { id, name, state, tone, address } = machine;
  return {
    id,
    name,
    state,
    stateTone: tone,
    operation: null,
    previousError: null,
    system: 'Debian 13',
    vcpu: 2,
    memory: '4 GiB',
    disks: ['40 GiB'],
    interfaces: [`public: ${address}`],
    cluster: null,
    node: admin ? 'node-1' : null,
    owner: admin ? 'acme' : null,
    cpuLevel: 'x86-64-v2',
    firmware: 'uefi',
    restartNeeded: false,
    protected: false,
    createdAt: '2026-12-30T10:00:00Z',
  };
}

async function powerButtons(role, lang, size) {
  const admin = role === 'admin';
  const name = (state) => `${role}-${lang}-${state}-${size.width}`;
  const { context, page } = await signedIn(`${role}-${lang}`, size);
  const answer = (func, data) =>
    page.route(`**/api/v1/call/${func}`, (route) =>
      route.fulfill({ json: { ok: true, data: data(route), meta: { requestId: 'stand' } } }),
    );
  await answer('vm.machine.list', () => ({
    data: MACHINES.map((machine) => rowOf(admin, machine)),
    total: MACHINES.length,
  }));
  await answer('vm.machine.get', (route) =>
    cardOf(
      admin,
      MACHINES.find(({ id }) => id === route.request().postDataJSON().id),
    ),
  );
  const visibleActions = () =>
    page
      .locator('[data-action]')
      .evaluateAll((elements) =>
        elements
          .filter((element) => element.getClientRects().length > 0)
          .map((element) => `${element.dataset.action}${element.disabled ? '(off)' : ''}`),
      );
  const listed = async () => {
    await page.goto('/f/vm.machine.list');
    await page.getByText('db-01').first().waitFor();
  };

  await listed();
  await shoot(page, name('list-machines'));
  for (const [index, machine] of MACHINES.entries()) {
    await listed();
    await page
      .getByRole('checkbox')
      .nth(index + 1)
      .check({ force: true });
    await shoot(page, name(`list-${machine.state}`));
    console.log(`${name(`list-${machine.state}`)} actions ${(await visibleActions()).join(' ')}`);
  }
  for (const machine of MACHINES) {
    await listed();
    await page.getByRole('link', { name: machine.name }).first().click();
    await page.locator('[data-action]').first().waitFor();
    await shoot(page, name(`card-${machine.state}`));
    console.log(`${name(`card-${machine.state}`)} actions ${(await visibleActions()).join(' ')}`);
  }
  await context.close();
}

for (const role of ['admin', 'client']) {
  for (const lang of ['ru', 'en']) {
    for (const size of SIZES) {
      try {
        await screens(role, lang, size);
      } catch (error) {
        broken.push(`${role} ${lang} ${size.width}: ${error.message}`);
      }
    }
    for (const size of POWER_SIZES) {
      try {
        await powerButtons(role, lang, size);
      } catch (error) {
        broken.push(`${role} ${lang} ${size.width} power: ${error.message}`);
      }
    }
  }
}
await browser.close();

if (broken.length > 0) {
  console.error(broken.join('\n'));
  process.exit(1);
}

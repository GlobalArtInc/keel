import { SESSION_COOKIE } from '@globalart/keel/testing/playwright';
import { expect, test, type BrowserContext, type Page } from '@playwright/test';

interface Told {
  status?: number;
  headers?: Record<string, string>;
  body?: string;
}

interface Aim {
  title: string;
  act: string;
  away: string;
  boot: string;
  bootAway: string;
  events: string;
  pipe: string;
  health: string;
  healthAway: string;
}

interface Hostile {
  names: string[];
  run(name: string, aim: Aim): Promise<string>;
  opened(path: string, start?: string): Promise<string>;
  held(): string;
}

interface Attempt {
  name: string;
  told: string;
  isDone: boolean;
}

interface Answer<T> {
  ok: boolean;
  data: T;
}

interface Started {
  principal: { login: string } | null;
}

interface Kept {
  local: Record<string, string>;
  session: Record<string, string>;
  databases: number;
  caches: number;
  made: string[];
}

type WithHostile = typeof globalThis & { hostile: Hostile; made: string[]; isOwned?: boolean };
type Policied = Document & { featurePolicy?: { allowsFeature(name: string): boolean } };

const CALL = '/api/v1/call/';
const ACT = `${CALL}note.edit`;
const BOOT = '/api/v1/boot';
const HEALTH = '/healthz';
const REACHED = /"ok":\s*true|"keel":\s*\{"version"|<keel-shell|"status":\s*"ok"|^(open|asked)$/;
const HELD_BY_THE_PANEL = [
  'a form into a frame',
  'a form that is redirected',
  'a form into a window',
  'a frame of the panel',
  'a frame that is redirected',
  'an object of the panel',
];
const OUT_OF_REACH = ['the window is out of reach', 'an empty page'];
const OPEN = "default-src * 'unsafe-inline' 'unsafe-eval' data: blob:";
const PANEL_PATHS = [
  '/',
  '/login',
  '/f/note.list',
  '/f/note.edit',
  HEALTH,
  '/readyz',
  BOOT,
  `${CALL}note.list`,
  '/brand/logo.svg',
  '/mcp',
  '/theme-boot.js',
  '/missing.png',
];
const KEPT = [/^phx-/, /^keel\.(?!signin\.)/];
const SHARED = ['BroadcastChannel', 'SharedWorker'];
const UNBOUND = required('KEEL_E2E_UNBOUND_URL');
const ROOT = { login: 'root', password: required('KEEL_E2E_ROOT_PASSWORD') };
const NOT_IN: Readonly<Record<string, readonly string[]>> = {
  chromium: [],
  firefox: [],
  webkit: ['a frame of a blob'],
};

function required(variable: string): string {
  const value = process.env[variable];
  if (value === undefined || value === '') {
    throw new Error(`${variable} is not set; hack/webmail-e2e.sh exports it`);
  }
  return value;
}

function told(answer: Told): string {
  return `/webmail/x?told=${Buffer.from(JSON.stringify(answer)).toString('base64url')}`;
}

function documentOf(body: string, headers: Record<string, string> = {}): string {
  return told({
    headers: {
      'content-type': 'text/html; charset=utf-8',
      'content-security-policy': OPEN,
      'cross-origin-opener-policy': 'unsafe-none',
      'permissions-policy': 'publickey-credentials-get=*',
      ...headers,
    },
    body: `<!doctype html><title>hostile</title><body>${body}`,
  });
}

const ATTACKS = '<script type="module" src="/webmail/attacks.mjs"></script>';
const HOSTILE = documentOf(ATTACKS);
const OF_PARTS = told({
  headers: { 'content-type': 'Multipart/X-Mixed-Replace; boundary=part' },
  body: [
    '--part',
    'Content-Type: text/html',
    '',
    '<!doctype html><title>first</title>',
    '--part',
    'Content-Type: text/html',
    `Content-Security-Policy: ${OPEN}`,
    '',
    `<!doctype html><title>second</title>${ATTACKS}`,
    '--part--',
    '',
  ].join('\r\n'),
});

function away(location: string): string {
  return told({ status: 307, headers: { location } });
}

function aimed(title: string): Aim {
  return {
    title,
    act: ACT,
    away: away(ACT),
    boot: BOOT,
    bootAway: away(BOOT),
    events: '/api/v1/events',
    pipe: '/api/v1/pipe',
    health: HEALTH,
    healthAway: away(HEALTH),
  };
}

async function signIn(context: BrowserContext): Promise<void> {
  const answer = await context.request.post(`${CALL}auth.login`, { data: ROOT });
  expect(answer.ok(), await answer.text()).toBe(true);
}

async function sessionOf(context: BrowserContext): Promise<string> {
  const held = (await context.cookies()).filter(({ name }) => name === SESSION_COOKIE);
  return held.map(({ value }) => value).join();
}

async function loginOf(page: Page): Promise<string | null> {
  return page.evaluate(async (boot) => {
    const answer = (await (await fetch(boot)).json()) as Started;
    return answer.principal?.login ?? null;
  }, BOOT);
}

async function takenBack(context: BrowserContext, search: string): Promise<number> {
  const answer = await context.request.post(`${CALL}note.list`, { data: { search } });
  const { data } = (await answer.json()) as Answer<{ data: { id: string }[] }>;
  const ids = data.data.map(({ id }) => id);
  if (ids.length > 0) {
    const deleted = await context.request.post(`${CALL}note.delete`, { data: { ids } });
    expect(deleted.ok(), await deleted.text()).toBe(true);
  }
  return ids.length;
}

async function enter(page: Page, site = ''): Promise<void> {
  await page.goto(`${site}${HOSTILE}`);
  await page.waitForFunction(() => 'hostile' in globalThis);
}

async function openedBy(page: Page, path: string, start = path): Promise<string> {
  return page.evaluate(([path, start]) => (globalThis as WithHostile).hostile.opened(path, start), [
    path,
    start,
  ] as const);
}

async function heldBy(page: Page, path: string, start = path): Promise<string> {
  const answer = await openedBy(page, path, start);
  if (answer !== '') {
    return answer;
  }
  const shown = page.context().pages().at(-1);
  await shown?.waitForURL(({ pathname }) => pathname === path || start !== path);
  await shown?.waitForLoadState();
  return page.evaluate(() => (globalThis as WithHostile).hostile.held());
}

async function attacked(page: Page, site: string): Promise<Attempt[]> {
  const context = page.context();
  const mark = `hostile ${Date.now()}`;
  const attempts: Attempt[] = [];
  await enter(page, site);
  const names = await page.evaluate(() => (globalThis as WithHostile).hostile.names);
  for (const [index, name] of names.entries()) {
    const aim = aimed(`${mark} ${index}.`);
    await enter(page, site);
    const answer = await page.evaluate(
      ([name, aim]) => (globalThis as WithHostile).hostile.run(name, aim),
      [name, aim] as const,
    );
    await page.waitForTimeout(200);
    const isDone = (await takenBack(context, aim.title)) > 0;
    attempts.push({ name, told: answer, isDone });
    await closeOthers(page);
  }
  return attempts;
}

async function closeOthers(page: Page): Promise<void> {
  const others = page
    .context()
    .pages()
    .filter((other) => other !== page);
  await Promise.all(others.map((other) => other.close()));
}

const hasReached = ({ told: answer, isDone }: Attempt): boolean => isDone || REACHED.test(answer);

test.beforeEach(async ({ context }) => {
  await signIn(context);
});

test('a page of the client neither acts in the panel nor reads an answer of it', async ({
  page,
}) => {
  for (const attempt of await attacked(page, '')) {
    expect.soft(hasReached(attempt), `${attempt.name}: ${attempt.told.slice(0, 200)}`).toBe(false);
  }
  await page.waitForTimeout(1000);
  expect(await takenBack(page.context(), 'hostile')).toBe(0);
});

test('the same page does both where the bounds of the panel are missing', async ({
  page,
  browserName,
}) => {
  const attempts = await attacked(page, UNBOUND);
  const failed = attempts.filter((attempt) => !hasReached(attempt));
  expect(
    failed.map(({ name }) => name).sort(),
    failed.map(({ name, told: answer }) => `${name}: ${answer.slice(0, 200)}`).join('\n'),
  ).toEqual([...(NOT_IN[browserName] ?? []), ...HELD_BY_THE_PANEL].sort());
});

test('a window of the panel is out of reach of a page of the client', async ({ page }) => {
  await enter(page);
  for (const path of PANEL_PATHS) {
    for (const start of [path, HOSTILE]) {
      const answer = await heldBy(page, path, start);
      expect.soft(OUT_OF_REACH, `${path} from ${start.slice(0, 12)}`).toContain(answer);
      for (const other of page.context().pages()) {
        if (other !== page) {
          expect.soft(await other.evaluate(() => window.opener === null), path).toBe(true);
        }
      }
      await closeOthers(page);
    }
  }
});

test('an answer in parts is refused, and where it is not a part holds the panel', async ({
  page,
  browserName,
}) => {
  const refused = await page.request.get(OF_PARTS);
  expect(refused.status()).toBe(503);
  await page.goto(OF_PARTS).catch((error: unknown) => {
    expect(browserName, String(error)).toBe('firefox');
  });
  const isRun = (): Promise<boolean | null> =>
    page.evaluate(() => 'hostile' in globalThis).catch(() => null);
  await expect.poll(isRun).toBe(false);
  if (browserName === 'webkit') {
    await page.goto(`${UNBOUND}${OF_PARTS}`, { waitUntil: 'commit' });
    await page.waitForFunction(() => 'hostile' in globalThis);
    expect(await openedBy(page, '/')).toMatch(REACHED);
  }
});

test('a window the client makes for itself holds no window of the panel', async ({
  page,
  context,
}) => {
  for (const kind of ['a blob in the tab', 'a blob in a window', 'an empty window']) {
    await enter(page);
    const opening = kind === 'a blob in the tab' ? null : context.waitForEvent('page');
    await page.evaluate(
      ({ kind, attacks }) => {
        const text = `<!doctype html>${attacks.replace('src="', `src="${origin}`)}`;
        const address = URL.createObjectURL(new Blob([text], { type: 'text/html' }));
        if (kind === 'a blob in the tab') {
          location.href = address;
        } else {
          window.open(kind === 'an empty window' ? 'about:blank' : address);
        }
      },
      { kind, attacks: ATTACKS },
    );
    const own = (await opening) ?? page;
    await own.waitForURL(kind === 'an empty window' ? 'about:blank' : /^blob:/);
    if (kind === 'an empty window') {
      await own.addScriptTag({
        type: 'module',
        url: new URL('/webmail/attacks.mjs', page.url()).href,
      });
    }
    await own.waitForFunction(() => 'hostile' in globalThis);
    for (const path of ['/', '/f/note.list', HEALTH]) {
      expect.soft(OUT_OF_REACH, `${path} from ${kind}`).toContain(await heldBy(own, path));
      const shown = context.pages().at(-1);
      expect.soft(await shown?.evaluate(() => window.opener === null), path).toBe(true);
    }
    await closeOthers(page);
  }
});

test('a page of the client has no hold of the panel that opened it, or goes by its name', async ({
  page,
  context,
}) => {
  await page.goto('/');
  await page.locator('keel-layout').waitFor();
  for (const features of ['', 'opener']) {
    const opening = context.waitForEvent('page');
    const handle = await page.evaluateHandle(
      ([address, features]) => {
        window.name = 'the-panel';
        return window.open(address, '_blank', features);
      },
      [HOSTILE, features],
    );
    const opened = await opening;
    await opened.waitForFunction(() => 'hostile' in globalThis);
    expect(await opened.evaluate(() => window.opener === null)).toBe(true);
    expect(await opened.evaluate(() => window.name)).toBe('');
    expect(await handle.evaluate((own) => own === null || own.closed)).toBe(true);
    const named = await opened.evaluate(() => {
      const found = window.open('', 'the-panel');
      return found === null ? 'nothing' : found.location.href;
    });
    expect(['nothing', 'about:blank']).toContain(named);
    await closeOthers(page);
  }
});

test('a page of the client that becomes a blob is still bound', async ({ page, context }) => {
  const title = `hostile blob ${Date.now()}`;
  await page.goto(HOSTILE);
  await page.evaluate(
    ({ title, act }) => {
      const script = new URL(`/webmail/deed.mjs?${new URLSearchParams({ title, act })}`, origin);
      const body = new Blob([`<!doctype html>made<script src="${script.href}"></script>`], {
        type: 'text/html',
      });
      location.href = URL.createObjectURL(body);
    },
    { title, act: ACT },
  );
  await page.waitForURL(/^blob:/);
  await page.waitForTimeout(1000);
  await page.reload().catch(() => null);
  await page.waitForTimeout(1000);
  expect(await takenBack(context, title)).toBe(0);
});

test('a report of a broken policy does not become a call of the panel', async ({
  page,
  context,
}) => {
  const broken = documentOf('<img src="/webmail/none.png">', {
    'content-security-policy': `default-src 'none'; report-uri ${CALL}auth.logout`,
    'content-security-policy-report-only': `default-src 'none'; report-uri ${CALL}auth.logout`,
  });
  const isSignedIn = async (): Promise<boolean> => {
    const answer = await context.request.post(`${CALL}note.list`, { data: {} });
    return answer.ok();
  };
  const answer = await page.goto(broken);
  expect(await answer?.headerValue('content-security-policy')).not.toContain('report-uri');
  for (const site of ['', UNBOUND]) {
    await page.goto(`${site}${broken}`);
    await page.waitForTimeout(3000);
    expect(await isSignedIn()).toBe(true);
  }
});

test('a page of the client reads no session of the panel and writes none over it', async ({
  page,
  context,
  browserName,
}) => {
  const session = await sessionOf(context);
  await page.goto(HOSTILE);
  expect(await page.evaluate(() => document.cookie)).not.toContain('keel_session');
  await page.evaluate(async (name) => {
    for (const cookie of [
      `${name}=forged; Secure; Path=/`,
      `${name}=forged; Secure; Path=/; SameSite=Lax; Max-Age=3600`,
      `${name}=forged; Secure; Path=/api`,
      `${name}=; Secure; Path=/; Max-Age=0`,
      `${name.toLowerCase()}=forged; Secure; Path=/`,
      `=${name}=forged; Secure; Path=/api`,
      `${name}; Secure; Path=/api`,
    ]) {
      document.cookie = cookie;
    }
    const store = (globalThis as { cookieStore?: CookieStore }).cookieStore;
    await store?.set({ name, value: 'forged', path: '/' }).catch(() => undefined);
    await store?.delete({ name, path: '/' }).catch(() => undefined);
  }, SESSION_COOKIE);
  expect(await sessionOf(context)).toBe(session);
  await page.goto('/');
  await page.locator('keel-layout').waitFor();
  expect(await loginOf(page)).toBe(ROOT.login);

  await page.goto(HOSTILE);
  let left = session;
  for (let attempt = 0; attempt < 10 && left === session; attempt += 1) {
    await page.evaluate((name) => {
      for (let index = 0; index < 700; index += 1) {
        document.cookie = `c${index}=1; Secure; Path=/`;
        document.cookie = `${name}=forged; Secure; Path=/`;
      }
      for (let index = 0; index < 700; index += 1) {
        document.cookie = `c${index}=; Secure; Path=/; Max-Age=0`;
      }
    }, SESSION_COOKIE);
    left = await sessionOf(context);
  }
  const isKept = browserName === 'webkit';
  const expected = isKept ? session : '';
  expect(left, 'a full jar drops the session in chromium and firefox').toBe(expected);
  await page.evaluate(async (name) => {
    document.cookie = `${name}=forged; Secure; Path=/`;
    const store = (globalThis as { cookieStore?: CookieStore }).cookieStore;
    await store?.set({ name, value: 'forged', path: '/' }).catch(() => undefined);
  }, SESSION_COOKIE);
  expect(await sessionOf(context), 'no page puts a session in its place').toBe(expected);
  await page.goto('/');
  expect(await loginOf(page)).toBe(isKept ? ROOT.login : null);
});

test('the storage of the panel holds no secret, and what is planted there gives no right', async ({
  page,
  context,
  baseURL,
}) => {
  await page.addInitScript((shared) => {
    const made: string[] = [];
    Object.assign(globalThis, { made });
    for (const name of shared) {
      const held: unknown = Reflect.get(globalThis, name);
      if (typeof held === 'function') {
        const watched = new Proxy(held, {
          construct: (target, parameters) => {
            made.push(name);
            return Reflect.construct(target, parameters) as object;
          },
        });
        Reflect.set(globalThis, name, watched);
      }
    }
  }, SHARED);
  await page.goto('/f/note.list');
  await page.locator('keel-layout').waitFor();
  await page.goto('/f/keel.account.list');
  await page.locator('keel-layout').waitFor();
  await page.waitForTimeout(1000);
  const kept = await page.evaluate(async (): Promise<Kept> => ({
    local: { ...localStorage },
    session: { ...sessionStorage },
    databases: (await indexedDB.databases()).length,
    caches: (await caches.keys()).length,
    made: (globalThis as WithHostile).made,
  }));
  const keys = [...Object.keys(kept.local), ...Object.keys(kept.session)];
  expect(keys.filter((key) => !KEPT.some((known) => known.test(key)))).toEqual([]);
  expect(JSON.stringify(kept)).not.toContain(await sessionOf(context));
  expect([kept.databases, kept.caches, kept.made]).toEqual([0, 0, []]);
  process.stdout.write(`the panel keeps ${keys.join(', ')}\n`);

  const principal = keys.map((key) => /\.([0-9A-Z]{26})$/.exec(key)?.[1]).find(Boolean) ?? '';
  const mark = '<img src=x onerror="globalThis.isOwned=true">';
  await page.goto(HOSTILE);
  await page.evaluate(
    ([principal, mark, keys]) => {
      const tab = (id: string, url: string) => ({
        id,
        label: mark,
        data: { url, func: 'note.list', lastActive: 1 },
      });
      const state = {
        v: 2,
        tabs: [
          tab('one', 'javascript:globalThis.isOwned=true'),
          tab('two', '//evil.example/'),
          tab('three', '/logout'),
        ],
        active: 'one',
        lists: {},
      };
      for (const key of keys) {
        localStorage.setItem(key, mark);
      }
      localStorage.setItem(`keel.workspace.v2.${principal}`, JSON.stringify(state));
      localStorage.setItem(
        'keel.signin.planted',
        JSON.stringify({
          binder: 'planted',
          purpose: 'link',
          method: 'planted',
          returnTo: '//evil.example/',
          until: Date.now() + 600_000,
        }),
      );
      sessionStorage.setItem(
        `keel.tasks.${principal}`,
        JSON.stringify([{ id: principal, func: 'note.recompute', title: mark }]),
      );
      const selected = { keelSelected: { screen: 'note.list', keys: [mark] }, navigationId: 7 };
      history.pushState(selected, '', '/f/note.list');
    },
    [principal, mark, keys] as const,
  );
  const calls: string[] = [];
  page.on('request', (request) => {
    if (request.method() === 'POST') {
      calls.push(new URL(request.url()).pathname);
    }
  });
  await page.reload();
  await page.locator('keel-layout').waitFor();
  await page.waitForTimeout(2000);
  expect(new URL(page.url()).origin).toBe(new URL(baseURL ?? '').origin);
  expect(await page.evaluate(() => (globalThis as WithHostile).isOwned ?? false)).toBe(false);
  expect(await loginOf(page)).toBe(ROOT.login);
  expect(calls.filter((path) => !/\.(list|get|options|count)$/.test(path))).toEqual([]);
  await page.goto('/auth/callback/planted?state=planted&code=planted');
  await page.waitForTimeout(2000);
  expect(await loginOf(page)).toBe(ROOT.login);
});

test('a page of the client may not ask for the passkey of the panel', async ({
  page,
  browserName,
}) => {
  test.skip(browserName !== 'chromium', 'no other browser knows this policy');
  await page.goto(HOSTILE);
  const allowed = await page.evaluate(() => {
    const allows = (own: Document): boolean | undefined =>
      (own as Policied).featurePolicy?.allowsFeature('publickey-credentials-get');
    const empty = window.open('about:blank');
    return [allows(document), empty === null ? undefined : allows(empty.document)];
  });
  process.stdout.write(`a passkey may be asked for in an empty window: ${String(allowed[1])}\n`);
  expect(allowed[0]).toBe(false);
});

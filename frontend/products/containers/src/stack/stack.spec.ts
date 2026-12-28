import { resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { KeelClient, KeelEvents, KeelRestart } from '@globalart/keel/client';
import type { Envelope, Event as KeelEvent } from '@globalart/keel/meta';
import { KEEL_VIEW_CONTEXT, KeelNavigation, KeelTasks } from '@globalart/keel/renderer';
import { KeelMockClient, pageEnvelope, readDump } from '@globalart/keel/testing';
import {
  PhxConfirmService,
  PhxToastService,
  providePhoenixIcons,
  type PhxConfirmOptions,
} from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';
import { PUBLICATION_LIST, type PublicationRow } from '../container/container';
import {
  CHECK_DELAY_MS,
  SERVER_OPTIONS,
  STACK_APPLY,
  STACK_CHECK,
  STACK_DELETE,
  STACK_GET,
  STACK_PLAN,
  STACK_REMOVE,
  STACK_REMOVE_PREVIEW,
  STACK_SAVE,
  changeItems,
  draftOf,
  givenOf,
  looksSecret,
  type StackDetail,
} from './stack';
import { ContainersStackComponent } from './stack.component';
import {
  API_ADDRESS,
  CLEAN,
  FILE,
  MISSING,
  MOVED,
  OPENED,
  PLAN,
  REFUSED,
  REMOVE_PLAIN,
  REMOVE_PUBLISHED,
  SHOP,
  SHOP_WITH_ENV,
  WEB_ADDRESS,
} from './stack.fixtures';

const DUMP = resolve(__dirname, '../../../../../contracts/dump');
const TASK = { task: { id: 't1' }, operation: 'o1', name: 'shop', server: 'app-1' };
const SAVED = { id: SHOP.id, revision: 4, checked: CLEAN };

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-stack' } };
}

function failed(key: string): Envelope {
  return { ok: false, error: { code: 'conflict', key } };
}

async function settle(fixture: ComponentFixture<unknown>, wait = 0): Promise<void> {
  await jest.advanceTimersByTimeAsync(wait);
  for (let round = 0; round < 6; round++) {
    await jest.advanceTimersByTimeAsync(0);
    fixture.detectChanges();
  }
}

interface Options {
  answers?: Record<string, Envelope | Envelope[]>;
  params?: Record<string, unknown>;
  confirmed?: boolean;
  rows?: PublicationRow[];
}

async function render(options: Options = {}) {
  const { rows } = options;
  const listed = rows
    ? readDump(DUMP, 'admin').descriptors.filter((entry) => entry.name === PUBLICATION_LIST)
    : [];
  const client = new KeelMockClient({
    descriptors: listed,
    answers: {
      ...(rows && { [PUBLICATION_LIST]: pageEnvelope(rows) }),
      [STACK_GET]: ok(SHOP),
      [STACK_PLAN]: ok(PLAN),
      [STACK_CHECK]: ok(CLEAN),
      [STACK_SAVE]: ok(SAVED),
      [STACK_APPLY]: ok(TASK),
      [STACK_REMOVE_PREVIEW]: ok(REMOVE_PLAIN),
      ...options.answers,
    },
  });
  const events = new Subject<KeelEvent>();
  const follow = jest.fn(() => Promise.resolve(ok({})));
  const details = jest.fn();
  const navigation = {
    leave: jest.fn(),
    screen: jest.fn(),
    object: jest.fn(),
    url: () => '/f/containers.container.get',
  };
  TestBed.configureTestingModule({
    providers: [
      providePhoenixIcons(),
      provideRouter([]),
      { provide: KeelClient, useValue: client },
      { provide: KeelEvents, useValue: { dataInvalidate$: events } },
      { provide: KeelRestart, useValue: { expect: jest.fn() } },
      { provide: KeelTasks, useValue: { follow, open: details } },
      { provide: KeelNavigation, useValue: navigation },
      { provide: KEEL_VIEW_CONTEXT, useValue: { params: options.params ?? { id: SHOP.id } } },
    ],
  });
  const confirmed = options.confirmed ?? true;
  const open = jest
    .spyOn(TestBed.inject(PhxConfirmService), 'open')
    .mockReturnValue({ afterClosed: Promise.resolve({ confirmed }) } as never);
  const asked = (at: number) => open.mock.calls[at][0] as PhxConfirmOptions;
  jest.spyOn(TestBed.inject(PhxConfirmService), 'confirm').mockResolvedValue(confirmed);
  const fixture = TestBed.createComponent(ContainersStackComponent);
  await settle(fixture);
  const component = fixture.componentInstance;
  const element: HTMLElement = fixture.nativeElement;
  const find = <T extends HTMLElement = HTMLElement>(selector: string) =>
    element.querySelector<T>(selector);
  const press = async (selector: string) => {
    find(selector)?.click();
    await settle(fixture);
  };
  const type = async (text: string) => {
    component.form.file.setValue(text);
    await settle(fixture, CHECK_DELAY_MS);
  };
  const paramsOf = (func: string) => client.callsOf(func).map((call) => call.params);
  return {
    asked,
    client,
    component,
    details,
    element,
    events,
    find,
    fixture,
    follow,
    navigation,
    open,
    paramsOf,
    press,
    type,
  };
}

describe('what the screen of a stack sends', () => {
  it('keeps a stored secret and an unchanged file unsent, and asks a value to reveal', () => {
    const draft = draftOf(SHOP);
    expect(givenOf(draft, SHOP, false).given.variables[0]).toEqual({
      name: 'DB_PASSWORD',
      secret: true,
    });
    expect(givenOf(draft, SHOP, false).given.files).toEqual([
      { name: 'nginx.conf', secret: false },
    ]);
    draft.variables[0].secret = false;
    draft.files[0].content = 'worker_processes 2;\n';
    const sent = givenOf(draft, SHOP, false).given;
    expect(sent.variables[0]).toEqual({ name: 'DB_PASSWORD', secret: false });
    expect(sent.files[0].content).toBe('worker_processes 2;\n');
  });

  it('withholds a new value of a stored secret from a check but not from a save', () => {
    const draft = draftOf(SHOP);
    draft.variables[0].value = 'fresh';
    draft.variables.push({ name: 'PAYMENT_KEY', value: 'typed', secret: true });
    const check = givenOf(draft, SHOP, true);
    expect(check.given.variables[0]).toEqual({ name: 'DB_PASSWORD', secret: true });
    expect(check.given.variables[2].value).toBe('typed');
    expect(check.unchecked).toBe(true);
    expect(givenOf(draft, SHOP, false).given.variables[0].value).toBe('fresh');
  });

  it('takes a variable for a secret by the words of its name', () => {
    const secret = ['API_KEY', 'key', 'db_password', 'GithubToken', 'KEY_ID'];
    expect(secret.filter((name) => !looksSecret(name))).toEqual([]);
    expect(['KEYBOARD', 'MONKEY', 'PUBLIC_URL'].filter((name) => looksSecret(name))).toEqual([]);
  });

  it('words recreations, what stays and folder data', () => {
    const t = (key: string, params?: Record<string, unknown>) =>
      `${key.split('.screen.')[1]}${params ? ` ${Object.values(params).join(' ')}` : ''}`;
    const items = changeItems({ ...CLEAN, folders: [{ name: 'data', uid: 0, gid: 0 }] }, t, 'en');
    expect(items.map((item) => item.title)).toEqual([
      'item.container.recreate shop-web',
      'item.keep shop-api',
      'item.volumes_stay',
      'item.folder data 0',
    ]);
    expect(items[0].text).toBe('item.field.image nginx:1.29.2 → nginx:1.29.4');
    const hidden = changeItems(
      {
        ...CLEAN,
        changes: [
          {
            thing: 'container',
            action: 'recreate',
            name: 'shop-web',
            service: 'web',
            why: 'again',
            reasons: [
              { field: 'environment', name: 'KEY', was: 'a', now: 'b', hidden: true, line: null },
            ],
          },
        ],
      },
      t,
      'en',
    );
    expect(hidden[0].text).toBe('item.field.environment KEY. item.why.again');
  });
});

describe('the screen of a stack', () => {
  beforeEach(() => jest.useFakeTimers());

  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  it('checks 800 ms after the last edit and drops the answer to an older text', async () => {
    const { client, component, fixture, paramsOf } = await render();
    const held: Subject<Envelope>[] = [];
    const call = client.call.bind(client);
    jest.spyOn(client, 'call').mockImplementation(((func: string, params: unknown) => {
      if (func !== STACK_CHECK) {
        return call(func, params);
      }
      client.calls.push({ func, params, options: {} });
      const answer = new Subject<Envelope>();
      held.push(answer);
      return answer;
    }) as never);

    component.form.file.setValue('one');
    await settle(fixture, CHECK_DELAY_MS - 100);
    expect(paramsOf(STACK_CHECK)).toEqual([]);
    await settle(fixture, 100);
    component.form.file.setValue('two');
    await settle(fixture, CHECK_DELAY_MS);
    expect(held).toHaveLength(2);

    held[1].next(ok(CLEAN));
    held[1].complete();
    held[0].next(ok(REFUSED));
    held[0].complete();
    await settle(fixture);
    expect(component.result()?.checked).toEqual(CLEAN);
  });

  it('never puts a new value of a stored secret into a check', async () => {
    const { component, fixture, paramsOf, element } = await render();
    component.form.variables()[0].value.setValue('fresh');
    await settle(fixture, CHECK_DELAY_MS);
    expect(JSON.stringify(paramsOf(STACK_CHECK))).not.toContain('fresh');
    expect(element.querySelector('.checked')?.textContent).toContain('check.on_save');
  });

  it('adds a missing variable and moves the cursor to its value', async () => {
    const { component, find, press } = await render({
      answers: { [STACK_PLAN]: ok({ ...PLAN, plan: null, checked: MISSING }) },
    });
    await press('.add-missing');
    expect(component.form.variables().at(-1)?.name.value).toBe('PAYMENT_KEY');
    expect(component.form.variables().at(-1)?.secret()).toBe(true);
    expect(document.activeElement).toBe(find('.row:last-of-type .value input'));
  });

  it('shows refusals with their line, holds apply back and still saves the draft', async () => {
    const [first, inFile] = REFUSED.refusals;
    const refusals = [first, { ...first, line: 6 }, inFile];
    const { client, element, find, press, type } = await render({
      answers: { [STACK_CHECK]: ok({ ...REFUSED, refusals }) },
    });
    await type(`${FILE}    build: .\n`);
    expect(find('.refusal')?.textContent).toContain('screen.refusal.line');
    expect(element.querySelectorAll('.refusal li')).toHaveLength(3);
    expect(element.querySelectorAll('.refusal li .goto')).toHaveLength(2);
    expect(element.querySelectorAll('.refusal li')[2].querySelector('.goto')).toBeNull();
    expect(find('.goto')?.textContent).toContain('screen.refusal.go');
    expect(element.textContent).toContain('screen.changes.refused');
    expect(find<HTMLButtonElement>('.apply')?.disabled).toBe(true);
    await press('.save');
    expect(client.callsOf(STACK_SAVE)).toHaveLength(1);
    expect(client.callsOf(STACK_APPLY)).toEqual([]);
  });

  it('opens the file of variables with a mistake and puts the cursor on its line', async () => {
    const checked = { ...REFUSED, refusals: REFUSED.refusals.slice(1) };
    const { find, press } = await render({
      answers: {
        [STACK_GET]: ok(SHOP_WITH_ENV),
        [STACK_PLAN]: ok({ ...PLAN, plan: null, checked }),
      },
    });
    expect(find('.editor')).toBeNull();
    await press('.refusal .goto');
    const field = find<HTMLTextAreaElement>('.editor .content textarea');
    expect(document.activeElement).toBe(field);
    expect(field?.selectionStart).toBe('APP_MODE=production\n'.length);
  });

  it('applies with the revision and plan of the last plan and lists its changes', async () => {
    const { asked, paramsOf, press, follow } = await render();
    await press('.apply');
    expect(asked(0).items).toEqual([
      expect.stringContaining('item.container.recreate'),
      expect.stringContaining('item.keep'),
      expect.stringContaining('item.volumes_stay'),
    ]);
    expect(paramsOf(STACK_APPLY)).toEqual([{ id: SHOP.id, revision: 3, plan: 'plan-one' }]);
    expect(paramsOf(STACK_SAVE)).toEqual([]);
    expect(follow).toHaveBeenCalledWith(TASK, expect.objectContaining({ func: STACK_APPLY }));
  });

  it('saves a changed text before the plan', async () => {
    const { client, press, type } = await render({
      answers: {
        [STACK_GET]: [ok(SHOP), ok({ ...SHOP, revision: 4, file: 'services: {}\n' })],
        [STACK_PLAN]: ok({ ...PLAN, revision: 4 }),
      },
    });
    await type('services: {}\n');
    client.calls.length = 0;
    await press('.apply');
    const order = client.calls.map((call) => call.func).filter((func) => func !== STACK_GET);
    expect(order.slice(0, 3)).toEqual([STACK_SAVE, STACK_PLAN, STACK_APPLY]);
    expect(client.callsOf(STACK_SAVE)[0].params).toEqual(
      expect.objectContaining({ stack: SHOP.id, revision: 3 }),
    );
  });

  it('asks for the plan again when the server changed and confirms the new one', async () => {
    const { asked, open, paramsOf, press } = await render({
      answers: {
        [STACK_PLAN]: [ok(PLAN), ok(PLAN), ok({ ...PLAN, plan: 'plan-two' })],
        [STACK_APPLY]: [failed('containers.stack.error.plan_changed'), ok(TASK)],
      },
    });
    await press('.apply');
    expect(open).toHaveBeenCalledTimes(2);
    expect(asked(1).banner).toContain('screen.apply.moved');
    expect(paramsOf(STACK_APPLY).at(-1)).toEqual({ id: SHOP.id, revision: 3, plan: 'plan-two' });
  });

  it('asks nothing and applies nothing once the screen is no longer shown', async () => {
    const { element, open, paramsOf, press } = await render();
    element.remove();
    await press('.apply');
    expect(open).not.toHaveBeenCalled();
    expect(paramsOf(STACK_APPLY)).toEqual([]);
  });

  it('applies what is only unrecorded without asking', async () => {
    const checked = { ...CLEAN, changes: [], unrecorded: true };
    const { open, paramsOf, find, press, follow } = await render({
      answers: { [STACK_PLAN]: ok({ ...PLAN, checked }) },
    });
    expect(find('.apply')?.textContent).toContain('screen.apply.button');
    await press('.apply');
    expect(open).not.toHaveBeenCalled();
    expect(paramsOf(STACK_APPLY)).toEqual([{ id: SHOP.id, revision: 3, plan: 'plan-one' }]);
    expect(follow).toHaveBeenCalledWith(TASK, expect.anything());
  });

  it('says there is nothing to apply when the server says so', async () => {
    const checked = { ...CLEAN, changes: [], unrecorded: true };
    const { press, follow } = await render({
      answers: {
        [STACK_PLAN]: ok({ ...PLAN, checked }),
        [STACK_APPLY]: failed('containers.stack.error.nothing_to_do'),
      },
    });
    const success = jest.spyOn(TestBed.inject(PhxToastService), 'success');
    await press('.apply');
    expect(success).toHaveBeenCalledWith(expect.stringContaining('screen.apply.nothing'));
    expect(follow).not.toHaveBeenCalled();
  });

  it('holds actions while an operation runs and leaves the typed text alone', async () => {
    const running = { ...SHOP, operation: { task: 't1', function: STACK_APPLY } };
    const { component, events, find, fixture, type } = await render({
      answers: { [STACK_GET]: [ok(running), ok(SHOP)] },
    });
    expect(find('.status')?.textContent).toContain('screen.working');
    expect(find<HTMLButtonElement>('.apply')?.disabled).toBe(true);
    expect(find<HTMLButtonElement>('.stop')?.disabled).toBe(true);
    await type('mine');
    expect(find<HTMLButtonElement>('.save')?.disabled).toBe(false);

    events.next({ type: 'containers.stack.applied' } as KeelEvent);
    await settle(fixture, 2000);
    expect(component.detail()?.operation).toBeNull();
    expect(component.form.file.value).toBe('mine');
  });

  it('opens the task of a running operation in the drawer without following it', async () => {
    const running = { ...SHOP, operation: { task: 't1', function: STACK_APPLY } };
    const { details, follow, press } = await render({ answers: { [STACK_GET]: ok(running) } });
    await press('.progress');
    expect(details).toHaveBeenCalledWith('t1');
    expect(follow).not.toHaveBeenCalled();
  });

  it('shows the words of a failure beside what is still to change', async () => {
    const error = 'shop-api did not start. No container changed';
    const broken: StackDetail = { ...SHOP, state: 'error', error };
    const { find } = await render({ answers: { [STACK_GET]: ok(broken) } });
    expect(find('.failed')?.textContent).toContain(error);
    expect(find('.apply')?.textContent).toContain('screen.apply.one');
  });

  it('removes an applied stack only with its name typed and leaves before the task ends', async () => {
    const { asked, open, paramsOf, press, follow, navigation } = await render({
      answers: { [STACK_REMOVE]: ok(TASK) },
    });
    follow.mockReturnValue(new Promise<Envelope>(() => undefined));
    await press('.buttons .remove');
    expect(open).not.toHaveBeenCalledWith(expect.objectContaining({ banner: expect.anything() }));
    expect(asked(0).input?.expected).toBe('shop');
    expect(asked(0).items).toHaveLength(4);
    expect(paramsOf(STACK_REMOVE)).toEqual([{ id: SHOP.id }]);
    expect(follow).toHaveBeenCalledWith(TASK, expect.objectContaining({ func: STACK_REMOVE }));
    expect(navigation.leave).toHaveBeenCalled();
  });

  it('removes a published stack together with its websites', async () => {
    const { open, paramsOf, press } = await render({
      answers: { [STACK_REMOVE_PREVIEW]: ok(REMOVE_PUBLISHED), [STACK_REMOVE]: ok(TASK) },
    });
    await press('.buttons .remove');
    expect(paramsOf(STACK_REMOVE_PREVIEW)).toEqual([{ id: SHOP.id }]);
    expect(open).toHaveBeenCalledWith(
      expect.objectContaining({
        banner: expect.stringContaining('admin.example.com, shop.example.com'),
        bannerStatus: 'warning',
      }),
    );
    expect(paramsOf(STACK_REMOVE)).toEqual([{ id: SHOP.id, unpublish: true }]);
  });

  it('opens no confirmation of a removal when its preview fails', async () => {
    const { open, paramsOf, press } = await render({
      answers: { [STACK_REMOVE_PREVIEW]: failed('keel.error.unavailable') },
    });
    const danger = jest.spyOn(TestBed.inject(PhxToastService), 'danger');
    await press('.buttons .remove');
    expect(danger).toHaveBeenCalledWith('keel.error.unavailable', expect.anything());
    expect(open).not.toHaveBeenCalled();
    expect(paramsOf(STACK_REMOVE)).toEqual([]);
  });

  it('lists the domains of the services and says which website follows a new port', async () => {
    const { element, find, open, paramsOf, press } = await render({
      rows: [API_ADDRESS, WEB_ADDRESS],
      answers: { [STACK_PLAN]: ok({ ...PLAN, checked: MOVED }) },
    });
    expect(paramsOf(PUBLICATION_LIST)).toEqual([
      { page: 1, pageSize: 200, scope: { server: 'S1', project: 'shop' } },
    ]);
    const web = find('.addresses tr[data-row="C2:80/tcp"]');
    expect(web?.textContent).toContain('web');
    expect(web?.textContent).toContain('80/tcp');
    expect(web?.querySelector('a.domain')?.getAttribute('href')).toBe('https://shop.example.com');
    expect(web?.textContent).toContain('containers.container.view.address.certificateUntil');
    expect(find('.addresses tr[data-row="C1:8080/tcp"] .reach')?.textContent).toContain(
      'containers.container.view.address.server',
    );
    expect(element.textContent).toContain('screen.item.website.follows');
    await press('.apply');
    expect(open).toHaveBeenCalledWith(
      expect.objectContaining({
        items: [
          expect.stringContaining('item.container.recreate'),
          expect.stringContaining('item.website.follows'),
          expect.stringContaining('item.keep'),
          expect.stringContaining('item.volumes_stay'),
        ],
      }),
    );
  });

  it('warns of a port that opens to the internet and agrees to it when applying', async () => {
    const { asked, paramsOf, press } = await render({
      answers: { [STACK_PLAN]: ok({ ...PLAN, checked: OPENED }) },
    });
    await press('.apply');
    expect(asked(0).items).toEqual([
      expect.stringContaining('item.container.recreate'),
      expect.stringContaining('item.open.title'),
      expect.stringContaining('item.keep'),
      expect.stringContaining('item.volumes_stay'),
    ]);
    expect(asked(0).banner).toContain('screen.apply.opens');
    expect(asked(0).bannerStatus).toBe('warning');
    expect(paramsOf(STACK_APPLY)).toStrictEqual([
      { id: SHOP.id, revision: 3, plan: 'plan-one', open: true },
    ]);
  });

  it('asks again when a changed plan opens a port and agrees only after that', async () => {
    const opening = { ...PLAN, plan: 'plan-two', checked: OPENED };
    const { asked, paramsOf, press } = await render({
      answers: {
        [STACK_PLAN]: [ok(PLAN), ok(PLAN), ok(opening)],
        [STACK_APPLY]: [failed('containers.stack.error.plan_changed'), ok(TASK)],
      },
    });
    await press('.apply');
    expect(asked(0).banner).toBeUndefined();
    expect(asked(1).banner).toMatch(/screen\.apply\.moved.*screen\.apply\.opens/);
    expect(paramsOf(STACK_APPLY)).toStrictEqual([
      { id: SHOP.id, revision: 3, plan: 'plan-one' },
      { id: SHOP.id, revision: 3, plan: 'plan-two', open: true },
    ]);
  });

  it('agrees to no open port that was not shown', async () => {
    const checked = { ...OPENED, changes: [], unrecorded: true };
    const { open, paramsOf, press } = await render({
      answers: { [STACK_PLAN]: ok({ ...PLAN, checked }) },
    });
    await press('.apply');
    expect(open).not.toHaveBeenCalled();
    expect(paramsOf(STACK_APPLY)).toStrictEqual([{ id: SHOP.id, revision: 3, plan: 'plan-one' }]);
  });

  it('writes an opened address with IPv6 in brackets and marks UDP', () => {
    const opens = [{ ...OPENED.opens[0], address: '2001:db8::10', protocol: 'udp' }];
    const items = changeItems(
      { ...OPENED, changes: [], opens },
      (key, params) => `${key} ${params?.['address'] ?? ''}`,
      'en',
    );
    expect(items[0].title).toContain('[2001:db8::10]:8443/udp');
    expect(items[0].tone).toBe('warning');
  });

  it('marks a port of another address that a website may lead to as open to the panel', async () => {
    const far = { ...API_ADDRESS, address: '10.20.0.5:8000', forWebsites: true };
    const { find } = await render({ rows: [far] });
    const reach = find('.addresses .reach')?.textContent;
    expect(reach).toContain('10.20.0.5:8000');
    expect(reach).toContain('containers.container.view.address.panel');
  });

  it('writes both addresses of a website that moves to another one', () => {
    const website = { service: 'web', domain: 'shop.example.com', from: 8081, to: 8081 };
    const moved = { ...website, fromAddress: '10.20.0.5:8081', toAddress: '127.0.0.1:8081' };
    const [item] = changeItems(
      { ...CLEAN, changes: [], websites: [moved] },
      (key, params) => `${key} ${params?.['from'] ?? ''} ${params?.['to'] ?? ''}`,
      'en',
    );
    expect(item.text).toBe(
      'containers.stack.screen.item.website.moved 10.20.0.5:8081 127.0.0.1:8081',
    );
  });

  it('opens the form of a publication with the container and the port of the row', async () => {
    const { navigation, press } = await render({ rows: [API_ADDRESS] });
    await press('.addresses tr[data-row="C1:8080/tcp"] [data-action="publish"]');
    expect(navigation.screen).toHaveBeenCalledWith({
      screen: 'containers.publication.create',
      params: { container: 'C1', port: '8080/tcp' },
    });
  });

  it('names the container of a row that is no longer among the services', async () => {
    const changed: PublicationRow = {
      ...WEB_ADDRESS,
      id: 'C9:80/tcp',
      container: 'C9',
      containerName: 'shop-old',
    };
    const { find } = await render({ rows: [changed] });
    expect(find('.addresses tr[data-row="C9:80/tcp"] td')?.textContent).toContain('shop-old');
  });

  it('shows another address as it is and no card without rows', async () => {
    const outside = {
      ...API_ADDRESS,
      address: '203.0.113.10:8000',
      forWebsites: false,
      canPublish: false,
    };
    const shown = await render({ rows: [outside] });
    expect(shown.find('.addresses .reach')?.textContent?.trim()).toBe('203.0.113.10:8000');
    TestBed.resetTestingModule();
    const empty = await render({ rows: [] });
    expect(empty.find('.addresses')).toBeNull();
  });

  it('deletes a draft, and discards typed text back to the saved one', async () => {
    const draft: StackDetail = {
      ...SHOP,
      applied: false,
      appliedFile: null,
      canRemove: false,
      canDelete: true,
    };
    const { component, find, paramsOf, press, type } = await render({
      answers: { [STACK_GET]: ok(draft), [STACK_DELETE]: ok({ deleted: 1 }) },
    });
    expect(find('.mode')).toBeNull();
    await type('mine');
    await press('.discard');
    expect(component.form.file.value).toBe(FILE);
    await press('.buttons .delete');
    expect(paramsOf(STACK_DELETE)).toEqual([{ id: SHOP.id }]);
  });

  it('offers the changes view once the stack was applied', async () => {
    const { component, find, fixture } = await render();
    expect(find('.mode')).not.toBeNull();
    component.mode.set('changes');
    await settle(fixture);
    expect(find('keel-diff')).not.toBeNull();
    expect(find('phx-code-editor')).toBeNull();
  });

  it('opens the page of a new stack once, after the confirmation was answered', async () => {
    const { client, component, fixture, navigation, press } = await render({
      params: {},
      confirmed: false,
      answers: { [SERVER_OPTIONS]: ok({ data: [{ value: 'S1', label: 'app-1' }], more: false }) },
    });
    component.form.name.setValue('shop');
    await settle(fixture, CHECK_DELAY_MS);
    await press('.apply');
    expect(client.callsOf(STACK_SAVE)).toHaveLength(1);
    expect(client.callsOf(STACK_APPLY)).toEqual([]);
    expect(navigation.screen.mock.calls).toEqual([
      [{ screen: STACK_GET, params: { id: SHOP.id } }],
    ]);
  });

  it('says what a new stack cannot do yet and checks it once it has a server and a name', async () => {
    const { component, find, fixture, paramsOf } = await render({
      params: {},
      answers: { [SERVER_OPTIONS]: ok({ data: [{ value: 'S1', label: 'app-1' }], more: false }) },
    });
    expect(find('.new-hint')).not.toBeNull();
    expect(find('.checked')?.textContent?.trim()).toBe('');
    expect(find('.name')?.textContent).toContain('*');
    expect(paramsOf(STACK_CHECK)).toEqual([]);
    component.form.name.setValue('shop');
    await settle(fixture, CHECK_DELAY_MS);
    expect(paramsOf(STACK_CHECK)).toEqual([
      { server: 'S1', name: 'shop', file: '', variables: [], files: [] },
    ]);
  });
});

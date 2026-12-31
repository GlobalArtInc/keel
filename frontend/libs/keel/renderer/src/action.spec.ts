import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { ApplicationRef } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { Router, provideRouter, withComponentInputBinding } from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import { KeelBoot, KeelClient, KeelI18n, KeelRestart } from '@globalart/keel/client';
import type { Action, Boot, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KEEL_OPEN_EXTERNAL,
  KeelActionRunner,
  KeelScreenComponent,
  KeelTasks,
  bodyOf,
  isLocalPath,
  labelKeyOf,
  lacksScreenParams,
  routeAction,
  substitute,
  targetOf,
  type ActionOutcome,
  type Row,
} from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

const LIST = load<Descriptor>('descriptor-dns-zone-list.json');
const PRODUCTS = load<Descriptor>('descriptors/keel.product.list.json');
const ENABLE = load<Descriptor>('descriptors/keel.product.enable.json');
const ZONE_DELETE = load<Descriptor>('../dump/admin/functions/dns.zone.delete.json');
const PRIMARY_SYNC = load<Descriptor>('../dump/admin/functions/dns.primary.sync.json');
const BOOT = load<Boot>('boot.json');
const ZONES: Row[] = [
  { id: 'z1', name: 'a.org', records: 3, status: 'active' },
  { id: 'z2', name: 'b.org', records: 5, status: 'active' },
];

const MESSAGES = {
  keel: {
    action: {
      delete: 'Delete',
      retry: 'Retry',
      done: '{action} completed',
      too_many: '{chosen} chosen, at most {max} at once. Clear some of them.',
    },
    confirm: {
      one: 'Continue with {action}?',
      many: 'Continue with {action} for {count} items?',
      count: 'Type {count} to confirm',
      name: 'Type {name} to confirm',
    },
    error: {
      forbidden: 'You are not allowed to do this',
      request: '{message} (request {id})',
      target: 'The action answered no address to open',
      unavailable: 'Temporarily unavailable',
    },
    product: {
      action: { enable: 'Enable', disable: 'Disable' },
      confirm: { enable: 'Enable the product {id}? The service restarts to load its modules.' },
      state: { enabled: 'Enabled' },
      column: { id: 'Product', state: 'State' },
    },
  },
  dns: { zone: { action: { suspend: 'Suspend', open: 'Open in KeelDNS' } } },
};

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

function action(id: string): Action {
  const found = LIST.ui?.actions?.find((entry) => entry.id === id);
  if (found === undefined) {
    throw new Error(`no action ${id}`);
  }
  return found;
}

function ok(data: unknown): Envelope {
  return { ok: true, data, meta: { requestId: 'req-ok' } };
}

async function runner(client: KeelMockClient): Promise<KeelActionRunner> {
  TestBed.configureTestingModule({
    providers: [providePhoenixIcons(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  return TestBed.inject(KeelActionRunner);
}

function tick(): void {
  TestBed.inject(ApplicationRef).tick();
}

function dialogs(): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>('.cdk-overlay-container phx-confirm')];
}

function dialog(): HTMLElement {
  const open = dialogs();
  if (open.length !== 1) {
    throw new Error(`${open.length} confirm dialogs are open`);
  }
  return open[0];
}

function confirmButton(): HTMLButtonElement {
  const button = dialog().querySelector<HTMLButtonElement>('.buttons button');
  if (button === null) {
    throw new Error('no confirm button');
  }
  return button;
}

function cancelButton(): HTMLButtonElement {
  const button = dialog().querySelectorAll<HTMLButtonElement>('.buttons button')[1];
  if (button === undefined) {
    throw new Error('no cancel button');
  }
  return button;
}

function type(value: string): void {
  const input = dialog().querySelector<HTMLInputElement>('phx-input input');
  if (input === null) {
    throw new Error('no confirm input');
  }
  input.value = value;
  input.dispatchEvent(new Event('input'));
  tick();
}

async function settle(): Promise<void> {
  await new Promise((done) => setTimeout(done, 0));
}

describe('the label of an action', () => {
  it('is the key the action names, and the key of its id when it names none', () => {
    const second: Action = { id: 'install_2', role: 'button' };
    expect(labelKeyOf(LIST, second)).toBe('dns.zone.action.install_2');
    expect(labelKeyOf(LIST, { ...second, label: 'dns.zone.action.install' })).toBe(
      'dns.zone.action.install',
    );
  });
});

describe('the action runner', () => {
  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('a destructive confirm lists the items and requires the count', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      descriptors: [ZONE_DELETE],
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.delete': ok({ deleted: 2 }) },
    });
    const run = (await runner(client)).run({
      descriptor: LIST,
      action: action('delete'),
      rows: ZONES,
    });
    await settle();
    tick();
    const open = dialog();
    expect(open.querySelector('.title')?.textContent).toBe('Delete');
    expect(open.querySelector('.text')?.textContent).toBe('Continue with Delete for 2 items?');
    expect([...open.querySelectorAll('.item')].map((item) => item.textContent?.trim())).toEqual([
      'a.org',
      'b.org',
    ]);
    expect(open.querySelector('phx-input .frame__label')?.textContent?.trim()).toBe(
      'Type 2 to confirm',
    );
    expect(confirmButton().className).toContain('danger');
    expect(confirmButton().disabled).toBe(true);
    expect(client.calls).toHaveLength(0);

    type('3');
    expect(confirmButton().disabled).toBe(true);
    confirmButton().click();
    await settle();
    expect(client.calls).toHaveLength(0);
    expect(dialogs()).toHaveLength(1);

    type('2');
    expect(confirmButton().disabled).toBe(false);
    confirmButton().click();
    const outcome = await run;
    expect(dialogs()).toHaveLength(0);
    expect(outcome?.ok).toBe(true);
    expect(client.calls).toHaveLength(1);
    expect(client.calls[0].func).toBe('dns.zone.delete');
    expect(client.calls[0].params).toEqual({ ids: ['z1', 'z2'] });
    expect(client.calls[0].options.idempotencyKey).toMatch(UUID);
    expect(TestBed.inject(PhxToastService).toasts()).toHaveLength(0);
  });

  it('an action carries a key only when the description of its own function says it writes', async () => {
    const functions = ['dns.zone.delete', 'dns.primary.sync', 'dns.zone.unknown'];
    const client = new KeelMockClient({
      boot: BOOT,
      descriptors: [ZONE_DELETE, PRIMARY_SYNC],
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: Object.fromEntries(functions.map((func) => [func, ok({})])),
    });
    const service = await runner(client);
    for (const func of functions) {
      const run: Action = { id: 'run', role: 'button', function: func };
      await service.run({ descriptor: LIST, action: run, rows: [] });
    }
    expect(client.calls.map((call) => [call.func, call.options.idempotencyKey])).toEqual([
      ['dns.zone.delete', expect.stringMatching(UUID)],
      ['dns.primary.sync', undefined],
      ['dns.zone.unknown', undefined],
    ]);
  });

  it('a confirm by name stays off until the name of the row is typed exactly and Enter before that sends nothing', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.suspend': ok({}) },
    });
    const named: Action = {
      ...action('suspend'),
      confirm: { destructive: true, input: 'name' },
    };
    const run = (await runner(client)).run({
      descriptor: LIST,
      action: named,
      rows: [ZONES[0]],
    });
    tick();
    expect(dialog().querySelector('phx-input .frame__label')?.textContent?.trim()).toBe(
      'Type a.org to confirm',
    );
    expect(confirmButton().disabled).toBe(true);
    for (const wrong of ['a.or', 'A.org', 'a.orgs']) {
      type(wrong);
      expect(confirmButton().disabled).toBe(true);
    }
    const enter = (): void => {
      dialog()
        .querySelector('phx-input input')
        ?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    };
    enter();
    await settle();
    expect(client.calls).toHaveLength(0);
    expect(dialogs()).toHaveLength(1);

    type('a.org');
    expect(confirmButton().disabled).toBe(false);
    enter();
    expect((await run)?.ok).toBe(true);
    expect(client.calls).toHaveLength(1);
  });

  it('a confirm by name refuses a batch of rows and a row without a name', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
    });
    const service = await runner(client);
    const named: Action = {
      ...action('suspend'),
      confirm: { destructive: true, input: 'name' },
    };
    await expect(
      service.run({ descriptor: LIST, action: named, rows: ZONES }),
    ).rejects.toBeInstanceOf(TypeError);
    await expect(
      service.run({ descriptor: LIST, action: named, rows: [{ id: 'z3', name: ' ' }] }),
    ).rejects.toBeInstanceOf(TypeError);
    expect(dialogs()).toHaveLength(0);
  });

  it('a confirm by name on a screen without rows asks for the name given with the request', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.suspend': ok({}) },
    });
    const named: Action = {
      ...action('suspend'),
      confirm: { destructive: true, input: 'name' },
    };
    const run = (await runner(client)).run({ descriptor: LIST, action: named, named: 'web-01' });
    tick();
    expect(dialog().querySelector('phx-input .frame__label')?.textContent?.trim()).toBe(
      'Type web-01 to confirm',
    );
    expect(confirmButton().disabled).toBe(true);
    type('web-01');
    confirmButton().click();
    expect((await run)?.ok).toBe(true);
  });

  it('a delete confirmed by name asks for the name of one row and for the count of several', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.delete': ok({ deleted: 1 }) },
    });
    const service = await runner(client);
    const named: Action = { ...action('delete'), confirm: { destructive: true, input: 'name' } };

    const one = service.run({ descriptor: LIST, action: named, rows: [ZONES[0]] });
    tick();
    expect(dialog().querySelector('phx-input .frame__label')?.textContent?.trim()).toBe(
      'Type a.org to confirm',
    );
    type('a.org');
    confirmButton().click();
    expect((await one)?.ok).toBe(true);
    expect(client.calls[0].params).toEqual({ ids: ['z1'] });

    const many = service.run({ descriptor: LIST, action: named, rows: ZONES });
    await settle();
    tick();
    expect(dialog().querySelector('phx-input .frame__label')?.textContent?.trim()).toBe(
      'Type 2 to confirm',
    );
    type('a.org');
    expect(confirmButton().disabled).toBe(true);
    type('2');
    confirmButton().click();
    expect((await many)?.ok).toBe(true);
    expect(client.calls[1].params).toEqual({ ids: ['z1', 'z2'] });
  });

  it('confirm: true asks once and a refusal posts nothing', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.suspend': ok({}) },
    });
    const run = (await runner(client)).run({
      descriptor: LIST,
      action: action('suspend'),
      rows: [ZONES[0]],
    });
    tick();
    const open = dialog();
    expect(open.querySelector('.title')?.textContent).toBe('Suspend');
    expect(open.querySelector('.text')?.textContent).toBe('Continue with Suspend?');
    expect(open.querySelector('.items')).toBeNull();
    expect(open.querySelector('phx-input')).toBeNull();
    expect(confirmButton().disabled).toBe(false);
    cancelButton().click();
    const outcome: ActionOutcome = await run;
    expect(outcome).toBeNull();
    expect(dialogs()).toHaveLength(0);
    expect(client.calls).toHaveLength(0);

    const again = TestBed.inject(KeelActionRunner).run({
      descriptor: LIST,
      action: action('suspend'),
      rows: [ZONES[0]],
    });
    tick();
    expect(dialogs()).toHaveLength(1);
    confirmButton().click();
    expect((await again)?.ok).toBe(true);
    expect(dialogs()).toHaveLength(0);
    expect(client.calls.map((call) => [call.func, call.params])).toEqual([
      ['dns.zone.suspend', { ids: ['z1'] }],
    ]);
  });

  it('a confirmation text of the action itself replaces the generic question', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'keel.product.enable': ok({ id: 'dns', state: 'enabled', changed: true, restart: true }),
        'keel.product.disable': ok({ id: 'dns', state: 'disabled', changed: true, restart: true }),
      },
    });
    const actions = PRODUCTS.ui?.actions ?? [];
    const enable = actions.find((entry) => entry.id === 'enable');
    const disable = actions.find((entry) => entry.id === 'disable');
    if (enable === undefined || disable === undefined) {
      throw new Error('the products screen names its two actions');
    }
    const row: Row = { id: 'dns', state: 'disabled' };
    const run = (await runner(client)).run({ descriptor: PRODUCTS, action: enable, rows: [row] });
    tick();
    const open = dialog();
    expect(open.querySelector('.title')?.textContent).toBe('Enable');
    expect(open.querySelector('.text')?.textContent).toBe(
      'Enable the product dns? The service restarts to load its modules.',
    );
    confirmButton().click();
    expect((await run)?.ok).toBe(true);
    expect(client.calls.map((call) => [call.func, call.params])).toEqual([
      ['keel.product.enable', { id: 'dns' }],
    ]);

    const fallback = TestBed.inject(KeelActionRunner).run({
      descriptor: PRODUCTS,
      action: disable,
      rows: [row],
    });
    tick();
    expect(dialog().querySelector('.text')?.textContent).toBe('Continue with Disable?');
    cancelButton().click();
    expect(await fallback).toBeNull();
  });

  const filled: Action = {
    ...action('suspend'),
    confirm: { from: 'dns.zone.preview' },
  };
  const preview = {
    title: 'Suspend a.org',
    banner: 'Nothing is deleted.',
    text: 'Hidden from everyone.',
    items: ['Records', 'Reports'],
  };

  it('a confirm with from asks that function with the parameters of the action and fills the dialog', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.preview': ok(preview), 'dns.zone.suspend': ok({}) },
    });
    const run = (await runner(client)).run({
      descriptor: LIST,
      action: filled,
      rows: [ZONES[0]],
    });
    await settle();
    tick();
    const open = dialog();
    expect(open.querySelector('.title')?.textContent).toBe('Suspend a.org');
    expect(open.querySelector('phx-banner')?.textContent?.trim()).toBe('Nothing is deleted.');
    expect(open.querySelector('.window > .text')?.textContent).toBe('Hidden from everyone.');
    expect([...open.querySelectorAll('.item')].map((item) => item.textContent?.trim())).toEqual([
      'Records',
      'Reports',
    ]);
    expect(confirmButton().textContent?.trim()).toBe('Suspend');
    expect(client.calls.map((call) => call.func)).toEqual(['dns.zone.preview']);

    confirmButton().click();
    expect((await run)?.ok).toBe(true);
    expect(client.calls.map((call) => call.func)).toEqual(['dns.zone.preview', 'dns.zone.suspend']);
    expect(client.calls[1].params).toEqual(client.calls[0].params);
  });

  it('a preview that refuses opens a window with nothing but Close, and the action does not run', async () => {
    const answer = {
      title: 'Suspend a.org',
      banner: 'This server cannot.',
      banner_status: 'warning',
      text: 'Nothing was changed.',
      items: [],
      refused: true,
    };
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.preview': ok(answer) },
    });
    const outcome = await (
      await runner(client)
    ).run({ descriptor: LIST, action: filled, rows: [ZONES[0]] });
    tick();
    expect(outcome).toBeNull();
    expect(dialogs()).toHaveLength(0);
    const open = document.querySelector<HTMLElement>('.cdk-overlay-container phx-modal');
    expect(open?.querySelector('.title')?.textContent?.trim()).toBe('Suspend a.org');
    expect(open?.querySelector('phx-banner')?.textContent?.trim()).toBe('This server cannot.');
    expect(open?.querySelector('keel-refusal p')?.textContent).toBe('Nothing was changed.');
    const buttons = [...(open?.querySelectorAll('phx-modal-footer button') ?? [])];
    expect(buttons.map((button) => button.textContent?.trim())).toEqual(['Close']);
    (buttons[0] as HTMLButtonElement).click();
    tick();
    expect(document.querySelector('.cdk-overlay-container phx-modal')).toBeNull();
    expect(client.calls.map((call) => call.func)).toEqual(['dns.zone.preview']);
  });

  const optional = {
    ...preview,
    banner: 'Records stop answering.',
    banner_status: 'warning',
    items: ['1', '2', '3', '4', '5', '6', '7'],
    option: {
      param: 'keep',
      label: 'Only hide it',
      hint: 'Records keep answering',
      content: { items: ['Hidden'] },
    },
  };

  async function suspending(answer: Record<string, unknown> = optional): Promise<{
    client: KeelMockClient;
    run: Promise<unknown>;
    open: HTMLElement;
  }> {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.preview': ok(answer), 'dns.zone.suspend': ok({}) },
    });
    const run = (await runner(client)).run({
      descriptor: LIST,
      action: filled,
      rows: [ZONES[0]],
    });
    await settle();
    tick();
    return { client, run, open: dialog() };
  }

  function shown(open: HTMLElement): (string | undefined)[] {
    return [...open.querySelectorAll('.item')].map((item) => item.textContent?.trim());
  }

  it('a preview takes its banner tone, shows six items first and posts nothing extra unchecked', async () => {
    const { client, run, open } = await suspending();
    expect(open.querySelector('phx-banner')?.className).toContain('warning');
    expect(shown(open)).toEqual(['1', '2', '3', '4', '5', '6']);
    expect(open.querySelector('phx-checkbox')?.textContent).toContain('Records keep answering');

    confirmButton().click();
    await run;
    expect(client.calls[1].params).toEqual(client.calls[0].params);
  });

  it('a ticked option shows its own content and adds its parameter to the call only', async () => {
    const { client, run, open } = await suspending();
    open.querySelector<HTMLInputElement>('phx-checkbox input')?.click();
    tick();
    expect(open.querySelector('phx-banner')).toBeNull();
    expect(open.querySelector('.window > .text')?.textContent).toBe('');
    expect(shown(open)).toEqual(['Hidden']);

    confirmButton().click();
    await run;
    expect(client.calls[0].params).not.toHaveProperty('keep');
    expect(client.calls[1].params).toEqual({
      ...(client.calls[0].params as Record<string, unknown>),
      keep: true,
    });
  });

  it('an option that always holds has no checkbox and its parameter goes with the call', async () => {
    const { client, run, open } = await suspending({
      ...optional,
      option: { ...optional.option, always: true },
    });
    expect(open.querySelector('phx-checkbox')).toBeNull();
    expect(open.querySelector('phx-banner')?.textContent).toContain('Records stop answering.');

    confirmButton().click();
    await run;
    expect(client.calls[1].params).toEqual({
      ...(client.calls[0].params as Record<string, unknown>),
      keep: true,
    });
  });

  it('a preview that cannot be read shows the failure of the action and runs nothing', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'dns.zone.preview': {
          ok: false,
          error: { code: 'forbidden', key: 'keel.error.forbidden', requestId: 'req-no' },
        },
      },
    });
    const outcome = await (
      await runner(client)
    ).run({ descriptor: LIST, action: filled, rows: [ZONES[0]] });
    expect(outcome?.ok).toBe(false);
    expect(dialogs()).toHaveLength(0);
    expect(client.calls.map((call) => call.func)).toEqual(['dns.zone.preview']);
    expect(TestBed.inject(PhxToastService).toasts()).toEqual([
      expect.objectContaining({
        title: 'Suspend',
        text: 'You are not allowed to do this (request req-no)',
      }),
    ]);
  });

  it('a second click while the preview loads opens no second dialog', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
    });
    const service = await runner(client);
    const pending = new Subject<Envelope>();
    const call = jest.spyOn(client, 'call').mockReturnValueOnce(pending);
    const request = { descriptor: LIST, action: filled, rows: [ZONES[0]] };
    const first = service.run(request);
    await expect(service.run(request)).resolves.toBeNull();
    expect(call).toHaveBeenCalledTimes(1);

    pending.next(ok(preview));
    pending.complete();
    await settle();
    tick();
    expect(dialogs()).toHaveLength(1);
    cancelButton().click();
    await expect(first).resolves.toBeNull();
  });

  function taking(name: string, maxItems: number): Descriptor {
    const params = { type: 'object', properties: { ids: { type: 'array', maxItems } } };
    return { ...ZONE_DELETE, name, params };
  }

  async function deleting(
    own: number,
    previewed: number,
  ): Promise<{ client: KeelMockClient; run: () => Promise<ActionOutcome> }> {
    const client = new KeelMockClient({
      boot: BOOT,
      descriptors: [taking('dns.zone.delete', own), taking('dns.zone.preview', previewed)],
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.preview': ok(preview), 'dns.zone.delete': ok({ deleted: 2 }) },
    });
    const service = await runner(client);
    const previewing: Action = { ...action('delete'), confirm: { from: 'dns.zone.preview' } };
    return {
      client,
      run: () => service.run({ descriptor: LIST, action: previewing, rows: ZONES }),
    };
  }

  it('more rows than one call takes say so and ask neither the preview nor the delete', async () => {
    for (const [own, previewed] of [
      [1, 50],
      [50, 1],
    ]) {
      const { client, run } = await deleting(own, previewed);
      await expect(run()).resolves.toBeNull();
      expect(dialogs()).toHaveLength(0);
      expect(client.calls).toHaveLength(0);
      expect(TestBed.inject(PhxToastService).toasts()).toEqual([
        expect.objectContaining({
          status: 'danger',
          title: 'Delete',
          text: '2 chosen, at most 1 at once. Clear some of them.',
        }),
      ]);
      TestBed.inject(PhxToastService).closeAll();
      TestBed.resetTestingModule();
    }
  });

  it('as many rows as one call takes pass, and a second click while the limit is read opens no second dialog', async () => {
    const { client, run } = await deleting(2, 2);
    const first = run();
    await expect(run()).resolves.toBeNull();
    await settle();
    tick();
    expect(dialogs()).toHaveLength(1);
    confirmButton().click();
    expect((await first)?.ok).toBe(true);
    expect(client.calls.map((call) => call.func)).toEqual(['dns.zone.preview', 'dns.zone.delete']);
  });

  it('a failure shows a toast with the message and the request id', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'dns.zone.delete': {
          ok: false,
          error: { code: 'forbidden', key: 'keel.error.forbidden', requestId: 'req-9' },
        },
      },
    });
    const run = (await runner(client)).run({
      descriptor: LIST,
      action: action('delete'),
      rows: [ZONES[1]],
    });
    tick();
    type('1');
    confirmButton().click();
    const outcome = await run;
    expect(outcome?.ok).toBe(false);
    expect(client.calls[0].params).toEqual({ ids: ['z2'] });
    const toasts = TestBed.inject(PhxToastService).toasts();
    expect(toasts).toHaveLength(1);
    expect(toasts[0].status).toBe('danger');
    expect(toasts[0].title).toBe('Delete');
    expect(toasts[0].text).toBe('You are not allowed to do this (request req-9)');
  });

  it('an action without a confirm posts at once with $id substituted from the row', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.sign': ok({ signed: true }) },
    });
    const sign: Action = {
      id: 'sign',
      role: 'button',
      function: 'dns.zone.sign',
      params: { id: '$id', algorithm: 'ecdsa' },
    };
    const outcome = await (
      await runner(client)
    ).run({
      descriptor: LIST,
      action: sign,
      rows: [ZONES[1]],
    });
    expect(dialogs()).toHaveLength(0);
    expect(outcome?.ok).toBe(true);
    expect(client.calls[0].params).toEqual({ id: 'z2', algorithm: 'ecdsa' });
  });

  it('a button of a list without a row fills the param of the screen and calls after the confirmation', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.move': ok({ moved: true }) },
    });
    const move: Action = {
      id: 'move',
      role: 'button',
      function: 'dns.zone.move',
      params: { source: '$screen.params.source_id', mode: 'all' },
      confirm: true,
    };
    const run = (await runner(client)).run({
      descriptor: LIST,
      action: move,
      screen: { source_id: 's1' },
    });
    tick();
    expect(client.calls).toHaveLength(0);
    confirmButton().click();
    const outcome = await run;
    expect(outcome?.ok).toBe(true);
    expect(client.calls[0].params).toEqual({ source: 's1', mode: 'all' });
  });

  it('a param of the screen the screen lacks stops the action before the confirmation', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
    });
    const move: Action = {
      id: 'move',
      role: 'button',
      function: 'dns.zone.move',
      params: { source: '$screen.params.source_id' },
      confirm: true,
    };
    const service = await runner(client);
    for (const screen of [{}, { source_id: null }, { source_id: '' }]) {
      expect(await service.run({ descriptor: LIST, action: move, screen })).toBeNull();
    }
    expect(dialogs()).toHaveLength(0);
    expect(client.calls).toHaveLength(0);
    expect(lacksScreenParams(move, {})).toBe(true);
    expect(lacksScreenParams(move, { source_id: 's1' })).toBe(false);
    expect(lacksScreenParams({ ...move, role: 'delete' }, {})).toBe(false);
    expect(lacksScreenParams({ ...move, params: { source: '$id' } }, {})).toBe(false);
  });

  it('a download takes the param of the screen after the confirmation', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
    });
    client.file('dns.zone.secrets', {
      ok: true,
      file: { blob: new Blob(['x']), filename: 'secrets.csv' },
    });
    URL.createObjectURL = jest.fn(() => 'blob:secrets');
    URL.revokeObjectURL = jest.fn();
    const click = jest
      .spyOn(HTMLAnchorElement.prototype, 'click')
      .mockImplementation(() => undefined);
    const secrets: Action = {
      id: 'secrets',
      role: 'download',
      function: 'dns.zone.secrets',
      params: { source: '$screen.params.source_id' },
      confirm: true,
    };
    const run = (await runner(client)).run({
      descriptor: LIST,
      action: secrets,
      screen: { source_id: 's1' },
    });
    tick();
    expect(client.downloads).toHaveLength(0);
    confirmButton().click();
    await run;
    expect(client.downloads).toEqual([{ func: 'dns.zone.secrets', params: { source: 's1' } }]);
    click.mockRestore();
  });

  it('an action of role download fetches its function through the download route and posts nothing', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
    });
    client.file('dns.zone.file', {
      ok: true,
      file: { blob: new Blob(['$ORIGIN b.org.\n']), filename: 'b.org.zone' },
    });
    const clicks: string[] = [];
    URL.createObjectURL = jest.fn(() => 'blob:zone');
    URL.revokeObjectURL = jest.fn();
    const click = jest.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      clicks.push(`${this.getAttribute('href')} as ${this.download}`);
    });
    const file: Action = {
      id: 'file',
      role: 'download',
      function: 'dns.zone.file',
      params: { id: '$id' },
    };
    const outcome = await (
      await runner(client)
    ).run({
      descriptor: LIST,
      action: file,
      rows: [ZONES[1]],
    });
    expect(outcome).toBeNull();
    expect(client.calls).toHaveLength(0);
    expect(client.downloads).toEqual([{ func: 'dns.zone.file', params: { id: 'z2' } }]);
    expect(clicks).toEqual(['blob:zone as b.org.zone']);
    click.mockRestore();
  });

  it('an answer with restart true tells the restart watch to expect it, and any other answer does not', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'dns.zone.sign': [
          ok({ signed: true, restart: false }),
          ok({ signed: true, restart: true }),
        ],
      },
    });
    const sign: Action = { id: 'sign', role: 'button', function: 'dns.zone.sign' };
    const run = await runner(client);
    const expected = jest
      .spyOn(TestBed.inject(KeelRestart), 'expect')
      .mockImplementation(() => undefined);
    await run.run({ descriptor: LIST, action: sign, rows: [] });
    expect(expected).not.toHaveBeenCalled();
    await run.run({ descriptor: LIST, action: sign, rows: [] });
    expect(expected).toHaveBeenCalledTimes(1);
  });

  it('an answer that starts a task is handed back at once, and the task is followed under the name of the row', async () => {
    const accepted = ok({ task: { id: 'task-1' } });
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.suspend': accepted },
    });
    const run = await runner(client);
    const follow = jest
      .spyOn(TestBed.inject(KeelTasks), 'follow')
      .mockReturnValue(new Promise<never>(() => undefined));
    const suspend: Action = { id: 'suspend', role: 'button', function: 'dns.zone.suspend' };
    expect(await run.run({ descriptor: LIST, action: suspend, rows: [ZONES[0]] })).toEqual(
      accepted,
    );
    expect(follow).toHaveBeenCalledWith(
      { task: { id: 'task-1' } },
      { title: 'Suspend: a.org', func: 'dns.zone.suspend' },
    );
  });

  it('a task started from a list whose primary column is a time is named by the action alone', async () => {
    const accepted = ok({ task: { id: 'task-1' } });
    const run = await runner(
      new KeelMockClient({
        boot: BOOT,
        catalogue: { lang: 'en', messages: MESSAGES },
        answers: { 'dns.zone.suspend': accepted },
      }),
    );
    const follow = jest
      .spyOn(TestBed.inject(KeelTasks), 'follow')
      .mockReturnValue(new Promise<never>(() => undefined));
    const timed: Descriptor = {
      ...LIST,
      ui: {
        title: 'dns.zone.list',
        columns: [{ key: 'createdAt', type: 'datetime', primary: true }],
      },
    };
    const suspend: Action = { id: 'suspend', role: 'button', function: 'dns.zone.suspend' };
    const rows: Row[] = [{ id: 'z1', createdAt: '2026-12-27T10:00:00Z' }];
    await run.run({ descriptor: timed, action: suspend, rows });
    expect(follow).toHaveBeenCalledWith(
      { task: { id: 'task-1' } },
      { title: 'Suspend', func: 'dns.zone.suspend' },
    );
  });

  it('the route /f/<func> of a kind: action descriptor runs the same runner with $id from the route parameters', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      descriptors: [ENABLE],
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'keel.product.enable': ok({ id: 'dns', state: 'enabled', changed: true, restart: false }),
      },
    });
    TestBed.configureTestingModule({
      providers: [
        providePhoenixIcons(),
        provideRouter(
          [{ path: 'f/:func', component: KeelScreenComponent }],
          withComponentInputBinding(),
        ),
        { provide: KeelClient, useValue: client },
      ],
    });
    await TestBed.inject(KeelBoot).load();
    await TestBed.inject(KeelI18n).load('en');
    const harness = await RouterTestingHarness.create();
    const screen = await harness.navigateByUrl(
      '/f/keel.product.enable?id=dns',
      KeelScreenComponent,
    );
    await harness.fixture.whenStable();
    harness.detectChanges();
    expect(screen.screenParams()).toEqual({ id: 'dns' });
    const element: HTMLElement = harness.fixture.nativeElement;
    expect(element.querySelector('keel-action')?.getAttribute('data-phase')).toBe('running');

    const open = dialog();
    expect(open.querySelector('.title')?.textContent).toBe('Enable');
    expect(client.calls).toHaveLength(0);
    const done = new Promise<Envelope>((resolve) => screen.done.subscribe(resolve));
    confirmButton().click();
    expect((await done).ok).toBe(true);
    harness.detectChanges();
    expect(client.calls).toHaveLength(1);
    expect(client.calls[0].func).toBe('keel.product.enable');
    expect(client.calls[0].params).toEqual({ id: 'dns' });
    expect(client.calls[0].options.idempotencyKey).toMatch(UUID);
    expect(element.querySelector('keel-action')?.getAttribute('data-phase')).toBe('done');
    expect(element.querySelector('phx-banner')?.textContent?.trim()).toBe('Enable completed');
    expect(
      [...element.querySelectorAll('phx-prop')].map((prop) => [
        prop.querySelector('.label-text')?.textContent,
        prop.querySelector('.value-text')?.textContent?.trim(),
      ]),
    ).toEqual([
      ['Product', 'dns'],
      ['State', 'Enabled'],
      ['keel.product.changed', 'keel.value.true'],
      ['keel.product.restart', 'keel.value.false'],
    ]);
  });
});

describe('an action of role external', () => {
  const OPEN: Action = {
    id: 'open',
    role: 'external',
    function: 'dns.zone.open',
    params: { id: '$id' },
  };

  async function external(answer: Envelope): Promise<{
    run: KeelActionRunner;
    client: KeelMockClient;
    opened: string[];
  }> {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'dns.zone.open': answer },
    });
    const opened: string[] = [];
    TestBed.configureTestingModule({
      providers: [
        providePhoenixIcons(),
        provideRouter([]),
        { provide: KeelClient, useValue: client },
        { provide: KEEL_OPEN_EXTERNAL, useValue: (url: string) => opened.push(url) },
      ],
    });
    await TestBed.inject(KeelBoot).load();
    await TestBed.inject(KeelI18n).load('en');
    return { run: TestBed.inject(KeelActionRunner), client, opened };
  }

  afterEach(() => {
    TestBed.inject(PhxToastService).closeAll();
    TestBed.resetTestingModule();
  });

  it('leaves for the address its function answers', async () => {
    const url = 'https://dns.example:8443/login?key=kok_1';
    const { run, client, opened } = await external(ok({ url }));
    const navigate = jest.spyOn(TestBed.inject(Router), 'navigateByUrl');
    const outcome = await run.run({ descriptor: LIST, action: OPEN, rows: [ZONES[1]] });
    expect(outcome?.ok).toBe(true);
    expect(client.calls.map((call) => [call.func, call.params])).toEqual([
      ['dns.zone.open', { id: 'z2' }],
    ]);
    expect(opened).toEqual([url]);
    expect(navigate).not.toHaveBeenCalled();
    expect(dialogs()).toHaveLength(0);
    expect(TestBed.inject(PhxToastService).toasts()).toHaveLength(0);
  });

  it('navigates inside the shell to a path its function answers', async () => {
    const path = '/f/dns.zone.list?search=b.org';
    const { run, opened } = await external(ok({ url: path }));
    const router = TestBed.inject(Router);
    const navigate = jest.spyOn(router, 'navigateByUrl').mockResolvedValue(true);
    const outcome = await run.run({ descriptor: LIST, action: OPEN, rows: [ZONES[1]] });
    expect(outcome?.ok).toBe(true);
    expect(navigate).toHaveBeenCalledWith(path);
    expect(opened).toEqual([]);
  });

  it('a redirect goes to the address the workspace gives, so it stays in the same tab', async () => {
    const address = jest.fn((path: string) => `${path}&_tab=2`);
    TestBed.configureTestingModule({
      providers: [{ provide: KEEL_WORKSPACE, useValue: { address } }],
    });
    const { run } = await external(ok({ url: '/f/dns.zone.list?search=b.org' }));
    const navigate = jest.spyOn(TestBed.inject(Router), 'navigateByUrl').mockResolvedValue(true);
    await run.run({ descriptor: LIST, action: OPEN, rows: [ZONES[1]] });
    expect(address).toHaveBeenCalledWith('/f/dns.zone.list?search=b.org');
    expect(navigate).toHaveBeenCalledWith('/f/dns.zone.list?search=b.org&_tab=2');
  });

  it('opens nothing and says so when the answer names no usable address', async () => {
    for (const answer of [
      { url: 'javascript:alert(1)' },
      { url: '//evil.example/login' },
      { url: 'https://dns.example/login?key=kok 1' },
      { url: 42 },
      {},
    ]) {
      const { run, opened } = await external(ok(answer));
      const navigate = jest.spyOn(TestBed.inject(Router), 'navigateByUrl');
      const outcome = await run.run({ descriptor: LIST, action: OPEN, rows: [ZONES[0]] });
      expect(outcome?.ok).toBe(true);
      expect(opened).toEqual([]);
      expect(navigate).not.toHaveBeenCalled();
      const toasts = TestBed.inject(PhxToastService).toasts();
      expect(toasts).toHaveLength(1);
      expect(toasts[0].status).toBe('danger');
      expect(toasts[0].title).toBe('Open in KeelDNS');
      expect(toasts[0].text).toBe('The action answered no address to open');
      TestBed.inject(PhxToastService).closeAll();
      TestBed.resetTestingModule();
    }
  });

  it('a refusal shows its toast and opens nothing', async () => {
    const { run, opened } = await external({
      ok: false,
      error: { code: 'peer', key: 'keel.error.forbidden', requestId: 'req-7' },
    });
    const outcome = await run.run({ descriptor: LIST, action: OPEN, rows: [ZONES[0]] });
    expect(outcome?.ok).toBe(false);
    expect(opened).toEqual([]);
    const toasts = TestBed.inject(PhxToastService).toasts();
    expect(toasts).toHaveLength(1);
    expect(toasts[0].text).toBe('You are not allowed to do this (request req-7)');
  });

  it('a target is an http or https address or a path inside the installation', () => {
    for (const url of [
      'https://dns.example/login?key=kok_1',
      'HTTP://dns.example:8080/',
      '/f/dns.zone.list?search=a.org',
    ]) {
      expect(targetOf({ url })).toBe(url);
    }
    for (const data of [
      { url: 'javascript:alert(1)' },
      { url: 'ftp://dns.example/' },
      { url: '//dns.example/' },
      { url: '/\\dns.example' },
      { url: 'login?key=kok_1' },
      { url: '/a\nb' },
      { url: '' },
      { url: null },
      null,
      'https://dns.example/',
    ]) {
      expect(targetOf(data)).toBeNull();
    }
    expect(isLocalPath('/f/x')).toBe(true);
    expect(isLocalPath('//x')).toBe(false);
    expect(isLocalPath('https://x/')).toBe(false);
  });
});

describe('the action body', () => {
  it('carries ids for delete and group and the substituted params for a button', () => {
    expect(bodyOf({ descriptor: LIST, action: action('delete'), rows: ZONES })).toEqual({
      ids: ['z1', 'z2'],
    });
    expect(bodyOf({ descriptor: LIST, action: action('suspend'), rows: [ZONES[1]] })).toEqual({
      ids: ['z2'],
    });
    const enable = routeAction(ENABLE, { id: 'dns' });
    expect(enable).toEqual({
      id: 'enable',
      role: 'button',
      function: 'keel.product.enable',
      params: { id: 'dns' },
      confirm: true,
    });
    expect(bodyOf({ descriptor: ENABLE, action: enable })).toEqual({ id: 'dns' });
    expect(substitute({ id: '$id', zone: '$id', ttl: 300 }, 'z9')).toEqual({
      id: 'z9',
      zone: 'z9',
      ttl: 300,
    });
    expect(substitute({ id: '$id' }, undefined)).toEqual({ id: '$id' });
  });

  it('takes a row token from the field of the first row and drops the key the row lacks', () => {
    const renew = {
      id: 'renew',
      role: 'button' as const,
      function: 'dns.zone.renew',
      params: { siteId: '$siteId', id: '$id' },
    };
    expect(bodyOf({ descriptor: LIST, action: renew, rows: [{ id: 'z1', siteId: 's7' }] })).toEqual(
      { siteId: 's7', id: 'z1' },
    );
    expect(bodyOf({ descriptor: LIST, action: renew, rows: [{ id: 'z1' }] })).toEqual({ id: 'z1' });
  });

  it('a row token drops null and undefined, passes objects and arrays as they are, and keeps literals', () => {
    const tokens = {
      id: 'renew',
      role: 'button' as const,
      function: 'dns.zone.renew',
      params: {
        none: '$none',
        missing: '$missing',
        tags: '$tags',
        meta: '$meta',
        count: '$count',
        flag: '$flag',
        text: '$text',
        literalNull: null,
        literalList: [1, 2],
      },
    };
    const row = {
      id: 'z1',
      none: null,
      tags: ['a', 'b'],
      meta: { owner: 'acme' },
      count: 0,
      flag: false,
      text: 'x',
    };
    expect(bodyOf({ descriptor: LIST, action: tokens, rows: [row] })).toEqual({
      tags: ['a', 'b'],
      meta: { owner: 'acme' },
      count: 0,
      flag: false,
      text: 'x',
      literalNull: null,
      literalList: [1, 2],
    });
  });
});

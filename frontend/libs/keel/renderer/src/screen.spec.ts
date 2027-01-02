import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { Component, type Provider } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import {
  KeelBoot,
  KeelCallError,
  KeelClient,
  KeelI18n,
  type Fetched,
} from '@globalart/keel/client';
import type { Boot, CallError, Descriptor, Envelope } from '@globalart/keel/meta';
import {
  KEEL_WORKSPACE,
  KeelNavigation,
  KeelScreenComponent,
  KeelTasks,
  paramsOf,
  provideKeelViews,
  typedParams,
  type KeelWorkspaceHost,
} from '@globalart/keel/renderer';
import { KeelMockClient } from '@globalart/keel/testing';
import {
  Router,
  convertToParamMap,
  provideRouter,
  withComponentInputBinding,
} from '@angular/router';
import { RouterTestingHarness } from '@angular/router/testing';
import { PhxToastService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { EMPTY, of, throwError, type Observable } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

const EDIT = load<Descriptor>('descriptor-dns-zone-edit.json');
const LIST = load<Descriptor>('descriptor-dns-zone-list.json');
const OPTIONS = load<Descriptor>('descriptors/keel.account.options.json');
const GET = load<Descriptor>('descriptors/keel.account.get.json');
const BOOT = load<Boot>('boot.json');
const ID = '01J8A0000000000000000000Z1';

const MESSAGES = {
  dns: { zone: { edit: { title: 'Zone' }, list: { title: 'Zones' }, name: 'Zone name' } },
  keel: {
    action: { save: 'Save', done: 'Done: {action}' },
    error: {
      not_found: 'Not found',
      forbidden: 'You are not allowed to do this',
      function_not_found: 'The function {function} does not exist',
      component_off: '{name} is turned off on this server. Ask the administrator.',
      request: '{message} (request {id})',
    },
    screen: {
      component_off: '{name} is turned off',
      component_off_open: 'Open Components',
      component_off_text: 'Its sections are hidden.',
      forbidden: 'No access',
      unsupported: 'Screens of kind {kind} are not rendered yet',
    },
  },
};

function ok(data: unknown, requestId = 'req-ok'): Envelope {
  return { ok: true, data, meta: { requestId } };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done, 0));
  fixture.detectChanges();
}

class ForbiddingClient extends KeelMockClient {
  override descriptor(func: string): Observable<Descriptor> {
    return throwError(
      () =>
        new KeelCallError({
          code: 'forbidden',
          key: 'keel.error.forbidden',
          requestId: `req-${func}`,
        }),
    );
  }
}

async function render(
  func: string,
  client: KeelMockClient,
  params?: Record<string, unknown>,
): Promise<ComponentFixture<KeelScreenComponent>> {
  TestBed.configureTestingModule({
    imports: [KeelScreenComponent],
    providers: [providePhoenixIcons(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelBoot).load();
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelScreenComponent);
  fixture.componentRef.setInput('func', func);
  if (params !== undefined) {
    fixture.componentRef.setInput('params', params);
  }
  fixture.detectChanges();
  await settle(fixture);
  await settle(fixture);
  return fixture;
}

describe('keel-screen', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('a form descriptor renders keel-form with the values read through ui.read and hands a save back', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      descriptors: [EDIT],
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'dns.zone.get': ok({ id: ID, name: 'a.org', kind: 'master', ttl: 300 }),
        'dns.zone.recompute': ok({}),
        'dns.zone.edit': ok({ id: ID }, 'req-saved'),
      },
    });
    const fixture = await render('dns.zone.edit', client, { id: ID });
    const element: HTMLElement = fixture.nativeElement;
    expect(element.getAttribute('data-phase')).toBe('screen');
    expect(client.calls.map((call) => [call.func, call.params])).toEqual([
      ['dns.zone.get', { id: ID }],
      ['dns.zone.recompute', expect.objectContaining({ changed: 'ttl' })],
    ]);
    const form = element.querySelector('keel-form');
    expect(form?.getAttribute('data-form')).toBe('dns.zone.edit');
    expect(form?.getAttribute('data-mode')).toBe('edit');
    expect(element.querySelector('phx-form-sheet h1')?.textContent).toBe('Zone');
    expect(element.querySelector<HTMLInputElement>('phx-input input')?.value).toBe('a.org');

    const done = jest.fn();
    const closed = jest.fn();
    fixture.componentInstance.done.subscribe(done);
    fixture.componentInstance.closed.subscribe(closed);
    element.querySelector<HTMLButtonElement>('button.save')?.click();
    await settle(fixture);
    expect(client.calls[2].func).toBe('dns.zone.edit');
    expect(done).toHaveBeenCalledTimes(1);
    expect(done.mock.calls[0][0]).toEqual(ok({ id: ID }, 'req-saved'));

    element.querySelector<HTMLButtonElement>('phx-form-sheet .header__close')?.click();
    await fixture.whenStable();
    expect(closed).toHaveBeenCalledTimes(1);
  });

  it('a list descriptor renders keel-list with the screen parameters as the scope', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      descriptors: [LIST],
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'dns.zone.list': ok({ data: [{ id: ID, name: 'a.org' }], total: 1, totals: null }),
        'keel.account.options': ok({ data: [], more: false }),
      },
    });
    const fixture = await render('dns.zone.list', client, { view: 'mine' });
    const element: HTMLElement = fixture.nativeElement;
    expect(element.getAttribute('data-phase')).toBe('screen');
    expect(element.querySelector('keel-list')?.getAttribute('data-list')).toBe('dns.zone.list');
    expect(element.querySelector('phx-page-header .title__text')?.textContent).toBe('Zones');
    expect(client.callsOf('dns.zone.list').map((call) => call.params)).toEqual([
      { page: 1, pageSize: 25, scope: { view: 'mine' } },
    ]);
    expect(client.callsOf('keel.account.options').map((call) => call.params)).toEqual([
      { scope: { view: 'mine' }, limit: 20 },
    ]);
    expect(element.querySelector('.body .row a.link')?.textContent).toBe('a.org');
  });

  it('an upload descriptor renders the form screen with the key parameter as a field', async () => {
    const upload: Descriptor = {
      ...EDIT,
      name: 'dns.zone.import',
      kind: 'upload',
      key: 'name',
      params: {
        type: 'object',
        properties: {
          name: { type: 'string' },
          file: {
            type: 'string',
            'x-keel': { file: { maxBytes: 1024, types: ['text/plain'] } },
            'x-ui': { control: 'file' },
          },
        },
        required: ['name', 'file'],
      },
      ui: {
        title: 'dns.zone.import.title',
        pages: [{ id: 'main', fields: ['name', 'file'] }],
        fields: { name: { readonly_if: { eq: ['$mode', 'edit'] } } },
      },
    };
    const client = new KeelMockClient({
      boot: BOOT,
      descriptors: [upload],
      catalogue: { lang: 'en', messages: MESSAGES },
    });
    const fixture = await render('dns.zone.import', client, { name: 'a.org' });
    const element: HTMLElement = fixture.nativeElement;
    expect(element.getAttribute('data-phase')).toBe('screen');
    const form = element.querySelector('keel-form');
    expect(form?.getAttribute('data-form')).toBe('dns.zone.import');
    expect(form?.getAttribute('data-mode')).toBe('edit');
    const name = element.querySelector<HTMLInputElement>('phx-input input');
    expect(name?.value).toBe('a.org');
    expect(name?.disabled).toBe(true);
    expect(element.querySelector('phx-file-field input[type=file]')?.getAttribute('accept')).toBe(
      'text/plain',
    );
    expect(client.calls).toHaveLength(0);
  });

  it('a kind without a renderer yet shows phx-not-found naming the kind', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      descriptors: [OPTIONS],
      catalogue: { lang: 'en', messages: MESSAGES },
    });
    const fixture = await render('keel.account.options', client);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.getAttribute('data-phase')).toBe('screen');
    expect(element.querySelector('phx-not-found .description')?.textContent).toBe(
      'Screens of kind options are not rendered yet',
    );
    expect(client.calls).toHaveLength(0);
  });

  it('a function the server does not know shows phx-not-found with its message', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
    });
    const fixture = await render('dns.nothing', client);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.getAttribute('data-phase')).toBe('failed');
    expect(element.querySelector('phx-not-found .title')?.textContent).toBe('Not found');
    expect(element.querySelector('phx-not-found .description')?.textContent).toBe(
      'The function dns.nothing does not exist',
    );
  });

  it('a descriptor the caller may not read shows phx-error with the request id', async () => {
    const client = new ForbiddingClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
    });
    const fixture = await render('dns.zone.edit', client);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.getAttribute('data-phase')).toBe('failed');
    expect(element.querySelector('phx-not-found')).toBeNull();
    expect(element.querySelector('phx-error .title')?.textContent?.trim()).toBe('No access');
    expect(element.querySelector('phx-error .text')?.textContent?.trim()).toBe(
      'You are not allowed to do this (request req-dns.zone.edit)',
    );
  });

  it('a screen that failed hands the tab the heading of the page and a loaded one its title', async () => {
    const answered = (): KeelMockClient =>
      new KeelMockClient({
        boot: BOOT,
        descriptors: [{ ...OPTIONS, ui: { title: 'dns.zone.list.title' } }],
        catalogue: { lang: 'en', messages: MESSAGES },
      });
    const forbidding = new ForbiddingClient({
      boot: BOOT,
      catalogue: { lang: 'en', messages: MESSAGES },
    });
    const given: [string, KeelMockClient][] = [
      ['dns.nothing', answered()],
      ['dns.zone.edit', forbidding],
      ['keel.account.options', answered()],
    ];
    const titles: unknown[] = [];
    for (const [func, client] of given) {
      TestBed.resetTestingModule();
      const host: Partial<KeelWorkspaceHost> = {
        activeId: () => 'tab',
        retitle: (...call) => void titles.push(call),
      };
      TestBed.configureTestingModule({
        providers: [{ provide: KEEL_WORKSPACE, useValue: host }],
      });
      await render(func, client);
    }
    expect(titles).toEqual([
      ['dns.nothing', 'Not found', true],
      ['dns.zone.edit', 'No access', true],
      ['keel.account.options', 'Zones', false],
    ]);
  });

  it('a card without a title hands the tab the name of its list, or the function name', async () => {
    const titles: unknown[] = [];
    for (const func of ['dns.zone.get', 'dns.host.get']) {
      TestBed.resetTestingModule();
      const host: Partial<KeelWorkspaceHost> = {
        activeId: () => 'tab',
        retitle: (...call) => void titles.push(call),
      };
      TestBed.configureTestingModule({
        providers: [{ provide: KEEL_WORKSPACE, useValue: host }],
      });
      const client = new KeelMockClient({
        boot: BOOT,
        descriptors: [{ ...GET, name: func, ui: undefined }],
        catalogue: { lang: 'en', messages: MESSAGES },
        answers: { [func]: ok({ id: ID }) },
      });
      await render(func, client, { id: ID });
    }
    expect(titles).toEqual([
      ['dns.zone.get', 'Zones', false],
      ['dns.host.get', 'dns.host.get', false],
    ]);
  });

  it('a query member named params stays a query member instead of replacing the screen parameters', async () => {
    const client = new KeelMockClient({
      boot: BOOT,
      descriptors: [GET],
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'keel.account.get': ok({ id: ID, kind: 'client' }) },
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
      `/f/keel.account.get?params=x&id=${ID}`,
      KeelScreenComponent,
    );
    await settle(harness.fixture);
    expect(screen.params()).toBe('x');
    expect(screen.screenParams()).toEqual({ params: 'x', id: ID });
    expect(client.calls.map((call) => [call.func, call.params])).toEqual([
      ['keel.account.get', { params: 'x', id: ID }],
    ]);
  });

  it('paramsOf turns the query of the route into screen parameters', () => {
    expect(paramsOf(convertToParamMap({ id: 'z1', tag: ['a', 'b'] }))).toEqual({
      id: 'z1',
      tag: ['a', 'b'],
    });
    expect(paramsOf(convertToParamMap({}))).toEqual({});
  });

  it('a query value on an integer field of the descriptor is posted as a number and one on a string field stays a string', () => {
    const schema = {
      type: 'object',
      properties: {
        format: { $ref: '#/$defs/Format', default: 'csv' },
        pace: { type: 'integer', minimum: 0 },
        ratio: { type: 'number' },
        dry: { type: 'boolean' },
        tags: { type: 'array', items: { type: 'string' } },
        note: { type: ['string', 'null'] },
      },
      $defs: { Format: { type: 'string', enum: ['csv', 'json'] } },
    };
    expect(
      typedParams(
        {
          format: 'csv',
          pace: '300',
          ratio: '0.5',
          dry: 'true',
          tags: '["a","b"]',
          note: '42',
          free: '7',
        },
        schema,
      ),
    ).toEqual({
      format: 'csv',
      pace: 300,
      ratio: 0.5,
      dry: true,
      tags: ['a', 'b'],
      note: '42',
      free: '7',
    });
    expect(typedParams({ pace: '1.5', dry: 'yes', tags: 'a' }, schema)).toEqual({
      pace: '1.5',
      dry: 'yes',
      tags: 'a',
    });
    expect(
      paramsOf(convertToParamMap({ pace: '300', format: 'csv', tag: ['a', 'b'] }), schema),
    ).toEqual({ pace: 300, format: 'csv', tag: ['a', 'b'] });
  });

  describe('the outcome of a form at its route', () => {
    const SECRET: Descriptor = {
      ...EDIT,
      result: {
        type: 'object',
        properties: { id: { type: 'string' }, code: { type: 'string', 'x-keel': { once: true } } },
      },
    };

    function hostOf(canLeave: boolean): KeelWorkspaceHost {
      return {
        activeId: () => null,
        expectChild: () => {},
        retitle: () => {},
        leaveChild: () => true,
        canLeave: () => canLeave,
        refreshes: EMPTY,
        listState: () => null,
        saveListState: () => {},
      };
    }

    async function open(
      descriptor: Descriptor,
      saved: Envelope,
      extra: Provider[] = [],
    ): Promise<{
      element: HTMLElement;
      leave: jest.SpyInstance;
      toast: jest.SpyInstance;
      fixture: ComponentFixture<unknown>;
      screen: KeelScreenComponent;
    }> {
      const client = new KeelMockClient({
        boot: BOOT,
        descriptors: [descriptor],
        catalogue: { lang: 'en', messages: MESSAGES },
        answers: {
          'dns.zone.get': ok({ id: ID, name: 'a.org', kind: 'master', ttl: 300 }),
          'dns.zone.recompute': ok({}),
          'dns.zone.edit': saved,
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
          ...extra,
        ],
      });
      await TestBed.inject(KeelBoot).load();
      await TestBed.inject(KeelI18n).load('en');
      const leave = jest
        .spyOn(TestBed.inject(KeelNavigation), 'leave')
        .mockImplementation(() => {});
      const toast = jest.spyOn(TestBed.inject(PhxToastService), 'success');
      const harness = await RouterTestingHarness.create();
      const screen = await harness.navigateByUrl(
        `/f/${descriptor.name}?id=${ID}`,
        KeelScreenComponent,
      );
      await settle(harness.fixture);
      await settle(harness.fixture);
      return {
        element: harness.fixture.nativeElement,
        leave,
        toast,
        fixture: harness.fixture,
        screen,
      };
    }

    it('saved shows the toast and leaves the screen', async () => {
      const { element, leave, toast, fixture } = await open(EDIT, ok({ id: ID }));
      element.querySelector<HTMLButtonElement>('button.save')?.click();
      await settle(fixture);
      expect(toast).toHaveBeenCalledWith('Done: Zone');
      expect(leave).toHaveBeenCalledTimes(1);
    });

    it('saved with a task leaves at once without a toast of success while the task runs', async () => {
      const { element, leave, toast, fixture } = await open(EDIT, ok({ task: { id: 'task-1' } }));
      const follow = jest
        .spyOn(TestBed.inject(KeelTasks), 'follow')
        .mockReturnValue(new Promise<never>(() => undefined));
      element.querySelector<HTMLButtonElement>('button.save')?.click();
      await settle(fixture);
      expect(follow).toHaveBeenCalledWith(
        { task: { id: 'task-1' } },
        { title: 'Zone', func: 'dns.zone.edit' },
      );
      expect(leave).toHaveBeenCalledTimes(1);
      expect(toast).not.toHaveBeenCalled();
    });

    it('saved with a one-time value shows the toast and stays', async () => {
      const { element, leave, toast, fixture } = await open(SECRET, ok({ id: ID, code: 'abc' }));
      element.querySelector<HTMLButtonElement>('button.save')?.click();
      await settle(fixture);
      expect(toast).toHaveBeenCalledWith('Done: Zone');
      expect(leave).not.toHaveBeenCalled();
    });

    it('a one-time value on the screen counts as unsaved', async () => {
      const { element, fixture, screen } = await open(SECRET, ok({ id: ID, code: 'abc' }));
      expect(screen.unsaved()).toBe(false);
      element.querySelector<HTMLButtonElement>('button.save')?.click();
      await settle(fixture);
      expect(screen.unsaved()).toBe(true);
    });

    it('closed leaves the screen without a toast', async () => {
      const { element, leave, toast, fixture } = await open(EDIT, ok({ id: ID }));
      element.querySelector<HTMLButtonElement>('phx-form-sheet .header__close')?.click();
      await settle(fixture);
      expect(leave).toHaveBeenCalledTimes(1);
      expect(toast).not.toHaveBeenCalled();
    });

    it('a form the host cannot leave has no close button', async () => {
      const refused = await open(EDIT, ok({ id: ID }), [
        { provide: KEEL_WORKSPACE, useValue: hostOf(false) },
      ]);
      expect(refused.element.querySelector('phx-form-sheet .header__close')).toBeNull();
      TestBed.resetTestingModule();
      const allowed = await open(EDIT, ok({ id: ID }), [
        { provide: KEEL_WORKSPACE, useValue: hostOf(true) },
      ]);
      expect(allowed.element.querySelector('phx-form-sheet .header__close')).not.toBeNull();
    });

    it('a host that passes the params gets the outputs only', async () => {
      const client = new KeelMockClient({
        boot: BOOT,
        descriptors: [EDIT],
        catalogue: { lang: 'en', messages: MESSAGES },
        answers: {
          'dns.zone.get': ok({ id: ID, name: 'a.org', kind: 'master', ttl: 300 }),
          'dns.zone.recompute': ok({}),
          'dns.zone.edit': ok({ id: ID }),
        },
      });
      TestBed.configureTestingModule({
        imports: [KeelScreenComponent],
        providers: [
          providePhoenixIcons(),
          provideRouter([]),
          { provide: KeelClient, useValue: client },
        ],
      });
      await TestBed.inject(KeelBoot).load();
      await TestBed.inject(KeelI18n).load('en');
      const leave = jest
        .spyOn(TestBed.inject(KeelNavigation), 'leave')
        .mockImplementation(() => {});
      const toast = jest.spyOn(TestBed.inject(PhxToastService), 'success');
      const fixture = TestBed.createComponent(KeelScreenComponent);
      fixture.componentRef.setInput('func', 'dns.zone.edit');
      fixture.componentRef.setInput('params', { id: ID });
      const done = jest.fn();
      fixture.componentInstance.done.subscribe(done);
      fixture.detectChanges();
      await settle(fixture);
      await settle(fixture);
      const element: HTMLElement = fixture.nativeElement;
      element.querySelector<HTMLButtonElement>('button.save')?.click();
      await settle(fixture);
      expect(done).toHaveBeenCalledTimes(1);
      expect(toast).not.toHaveBeenCalled();
      expect(leave).not.toHaveBeenCalled();
    });
  });
});

const REFUSAL: CallError = {
  code: 'forbidden',
  key: 'keel.error.component_off',
  params: { component: 'dns', name: 'DNS' },
};

const COMPONENTS: Descriptor = { ...LIST, name: 'keel.component.list' };

@Component({ selector: 'keel-spec-files', template: 'files' })
class FilesViewComponent {}

class SwitchingClient extends KeelMockClient {
  off = false;
  readonly asked: string[] = [];

  override boot(): Observable<Fetched<Boot> | null> {
    const body: Boot = {
      ...BOOT,
      meta: this.metaVersion() ?? BOOT.meta,
      views: this.off ? [] : ['dns.files'],
    };
    return of({ body, etag: `"${body.meta}"` });
  }

  override descriptor(func: string): Observable<Descriptor> {
    this.asked.push(func);
    return this.off && func.startsWith('dns.')
      ? throwError(() => new KeelCallError(REFUSAL))
      : super.descriptor(func);
  }
}

describe('a screen of a component that is off', () => {
  const titles: unknown[][] = [];

  afterEach(() => TestBed.resetTestingModule());

  function client(descriptors: Descriptor[]): SwitchingClient {
    return new SwitchingClient({
      boot: BOOT,
      descriptors,
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'dns.zone.list': ok({ data: [], total: 0 }),
        'keel.account.options': ok({ data: [], more: false }),
        'dns.zone.get': ok({ id: ID, name: 'a.org', kind: 'master', ttl: 300 }),
        'dns.zone.recompute': ok({}),
        'dns.zone.edit': ok({ id: ID }),
      },
    });
  }

  async function open(
    func: string,
    served: SwitchingClient,
  ): Promise<ComponentFixture<KeelScreenComponent>> {
    titles.length = 0;
    TestBed.configureTestingModule({
      imports: [KeelScreenComponent],
      providers: [
        providePhoenixIcons(),
        provideRouter([{ path: '**', children: [] }]),
        provideKeelViews([{ func: 'dns.files', component: FilesViewComponent }]),
        { provide: KeelClient, useValue: served },
        {
          provide: KEEL_WORKSPACE,
          useValue: {
            activeId: () => 'tab',
            retitle: (...call: unknown[]) => void titles.push(call),
            canLeave: () => false,
            leaveChild: () => false,
            expectChild: () => {},
            refreshes: EMPTY,
            listState: () => null,
            saveListState: () => {},
          } satisfies KeelWorkspaceHost,
        },
      ],
    });
    await TestBed.inject(KeelBoot).load();
    await TestBed.inject(KeelI18n).load('en');
    const fixture = TestBed.createComponent(KeelScreenComponent);
    fixture.componentRef.setInput('func', func);
    fixture.componentRef.setInput('params', func === 'dns.zone.edit' ? { id: ID } : {});
    fixture.detectChanges();
    await settle(fixture);
    await settle(fixture);
    return fixture;
  }

  async function turn(
    fixture: ComponentFixture<KeelScreenComponent>,
    served: SwitchingClient,
    off: boolean,
    version: string,
  ): Promise<void> {
    served.off = off;
    served.changeMeta(version);
    await settle(fixture);
    await settle(fixture);
  }

  it('a link shows the empty state with a button to Components and names the tab after the part', async () => {
    const served = client([LIST, COMPONENTS]);
    served.off = true;
    const fixture = await open('dns.zone.list', served);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.getAttribute('data-phase')).toBe('off');
    expect(element.querySelector('phx-error')).toBeNull();
    expect(element.querySelector('phx-empty .title')?.textContent).toBe('DNS is turned off');
    expect(element.querySelector('phx-empty .text')?.textContent).toBe('Its sections are hidden.');
    expect(titles.at(-1)).toEqual(['dns.zone.list', 'DNS', true, true]);
    const button = element.querySelector<HTMLButtonElement>('phx-empty button');
    expect(button?.textContent?.trim()).toBe('Open Components');
    button?.click();
    await settle(fixture);
    expect(TestBed.inject(Router).url).toBe('/f/keel.component.list');
  });

  it('without the right to open Components the text is the refusal and there is no button', async () => {
    const served = client([LIST]);
    served.off = true;
    const element: HTMLElement = (await open('dns.zone.list', served)).nativeElement;
    expect(element.querySelector('phx-empty .text')?.textContent).toBe(
      'DNS is turned off on this server. Ask the administrator.',
    );
    expect(element.querySelector('phx-empty button')).toBeNull();
  });

  it('an open tab follows the meta version off and back on and stays as it is otherwise', async () => {
    const served = client([LIST]);
    const fixture = await open('dns.zone.list', served);
    const element: HTMLElement = fixture.nativeElement;
    const list = element.querySelector('keel-list');
    await turn(fixture, served, false, '2');
    expect(element.querySelector('keel-list')).toBe(list);
    await turn(fixture, served, true, '3');
    expect(element.getAttribute('data-phase')).toBe('off');
    await turn(fixture, served, false, '4');
    expect(element.getAttribute('data-phase')).toBe('screen');
    expect(element.querySelector('keel-list')).not.toBeNull();
  });

  it('a link to a view that boot does not list asks for it and shows the refusal', async () => {
    const served = client([LIST]);
    served.off = true;
    const element: HTMLElement = (await open('dns.files', served)).nativeElement;
    expect(served.asked).toEqual(['dns.files']);
    expect(element.getAttribute('data-phase')).toBe('off');
    expect(element.querySelector('keel-spec-files')).toBeNull();
  });

  it('an open view follows the refetched boot off and back on', async () => {
    const served = client([LIST]);
    const fixture = await open('dns.files', served);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector('keel-spec-files')).not.toBeNull();
    await turn(fixture, served, true, '2');
    expect(element.getAttribute('data-phase')).toBe('off');
    expect(served.asked).toEqual(['dns.files']);
    await turn(fixture, served, false, '3');
    expect(element.querySelector('keel-spec-files')).not.toBeNull();
  });

  it('a form with unsaved input stays when its part goes off', async () => {
    const served = client([EDIT]);
    const fixture = await open('dns.zone.edit', served);
    const element: HTMLElement = fixture.nativeElement;
    const input = element.querySelector<HTMLInputElement>('phx-input input');
    if (input === null) {
      throw new Error('no input');
    }
    input.value = 'b.org';
    input.dispatchEvent(new Event('input'));
    await settle(fixture);
    await turn(fixture, served, true, '2');
    expect(element.getAttribute('data-phase')).toBe('screen');
    expect(element.querySelector<HTMLInputElement>('phx-input input')?.value).toBe('b.org');

    served.answer('dns.zone.edit', { ok: false, error: REFUSAL });
    element.querySelector<HTMLButtonElement>('button.save')?.click();
    await settle(fixture);
    expect(element.querySelector('keel-findings')?.textContent).toContain(
      'DNS is turned off on this server.',
    );
    expect(element.getAttribute('data-phase')).toBe('screen');
  });

  it('a form with nothing unsaved, untouched or saved, gives way', async () => {
    for (const save of [false, true]) {
      const served = client([EDIT]);
      const fixture = await open('dns.zone.edit', served);
      const element: HTMLElement = fixture.nativeElement;
      if (save) {
        const input = element.querySelector<HTMLInputElement>('phx-input input');
        if (input !== null) {
          input.value = 'b.org';
          input.dispatchEvent(new Event('input'));
        }
        element.querySelector<HTMLButtonElement>('button.save')?.click();
        await settle(fixture);
        expect(served.callsOf('dns.zone.edit')).toHaveLength(1);
      }
      await turn(fixture, served, true, '2');
      expect(element.getAttribute('data-phase')).toBe('off');
      TestBed.resetTestingModule();
    }
  });
});

import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { KeelClient, KeelI18n, type CallOptions } from '@globalart/keel/client';
import {
  KeelFieldComponent,
  OPTIONS_LIMIT,
  RemoteOptions,
  buildForm,
  optionsQuery,
  toSelectOption,
  type FormField,
  type KeelForm,
} from '@globalart/keel/forms';
import type { Choices, Descriptor, Envelope } from '@globalart/keel/meta';
import { KeelMockClient, errorEnvelope } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { Observable, type Subscriber } from 'rxjs';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

const EDIT = load<Descriptor>('descriptor-dns-zone-edit.json');
const SCOPE = { id: '01J8A0000000000000000000Z1' };
const DEBOUNCE = 300;

const MESSAGES = {
  dns: { zone: { account: 'Account' } },
};

function page(values: string[], more: boolean): Envelope<Choices> {
  return {
    ok: true,
    data: { data: values.map((value) => ({ value, label: value.toUpperCase() })), more },
    meta: { requestId: 'req-options' },
  };
}

class DeferredClient extends KeelMockClient {
  private readonly waiting: Subscriber<Envelope>[] = [];

  override call<T = unknown>(
    func: string,
    params: unknown = {},
    options: CallOptions = {},
  ): Observable<Envelope<T>> {
    this.calls.push({ func, params, options });
    return new Observable<Envelope>((subscriber) => {
      this.waiting.push(subscriber);
      return () => {
        const index = this.waiting.indexOf(subscriber);
        if (index >= 0) {
          this.waiting.splice(index, 1);
        }
      };
    }) as Observable<Envelope<T>>;
  }

  reply(envelope: Envelope): void {
    const subscriber = this.waiting.shift();
    if (subscriber === undefined) {
      throw new Error('no call is waiting for an answer');
    }
    subscriber.next(envelope);
    subscriber.complete();
  }
}

function accountField(client: KeelClient): FormField {
  const field = buildForm(EDIT, { params: SCOPE, client }).field('account');
  if (field === undefined) {
    throw new Error('no field account');
  }
  return field;
}

async function render(
  field: FormField,
  client: KeelClient,
): Promise<ComponentFixture<KeelFieldComponent>> {
  TestBed.configureTestingModule({
    imports: [KeelFieldComponent],
    providers: [providePhoenixIcons(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelFieldComponent);
  fixture.componentRef.setInput('field', field);
  fixture.detectChanges();
  return fixture;
}

function popup(): HTMLElement {
  const element = document.querySelector<HTMLElement>('.cdk-overlay-container .popup');
  if (element === null) {
    throw new Error('the select popup is not open');
  }
  return element;
}

function optionLabels(): string[] {
  return [...popup().querySelectorAll('[role=option]')].map(
    (option) => option.textContent?.trim() ?? '',
  );
}

describe('options', () => {
  afterEach(() => {
    jest.useRealTimers();
    TestBed.resetTestingModule();
  });

  it('typing acme into account calls keel.account.options once after the debounce, fills the options and offers loadMore with a cursor', async () => {
    jest.useFakeTimers({ doNotFake: ['queueMicrotask', 'nextTick'] });
    const client = new DeferredClient({ catalogue: { lang: 'en', messages: MESSAGES } });
    const field = accountField(client);
    const options = field.options;
    if (options === null) {
      throw new Error('account has no remote options');
    }
    const fixture = await render(field, client);
    const element: HTMLElement = fixture.nativeElement;
    const trigger = element.querySelector<HTMLButtonElement>('phx-select .trigger');
    if (trigger === null) {
      throw new Error('no select trigger');
    }

    trigger.click();
    fixture.detectChanges();
    expect(client.callsOf('keel.account.options').map((call) => call.params)).toEqual([
      { scope: SCOPE, limit: OPTIONS_LIMIT },
    ]);
    expect(options.loading()).toBe(true);
    expect(trigger.getAttribute('aria-busy')).toBe('true');
    client.reply(page(['aaa'], false));
    fixture.detectChanges();
    expect(options.loading()).toBe(false);
    expect(optionLabels()).toEqual(['AAA']);

    const search = popup().querySelector<HTMLInputElement>('.search__input');
    if (search === null) {
      throw new Error('no search input');
    }
    search.value = 'acme';
    search.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    expect(client.callsOf('keel.account.options')).toHaveLength(1);
    jest.advanceTimersByTime(DEBOUNCE - 1);
    expect(client.callsOf('keel.account.options')).toHaveLength(1);
    jest.advanceTimersByTime(1);
    fixture.detectChanges();
    const calls = client.callsOf('keel.account.options');
    expect(calls).toHaveLength(2);
    expect(calls[1].params).toEqual({ search: 'acme', scope: SCOPE, limit: OPTIONS_LIMIT });
    expect(options.loading()).toBe(true);

    client.reply(page(['acme-1', 'acme-2'], true));
    fixture.detectChanges();
    expect(options.loading()).toBe(false);
    expect(options.more()).toBe(true);
    expect(optionLabels()).toEqual(['ACME-1', 'ACME-2']);

    const more = popup().querySelector<HTMLButtonElement>('.more-bar button');
    expect(more?.textContent?.trim()).toBe('Load more');
    more?.click();
    fixture.detectChanges();
    expect(client.callsOf('keel.account.options')).toHaveLength(3);
    expect(client.callsOf('keel.account.options')[2].params).toEqual({
      search: 'acme',
      scope: SCOPE,
      limit: OPTIONS_LIMIT,
      cursor: 'acme-2',
    });
    client.reply(page(['acme-3'], false));
    fixture.detectChanges();
    expect(options.more()).toBe(false);
    expect(optionLabels()).toEqual(['ACME-1', 'ACME-2', 'ACME-3']);
    expect(popup().querySelector('.more-bar')).toBeNull();

    jest.advanceTimersByTime(DEBOUNCE);
    expect(client.callsOf('keel.account.options')).toHaveLength(3);
    fixture.destroy();
  });

  it('choosing an answered option writes its value and the trigger keeps the label', async () => {
    const client = new KeelMockClient({
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: { 'keel.account.options': page(['acme-1'], false) },
    });
    const field = accountField(client);
    const fixture = await render(field, client);
    const element: HTMLElement = fixture.nativeElement;
    element.querySelector<HTMLButtonElement>('phx-select .trigger')?.click();
    fixture.detectChanges();
    popup().querySelector<HTMLElement>('[role=option]')?.click();
    fixture.detectChanges();
    expect(field.control.value).toBe('acme-1');
    expect(element.querySelector('phx-select .trigger')?.textContent?.trim()).toBe('ACME-1');
    fixture.destroy();
  });

  it('a form built without a client has no remote options and renders the select empty', async () => {
    const field = buildForm(EDIT, { params: SCOPE }).field('account');
    if (field === undefined) {
      throw new Error('no field account');
    }
    expect(field.options).toBeNull();
    const client = new KeelMockClient({ catalogue: { lang: 'en', messages: MESSAGES } });
    const fixture = await render(field, client);
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector('phx-select')).not.toBeNull();
    expect(client.calls).toHaveLength(0);
    fixture.destroy();
  });

  it('optionsQuery omits an empty search, an empty scope and a missing cursor like the wire type', () => {
    expect(optionsQuery('', {})).toEqual({ limit: 20 });
    expect(optionsQuery('ac', { zone: 'z' }, 'c')).toEqual({
      search: 'ac',
      scope: { zone: 'z' },
      limit: 20,
      cursor: 'c',
    });
  });

  it('toSelectOption keeps hint and group and drops an icon phoenix does not know', () => {
    expect(toSelectOption({ value: 'a', label: 'A', hint: 'h', icon: 'user', group: 'g' })).toEqual(
      { value: 'a', label: 'A', hint: 'h', icon: 'user', group: 'g' },
    );
    expect(toSelectOption({ value: 'a', label: 'A', icon: 'no-such-icon', hint: null })).toEqual({
      value: 'a',
      label: 'A',
    });
  });

  it('replace drops a pending page and its choices are searched in place from then on', () => {
    const client = new DeferredClient();
    const options = new RemoteOptions(client, 'keel.account.options', {});
    options.search('x');
    expect(options.loading()).toBe(true);
    options.search('');
    options.replace([
      { value: 'r', label: 'Red' },
      { value: 'b', label: 'Blue' },
    ]);
    expect(options.loading()).toBe(false);
    expect(options.choices().map((choice) => choice.value)).toEqual(['r', 'b']);
    expect(options.more()).toBe(false);

    options.loadMore();
    options.search('BL');
    expect(options.choices().map((choice) => choice.value)).toEqual(['b']);
    options.refresh();
    expect(options.choices().map((choice) => choice.value)).toEqual(['b']);
    options.search('');
    expect(options.choices().map((choice) => choice.value)).toEqual(['r', 'b']);
    expect(client.calls).toHaveLength(2);
    options.destroy();
  });

  it('a failed answer is kept on failure and leaves the choices', () => {
    const client = new DeferredClient();
    const options = new RemoteOptions(client, 'keel.account.options', {});
    options.search('x');
    client.reply(page(['r'], false));
    options.search('y');
    client.reply({
      ok: false,
      error: { code: 'forbidden', key: 'keel.error.forbidden' },
    });
    expect(options.loading()).toBe(false);
    expect(options.failure()?.code).toBe('forbidden');
    expect(options.choices()).toEqual([{ value: 'r', label: 'R' }]);
    options.destroy();
  });
});

describe('a value the options do not hold yet', () => {
  it('is looked up once by its own value and labelled from the answer', () => {
    const client = new KeelMockClient({
      answers: { 'keel.account.options': page(['acme-1'], false) },
    });
    const options = new RemoteOptions(client, 'keel.account.options', SCOPE);
    options.resolve('acme-1');
    options.resolve('acme-1');
    const calls = client.callsOf('keel.account.options');
    expect(calls).toHaveLength(1);
    expect(calls[0]?.params).toEqual({
      limit: OPTIONS_LIMIT,
      search: 'acme-1',
      scope: SCOPE,
      values: ['acme-1'],
    });
    expect(options.options()).toEqual([{ value: 'acme-1', label: 'ACME-1' }]);
  });

  it('a function that answers on values labels the chosen value', () => {
    class ValuesClient extends KeelMockClient {
      override call<T = unknown>(
        func: string,
        params: unknown = {},
        options: CallOptions = {},
      ): Observable<Envelope<T>> {
        this.calls.push({ func, params, options });
        const values = (params as { values?: string[] }).values ?? [];
        return new Observable<Envelope>((subscriber) => {
          subscriber.next(page(values, false));
          subscriber.complete();
        }) as Observable<Envelope<T>>;
      }
    }
    const client = new ValuesClient();
    const options = new RemoteOptions(client, 'keel.account.options', SCOPE);
    options.resolve('acme-1');
    expect(options.options()).toEqual([{ value: 'acme-1', label: 'ACME-1' }]);
  });

  it('a value the options already hold costs no request', () => {
    const client = new KeelMockClient();
    const options = new RemoteOptions(client, 'keel.account.options', SCOPE);
    options.replace([{ value: 'acme-1', label: 'Acme' }]);
    options.resolve('acme-1');
    expect(client.callsOf('keel.account.options')).toHaveLength(0);
    expect(options.options()).toEqual([{ value: 'acme-1', label: 'Acme' }]);
  });

  it('a failed lookup leaves the value without a label and the options usable', () => {
    const client = new KeelMockClient({
      answers: {
        'keel.account.options': errorEnvelope({ code: 'forbidden', key: 'keel.error.forbidden' }),
      },
    });
    const options = new RemoteOptions(client, 'keel.account.options', SCOPE);
    expect(() => options.resolve('acme-1')).not.toThrow();
    expect(options.options()).toEqual([]);
    options.replace([{ value: 'r', label: 'R' }]);
    expect(options.options()).toEqual([{ value: 'r', label: 'R' }]);
  });
});

const RECORD: Descriptor = {
  keel: 1,
  name: 'dns.record.create',
  module: 'dns',
  kind: 'form',
  mode: 'write',
  access: { level: 'user' },
  params: {
    type: 'object',
    properties: {
      type: { type: 'string' },
      value: {
        type: 'string',
        'x-keel': {
          optionsBy: {
            field: 'type',
            cases: { A: 'host.address.options', AAAA: 'host.address.options6' },
          },
        },
      },
    },
  },
  result: { type: 'object' },
};

function record(
  client: KeelClient,
  values: Record<string, unknown>,
): { form: KeelForm; field: FormField } {
  const form = buildForm(RECORD, { client, values });
  const field = form.field('value');
  if (field === undefined) {
    throw new Error('no field value');
  }
  return { form, field };
}

function switchedOptions(field: FormField): RemoteOptions {
  const switched = field.switched?.current();
  if (!switched) {
    throw new Error('the field is not switched to a select');
  }
  return switched.options;
}

describe('options chosen by a sibling value', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('draws a select for a value with a case and a text field otherwise, keeping the text', async () => {
    const client = new DeferredClient();
    const { form, field } = record(client, { type: 'MX', value: 'mail.example.com' });
    const fixture = await render(field, client);
    const element: HTMLElement = fixture.nativeElement;
    const input = () => element.querySelector<HTMLInputElement>('phx-input input');
    const trigger = () => element.querySelector('phx-select .trigger');
    const asked = () => client.calls.map((call) => call.func);
    const choose = async (type: string): Promise<void> => {
      form.group.controls['type']?.setValue(type);
      fixture.detectChanges();
      await fixture.whenStable();
    };
    await fixture.whenStable();
    expect(input()?.value).toBe('mail.example.com');
    expect(trigger()).toBeNull();
    expect(asked()).toEqual([]);

    await choose('A');
    expect(input()).toBeNull();
    expect(trigger()?.textContent?.trim()).toBe('mail.example.com');
    expect(asked()).toEqual(['host.address.options']);

    await choose('AAAA');
    expect(asked()).toEqual(['host.address.options', 'host.address.options6']);

    await choose('MX');
    expect(trigger()).toBeNull();
    expect(input()?.value).toBe('mail.example.com');
    expect(field.control.value).toBe('mail.example.com');
    form.destroy();
  });

  it('drops what the function of the former case has not answered yet', () => {
    const client = new DeferredClient();
    const { form, field } = record(client, { type: 'A' });
    const former = switchedOptions(field);
    former.search('');
    form.group.controls['type']?.setValue('AAAA');
    const next = switchedOptions(field);
    next.search('');
    client.reply(page(['2001:db8::1'], false));
    expect(next.options().map((option) => option.value)).toEqual(['2001:db8::1']);
    expect(former.options()).toEqual([]);
    expect(() => client.reply(page(['192.0.2.1'], false))).toThrow('no call is waiting');
    form.destroy();
  });

  it('shows a saved value outside the first page as itself until the values answer names it', async () => {
    const client = new DeferredClient();
    const { form, field } = record(client, { type: 'A', value: '198.51.100.7' });
    const fixture = await render(field, client);
    const trigger = () =>
      (fixture.nativeElement as HTMLElement)
        .querySelector('phx-select .trigger')
        ?.textContent?.trim();
    expect(trigger()).toBe('198.51.100.7');
    expect(client.calls.map((call) => call.params)).toEqual([
      { limit: OPTIONS_LIMIT, search: '198.51.100.7', values: ['198.51.100.7'] },
    ]);
    client.reply({
      ok: true,
      data: { data: [{ value: '198.51.100.7', label: '198.51.100.7 on eth1' }], more: false },
      meta: { requestId: 'req-options' },
    });
    fixture.detectChanges();
    expect(trigger()).toBe('198.51.100.7 on eth1');
    form.destroy();
  });

  it('keeps showing the saved value itself when the server refuses the lookup', async () => {
    const client = new DeferredClient();
    const { form, field } = record(client, { type: 'A', value: '198.51.100.7' });
    const fixture = await render(field, client);
    client.reply({ ok: false, error: { code: 'forbidden', key: 'keel.error.forbidden' } });
    fixture.detectChanges();
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector('phx-select .trigger')?.textContent?.trim()).toBe('198.51.100.7');
    form.destroy();
  });

  it('keeps a chosen value among the options through a later search', () => {
    const client = new DeferredClient();
    const { form, field } = record(client, { type: 'A' });
    const options = switchedOptions(field);
    options.search('');
    client.reply(page(['a', 'b'], false));
    field.control.setValue('a');
    options.search('b');
    client.reply(page(['b'], false));
    expect(options.options().map((option) => option.value)).toEqual(['b', 'a']);
    expect(client.calls).toHaveLength(2);
    form.destroy();
  });
});

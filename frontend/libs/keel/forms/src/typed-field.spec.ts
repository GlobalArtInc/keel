import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import {
  CHOICES_KEY,
  KeelFieldComponent,
  OPTIONS_LIMIT,
  buildForm,
  type FormField,
  type KeelForm,
} from '@globalart/keel/forms';
import type { Choices, Descriptor, Envelope } from '@globalart/keel/meta';
import { KeelMockClient } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { Subject, type Observable } from 'rxjs';

const MESSAGES = {
  demo: { record: { type: 'Type', ip: 'Address', value: 'Value', zone: 'Zone' } },
  keel: { form: { choices: 'Show the suggestions' } },
};

const ADDRESSES: Envelope<Choices> = {
  ok: true,
  data: {
    data: [
      { value: '192.0.2.10', label: '192.0.2.10', hint: 'eth0' },
      { value: '198.51.100.7', label: '198.51.100.7', hint: 'eth1' },
    ],
    more: false,
  },
  meta: { requestId: 'req-options' },
};

const RECORD: Descriptor = {
  keel: 1,
  name: 'demo.record.create',
  module: 'demo',
  kind: 'form',
  mode: 'write',
  access: { level: 'user' },
  params: {
    type: 'object',
    properties: {
      type: { type: 'string' },
      ip: { type: 'string', 'x-keel': { check: 'ipv4', options: 'demo.address.options' } },
      value: {
        type: 'string',
        'x-keel': {
          checkBy: { field: 'type', cases: { A: 'ipv4' } },
          optionsBy: { field: 'type', cases: { A: 'demo.address.options' } },
        },
      },
      zone: { type: 'string', 'x-keel': { options: 'demo.address.options' } },
    },
  },
  result: { type: 'object' },
};

interface Rendered {
  client: KeelMockClient;
  form: KeelForm;
  field: FormField;
  fixture: ComponentFixture<KeelFieldComponent>;
  host: HTMLElement;
}

async function render(name: string, values: Record<string, unknown>): Promise<Rendered> {
  const client = new KeelMockClient({
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: { 'demo.address.options': ADDRESSES },
  });
  TestBed.configureTestingModule({
    imports: [KeelFieldComponent],
    providers: [providePhoenixIcons(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelI18n).load('en');
  const form = buildForm(RECORD, { client, values });
  const field = form.field(name);
  if (field === undefined) {
    throw new Error(`no field ${name}`);
  }
  const fixture = TestBed.createComponent(KeelFieldComponent);
  fixture.componentRef.setInput('field', field);
  fixture.detectChanges();
  await fixture.whenStable();
  return { client, form, field, fixture, host: fixture.nativeElement };
}

async function settle(fixture: ComponentFixture<KeelFieldComponent>): Promise<void> {
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
}

function inputOf(host: HTMLElement): HTMLInputElement {
  const input = host.querySelector<HTMLInputElement>('phx-input input');
  if (input === null) {
    throw new Error('no text input');
  }
  return input;
}

function listButton(host: HTMLElement): HTMLButtonElement | null {
  const label = MESSAGES.keel.form.choices;
  return host.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
}

function rows(): HTMLButtonElement[] {
  return [...document.querySelectorAll<HTMLButtonElement>('.cdk-overlay-container [role=option]')];
}

function press(target: HTMLElement, key: string): void {
  target.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }));
}

describe('a field that offers values and takes a typed one', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('is a text field with a list button that keeps the text and asks nothing', async () => {
    const { client, field, fixture, host } = await render('ip', { ip: '203.0.113.7' });
    expect(host.querySelector('phx-select')).toBeNull();
    expect(inputOf(host).value).toBe('203.0.113.7');
    expect(listButton(host)).not.toBeNull();
    expect(CHOICES_KEY).toBe('keel.form.choices');

    inputOf(host).value = '203.0.113.8';
    inputOf(host).dispatchEvent(new Event('input'));
    await settle(fixture);
    expect(field.control.value).toBe('203.0.113.8');
    expect(client.calls).toHaveLength(0);
  });

  it('lists every value with its hint although another one is typed', async () => {
    const { client, fixture, host } = await render('ip', { ip: '203.0.113.7' });
    listButton(host)?.click();
    await settle(fixture);
    expect(client.calls.map((call) => call.params)).toEqual([{ limit: OPTIONS_LIMIT }]);
    expect(rows().map((row) => row.querySelector('.option__label')?.textContent)).toEqual([
      '192.0.2.10',
      '198.51.100.7',
    ]);
    expect(rows().map((row) => row.querySelector('.option__hint')?.textContent)).toEqual([
      'eth0',
      'eth1',
    ]);
    expect(rows().map((row) => row.getAttribute('aria-selected'))).toEqual(['false', 'false']);
  });

  it('a chosen row sets the value, closes the list and returns to the input', async () => {
    const { field, fixture, host } = await render('ip', { ip: '192.0.2.10' });
    listButton(host)?.click();
    await settle(fixture);
    expect(rows()[0]?.getAttribute('aria-selected')).toBe('true');
    rows()[1]?.click();
    await settle(fixture);
    expect(field.control.value).toBe('198.51.100.7');
    expect(field.control.dirty).toBe(true);
    expect(field.control.touched).toBe(true);
    expect(inputOf(host).value).toBe('198.51.100.7');
    expect(rows()).toHaveLength(0);
    expect(document.activeElement).toBe(inputOf(host));
  });

  it('opens on arrow down and closes on escape', async () => {
    const { fixture, host } = await render('ip', {});
    press(inputOf(host), 'ArrowDown');
    await settle(fixture);
    expect(rows()).toHaveLength(2);
    press(inputOf(host), 'Escape');
    await settle(fixture);
    expect(rows()).toHaveLength(0);
  });

  it('draws the loader under the list for the next page only, not for a reload', async () => {
    const { client, fixture, host } = await render('ip', {});
    const asked: Subject<Envelope<Choices>>[] = [];
    jest.spyOn(client, 'call').mockImplementation(<T>() => {
      const answer = new Subject<Envelope<Choices>>();
      asked.push(answer);
      return answer as unknown as Observable<Envelope<T>>;
    });
    const answer = async (): Promise<void> => {
      asked.at(-1)?.next({
        ok: true,
        data: { data: [{ value: `192.0.2.${asked.length}`, label: 'eth' }], more: true },
        meta: { requestId: 'req-page' },
      });
      asked.at(-1)?.complete();
      await settle(fixture);
    };
    const inField = (): Element | null => host.querySelector('phx-input .field__suffix phx-loader');
    const underList = (): Element | null =>
      document.querySelector('.cdk-overlay-container .more phx-loader');
    const nextPage = (): HTMLButtonElement | null =>
      document.querySelector<HTMLButtonElement>('.cdk-overlay-container .more button');

    listButton(host)?.click();
    await settle(fixture);
    expect(document.querySelector('.cdk-overlay-container .empty')?.textContent?.trim()).toBe(
      'Loading',
    );
    expect(inField()).not.toBeNull();
    await answer();

    press(inputOf(host), 'Escape');
    await settle(fixture);
    listButton(host)?.click();
    await settle(fixture);
    expect(rows()).toHaveLength(1);
    expect(inField()).not.toBeNull();
    expect(underList()).toBeNull();
    expect(nextPage()?.disabled).toBe(true);
    await answer();

    nextPage()?.click();
    await settle(fixture);
    expect(underList()).not.toBeNull();
    await answer();
    expect(underList()).toBeNull();
    expect(nextPage()?.disabled).toBe(false);
  });

  it('options without a check stay a select', async () => {
    const { host } = await render('zone', {});
    expect(host.querySelector('phx-select')).not.toBeNull();
    expect(listButton(host)).toBeNull();
  });

  it('a record value loses the button for MX and gets it back for A, the text staying', async () => {
    const { client, form, fixture, host } = await render('value', {
      type: 'A',
      value: '203.0.113.7',
    });
    const choose = async (type: string): Promise<void> => {
      form.group.controls['type']?.setValue(type);
      await settle(fixture);
    };
    expect(listButton(host)).not.toBeNull();
    await choose('MX');
    expect(listButton(host)).toBeNull();
    expect(inputOf(host).value).toBe('203.0.113.7');
    await choose('A');
    expect(listButton(host)).not.toBeNull();
    expect(inputOf(host).value).toBe('203.0.113.7');
    expect(client.calls).toHaveLength(0);
    form.destroy();
  });
});

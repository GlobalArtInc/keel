import { ApplicationRef, signal } from '@angular/core';
import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { KeelBoot, KeelClient, KeelI18n } from '@globalart/keel/client';
import {
  CONTROLS,
  KeelFieldComponent,
  applyAnswer,
  bodyOf,
  buildForm,
  type FormField,
} from '@globalart/keel/forms';
import type { Control, Descriptor } from '@globalart/keel/meta';
import { KeelMockClient } from '@globalart/keel/testing';
import { PhxDatetimeFieldComponent, providePhoenixIcons } from '@globalart/phoenix-ui';
import { By } from '@angular/platform-browser';

const MESSAGES = {
  demo: {
    note: {
      value: 'Value',
      'value.hint': 'How the value is used',
      'value.hint.A': 'IPv4 address only',
      'value.placeholder': 'Type here',
      'value.on': 'Switched on',
      'value.off': 'Switched off',
      'value.dns': 'DNS',
      'value.mail': 'Mail',
      'value.web': 'Web',
      'value.host': 'Server',
      'value.port': 'Port',
      page: { main: 'Main' },
      column: { kind: 'Kind', host: 'Host', ttl: 'TTL' },
      'kind.mail': 'Mail server',
    },
    brand: { hue: 'Hue', 'hue.empty': 'From the product', chroma: 'Chroma' },
  },
  keel: { schema: { required: 'Required' } },
  phx: { unlimited: 'No limit' },
};

const COMPONENT: Record<Control, string> = {
  input: 'phx-input',
  password: 'phx-password',
  select: 'phx-select',
  toggle: 'phx-toggle',
  switcher: 'phx-switcher',
  slider: 'phx-slider',
  date: 'phx-date-field',
  time: 'phx-time-field',
  file: 'phx-file-field',
  list: 'phx-list-field',
  code: 'phx-code-editor',
  tags: 'phx-tags-field',
  key_value: 'phx-key-value-field',
  transfer: 'phx-transfer-list',
  matrix: 'keel-matrix',
  textarea: 'phx-input textarea',
  checkbox: 'phx-checkbox',
};

const SCHEMAS: Partial<Record<Control, Record<string, unknown>>> = {
  list: { type: 'array', items: { type: 'object', properties: { host: { type: 'string' } } } },
  switcher: { type: 'string', enum: ['on', 'off'] },
  key_value: { type: 'object', additionalProperties: { type: 'string' } },
  transfer: { type: 'array', items: { type: 'string', enum: ['dns', 'mail', 'web'] } },
  matrix: {
    type: 'array',
    items: {
      type: 'object',
      properties: { name: { type: 'string', 'x-ui': { key: true } }, read: { type: 'boolean' } },
    },
  },
};

function descriptorWith(property: Record<string, unknown>, required = false): Descriptor {
  return {
    keel: 1,
    name: 'demo.note.edit',
    module: 'demo',
    kind: 'form',
    mode: 'write',
    access: { level: 'user' },
    params: {
      type: 'object',
      properties: { value: property },
      required: required ? ['value'] : [],
    },
    result: { type: 'object' },
    ui: { title: 'demo.note.edit.title', pages: [{ id: 'main', fields: ['value'] }] },
  };
}

function fieldOf(
  property: Record<string, unknown>,
  values: Record<string, unknown> = {},
  required = false,
): FormField {
  const field = buildForm(descriptorWith(property, required), { values }).field('value');
  if (field === undefined) {
    throw new Error('the synthetic descriptor has no field value');
  }
  return field;
}

function brandFieldOf(name: string): FormField {
  const descriptor: Descriptor = {
    ...descriptorWith({}),
    name: 'demo.brand.set',
    params: {
      type: 'object',
      properties: {
        hue: { type: ['integer', 'null'], minimum: 0, maximum: 359 },
        chroma: { type: ['number', 'null'], minimum: 0, maximum: 0.4 },
      },
    },
    ui: { title: 'demo.brand.set.title', pages: [{ id: 'main', fields: ['hue', 'chroma'] }] },
  };
  const field = buildForm(descriptor).field(name);
  if (field === undefined) {
    throw new Error(`the brand descriptor has no field ${name}`);
  }
  return field;
}

async function render(
  field: FormField,
  client = new KeelMockClient({ catalogue: { lang: 'en', messages: MESSAGES } }),
): Promise<ComponentFixture<KeelFieldComponent>> {
  TestBed.configureTestingModule({
    imports: [KeelFieldComponent],
    providers: [providePhoenixIcons(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelFieldComponent);
  fixture.componentRef.setInput('field', field);
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
  return fixture;
}

function typeInto(input: HTMLInputElement | undefined, text: string): void {
  if (input === undefined) {
    throw new Error('no input to type into');
  }
  input.value = text;
  input.dispatchEvent(new Event('input'));
}

function commitText(
  fixture: ComponentFixture<KeelFieldComponent>,
  input: HTMLInputElement | null,
  text: string,
): void {
  if (input === null) {
    throw new Error('no input to type into');
  }
  input.value = text;
  for (const type of ['input', 'change', 'blur']) {
    input.dispatchEvent(new Event(type, { bubbles: type !== 'blur' }));
    fixture.detectChanges();
  }
}

function button(fixture: ComponentFixture<KeelFieldComponent>, label: string): HTMLButtonElement {
  const found = [...element(fixture).querySelectorAll<HTMLButtonElement>('button')].find(
    (candidate) =>
      candidate.getAttribute('aria-label') === label || candidate.textContent?.trim() === label,
  );
  if (found === undefined) {
    throw new Error(`no button ${label}`);
  }
  return found;
}

function checkbox(fixture: ComponentFixture<KeelFieldComponent>, side: string, label: string) {
  const group = [...element(fixture).querySelectorAll('phx-transfer-list section')].find(
    (section) => section.querySelector('.side__heading')?.textContent?.trim() === side,
  );
  return [...(group?.querySelectorAll<HTMLLabelElement>('phx-checkbox label') ?? [])]
    .find((candidate) => candidate.textContent?.trim() === label)
    ?.querySelector<HTMLInputElement>('input');
}

function labelsOf(fixture: ComponentFixture<KeelFieldComponent>, side: string): string[] {
  const group = [...element(fixture).querySelectorAll('phx-transfer-list section')].find(
    (section) => section.querySelector('.side__heading')?.textContent?.trim() === side,
  );
  return [...(group?.querySelectorAll('phx-checkbox label') ?? [])].map(
    (label) => label.textContent?.trim() ?? '',
  );
}

function element(fixture: ComponentFixture<KeelFieldComponent>): HTMLElement {
  return fixture.nativeElement;
}

const LIST_PROPERTY = {
  type: 'array',
  maxItems: 3,
  items: {
    type: 'object',
    properties: {
      kind: { type: 'string', enum: ['web', 'mail'] },
      host: { type: 'string' },
      ttl: { type: 'integer', minimum: 60, default: 3600 },
    },
    required: ['kind', 'host'],
  },
  'x-ui': { control: 'list' },
};

const LIST_ROWS = [
  { kind: 'web', host: 'a', ttl: 60 },
  { kind: 'mail', host: 'b', ttl: 120 },
];

function listRowsOf(): Record<string, unknown>[] {
  return LIST_ROWS.map((row) => ({ ...row }));
}

function wire(value: unknown): unknown {
  return JSON.parse(JSON.stringify(value));
}

async function settle(fixture: ComponentFixture<KeelFieldComponent>): Promise<void> {
  fixture.detectChanges();
  TestBed.inject(ApplicationRef).tick();
  await fixture.whenStable();
  await new Promise((done) => setTimeout(done));
  fixture.detectChanges();
  TestBed.inject(ApplicationRef).tick();
}

function listRows(fixture: ComponentFixture<KeelFieldComponent>): HTMLElement[] {
  return [...element(fixture).querySelectorAll<HTMLElement>('phx-list-field .body .row')];
}

function overlayOf<T extends HTMLElement>(selector: string): T {
  const found = document.querySelector<T>(`.cdk-overlay-container ${selector}`);
  if (found === null) {
    throw new Error(`no ${selector} in the overlay`);
  }
  return found;
}

describe('keel-field', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('renders each of the sixteen controls on a phx-form-row with the translated label', async () => {
    for (const control of CONTROLS) {
      const schema = SCHEMAS[control] ?? { type: 'string' };
      const fixture = await render(fieldOf({ ...schema, 'x-ui': { control } }));
      const row = element(fixture).querySelector('phx-form-row');
      expect(row).not.toBeNull();
      expect(row?.querySelector('.label__text')?.textContent).toBe('Value');
      expect(row?.querySelector(COMPONENT[control])).not.toBeNull();
      TestBed.resetTestingModule();
    }
  });

  it('a group renders its parts with labels of their own and an error under the right one', async () => {
    const field = fieldOf({
      type: 'object',
      properties: { host: { type: 'string' }, port: { type: 'integer' } },
      required: ['host', 'port'],
    });
    const fixture = await render(field);
    const group = element(fixture).querySelector(':scope > [role="group"]');
    const title = group?.querySelector('.group__title');
    expect(title?.textContent?.trim()).toBe('Value');
    expect(group?.getAttribute('aria-labelledby')).toBe(title?.id);
    const parts = [...element(fixture).querySelectorAll<HTMLElement>('keel-field')];
    expect(parts.map((part) => part.querySelector('.label__text')?.textContent)).toEqual([
      'Server',
      'Port',
    ]);

    const [host, port] = parts;
    typeInto(host.querySelector('input') ?? undefined, 'mail.example.org');
    field.parts[1].control.markAsTouched();
    await settle(fixture);
    expect(port.querySelector('phx-field-error')?.textContent).toContain('Required');
    expect(host.querySelector('phx-field-error')).toBeNull();
    expect(group?.querySelector(':scope > phx-field-error')).toBeNull();

    fixture.componentRef.setInput('alone', true);
    fixture.detectChanges();
    expect(group?.querySelector('.group__title')).toBeNull();
    expect(group?.getAttribute('aria-label')).toBe('Value');
  });

  it('the help is text beside the control that is tied to it, with no question mark and no popover', async () => {
    const fixture = await render(
      fieldOf({
        type: 'string',
        'x-ui': { help: 'demo.note.value.hint', placeholder: 'demo.note.value.placeholder' },
      }),
    );
    const help = element(fixture).querySelector('.help');
    expect(help?.textContent).toBe('How the value is used');
    expect(element(fixture).querySelector('phx-field-hint')).toBeNull();
    const input = element(fixture).querySelector('phx-input input');
    expect(input?.getAttribute('placeholder')).toBe('Type here');
    expect(input?.getAttribute('aria-describedby')).toBe(help?.id);
  });

  it('the help stays tied to the control next to the message of an error', async () => {
    const field = fieldOf({ type: 'string', 'x-ui': { help: 'demo.note.value.hint' } }, {}, true);
    const fixture = await render(field);
    const input = (): Element | null => element(fixture).querySelector('phx-input input');
    const settle = async (): Promise<void> => {
      fixture.detectChanges();
      await fixture.whenStable();
      await new Promise((resolve) => setTimeout(resolve));
    };
    const helpId = element(fixture).querySelector('.help')?.id ?? '';
    expect(input()?.getAttribute('aria-describedby')).toBe(helpId);

    field.control.markAsTouched();
    await settle();
    const described = input()?.getAttribute('aria-describedby')?.split(' ') ?? [];
    expect(described).toHaveLength(2);
    expect(described).toContain(helpId);
    const errorId = described.find((id) => id !== helpId) ?? '';
    expect(element(fixture).querySelector(`phx-field-error[id="${errorId}"]`)).not.toBeNull();
  });

  it('the help of a field that draws its own caption stands in the same place and is tied to the control', async () => {
    const fixture = await render(
      fieldOf({ type: 'boolean', 'x-ui': { help: 'demo.note.value.hint' } }),
    );
    const help = element(fixture).querySelector('.cell > .help');
    expect(help?.textContent).toBe('How the value is used');
    expect(
      element(fixture).querySelector('phx-toggle input')?.getAttribute('aria-describedby'),
    ).toBe(help?.id);
    expect(element(fixture).querySelector('phx-field-hint')).toBeNull();
  });

  it('the help of a transfer list is tied to the list itself', async () => {
    const fixture = await render(
      fieldOf({
        type: 'array',
        items: { type: 'string', enum: ['dns', 'mail', 'web'] },
        'x-ui': { control: 'transfer', help: 'demo.note.value.hint' },
      }),
    );
    const help = element(fixture).querySelector('.cell > .help');
    expect(help?.textContent).toBe('How the value is used');
    expect(
      element(fixture).querySelector('phx-transfer-list')?.getAttribute('aria-describedby'),
    ).toBe(help?.id);
  });

  it('a field without help has no help text and no tie to it', async () => {
    const fixture = await render(fieldOf({ type: 'string' }));
    expect(element(fixture).querySelector('.help')).toBeNull();
    expect(
      element(fixture).querySelector('phx-input input')?.hasAttribute('aria-describedby'),
    ).toBe(false);
  });

  it('a textarea is a multiline input three lines high that keeps the limit of the schema', async () => {
    const field = fieldOf({ type: 'string', maxLength: 5, 'x-ui': { control: 'textarea' } });
    const fixture = await render(field);
    const textarea = element(fixture).querySelector<HTMLTextAreaElement>('phx-input textarea');
    expect(textarea?.rows).toBe(3);
    field.control.setValue('one\ntwo');
    expect(field.control.valid).toBe(false);
    field.control.setValue('one');
    expect(field.control.valid).toBe(true);
  });

  it('help comes from a member of the read answer, falls back to the static one when it is empty and never runs as markup', async () => {
    const descriptor = descriptorWith({
      type: 'string',
      'x-ui': { helpFrom: 'note', help: 'demo.note.value.hint' },
    });
    const form = buildForm(descriptor, { values: { note: 'Default 10' } });
    const field = form.field('value');
    if (field === undefined) {
      throw new Error('the synthetic descriptor has no field value');
    }
    const fixture = await render(field);
    const help = (): string | null => element(fixture).querySelector('.help')?.textContent ?? null;
    expect(help()).toBe('Default 10');

    applyAnswer(form, { values: { note: 'In use: 3' } });
    fixture.detectChanges();
    expect(help()).toBe('In use: 3');

    applyAnswer(form, { values: { note: '' } });
    fixture.detectChanges();
    expect(help()).toBe('How the value is used');

    applyAnswer(form, { values: { note: '<img src=x onerror=alert(1)>' } });
    fixture.detectChanges();
    expect(help()).toBe('<img src=x onerror=alert(1)>');
    expect(element(fixture).querySelector('.help')?.children).toHaveLength(0);
  });

  it('a hint with checkBy follows the value of its source field and falls back to the general hint', async () => {
    const descriptor: Descriptor = {
      ...descriptorWith({}),
      params: {
        type: 'object',
        properties: {
          type: { type: 'string' },
          value: {
            type: 'string',
            'x-keel': { checkBy: { field: 'type', cases: { A: 'ipv4' } } },
            'x-ui': { help: 'demo.note.value.hint' },
          },
        },
        required: [],
      },
    };
    const form = buildForm(descriptor, { values: { type: 'A' } });
    const field = form.field('value');
    if (field === undefined) {
      throw new Error('the synthetic descriptor has no field value');
    }
    const fixture = await render(field);
    expect(fixture.componentInstance['help']()).toBe('IPv4 address only');
    form.group.controls['type'].setValue('MX');
    fixture.detectChanges();
    expect(fixture.componentInstance['help']()).toBe('How the value is used');
  });

  it('a required field marks its row and a plain one does not', async () => {
    const marked = await render(fieldOf({ type: 'string' }, {}, true));
    expect(element(marked).querySelector('phx-form-row .label__asterisk')).not.toBeNull();
    TestBed.resetTestingModule();
    const plain = await render(fieldOf({ type: 'string' }));
    expect(element(plain).querySelector('phx-form-row .label__asterisk')).toBeNull();
  });

  it('a select without a control lists the enum with translated labels', async () => {
    const fixture = await render(
      fieldOf({ type: 'string', enum: ['on', 'off'] }, { value: 'off' }),
    );
    const trigger = element(fixture).querySelector('phx-select .trigger');
    expect(trigger?.textContent?.trim()).toBe('Switched off');
  });

  it('an optional choice that asks to be clearable is taken back and goes out as null', async () => {
    const property = {
      type: ['string', 'null'],
      'x-keel': { options: 'dns.zone.options' },
      'x-ui': { clearable: true },
    };
    const form = buildForm(descriptorWith(property), { values: { value: 'z1' } });
    const field = form.field('value');
    if (field === undefined) {
      throw new Error('no field value');
    }
    const fixture = await render(field);
    element(fixture).querySelector<HTMLButtonElement>('phx-select .clear')?.click();
    fixture.detectChanges();
    expect(field.control.value).toBeNull();
    expect(bodyOf(form)).toEqual({ value: null });
  });

  it('a choice has no cross unless it asks and is optional with options from a function', async () => {
    const type = ['string', 'null'];
    const options = { 'x-keel': { options: 'dns.zone.options' } };
    const asks = { 'x-ui': { clearable: true } };
    for (const [property, required] of [
      [{ type, ...options }, false],
      [{ type, enum: ['on', 'off'], ...asks }, false],
      [{ type, ...options, ...asks }, true],
    ] as const) {
      const fixture = await render(fieldOf(property, { value: 'on' }, required));
      expect(element(fixture).querySelector('phx-select .trigger')).not.toBeNull();
      expect(element(fixture).querySelector('phx-select .clear')).toBeNull();
      TestBed.resetTestingModule();
    }
  });

  it('a switcher offers the enum as radio buttons and writes the control', async () => {
    const field = fieldOf({ type: 'string', enum: ['on', 'off'], 'x-ui': { control: 'switcher' } });
    const fixture = await render(field);
    const buttons = element(fixture).querySelectorAll<HTMLButtonElement>('phx-switcher button');
    expect([...buttons].map((button) => button.textContent?.trim())).toEqual([
      'Switched on',
      'Switched off',
    ]);
    buttons[1].click();
    expect(field.control.value).toBe('off');
  });

  it('a slider carries a phx-number-field beside it and both write the control', async () => {
    const field = fieldOf(
      { type: ['integer', 'null'], minimum: 1, maximum: 10, 'x-ui': { control: 'slider' } },
      { value: 4 },
    );
    const fixture = await render(field);
    const slider = element(fixture).querySelector<HTMLInputElement>('phx-slider input[type=range]');
    const number = element(fixture).querySelector<HTMLInputElement>('phx-number-field input');
    expect(slider?.value).toBe('4');
    expect(number?.value).toBe('4');

    if (number === null) {
      throw new Error('no number field');
    }
    number.value = '7';
    number.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    expect(field.control.value).toBe(7);
    expect(field.control.dirty).toBe(true);
    expect(slider?.value).toBe('7');

    field.control.setValue(null);
    fixture.detectChanges();
    expect(number.value).toBe('No limit');
    expect(slider?.disabled).toBe(true);
  });

  it('a date field reads and writes the wire date', async () => {
    const field = fieldOf({ type: 'string', format: 'date' }, { value: '2026-09-13' });
    const fixture = await render(field);
    const input = element(fixture).querySelector<HTMLInputElement>('phx-date-field input');
    expect(input?.value).toBe('09/13/2026');

    if (input === null) {
      throw new Error('no date input');
    }
    input.value = '2026-10-01';
    input.dispatchEvent(new Event('input'));
    input.dispatchEvent(new Event('blur'));
    fixture.detectChanges();
    expect(field.control.value).toBe('2026-10-01');
    expect(field.control.touched).toBe(true);
  });

  it('a date typed over another one survives the change that comes before the blur', async () => {
    const field = fieldOf({ type: 'string', format: 'date' }, { value: '2026-09-13' });
    const fixture = await render(field);
    const input = element(fixture).querySelector<HTMLInputElement>('phx-date-field input');

    commitText(fixture, input, '2027-01-05');
    expect(field.control.value).toBe('2027-01-05');
    expect(input?.value).toBe('01/05/2027');
  });

  it('the same date typed again stays in the field and changes nothing', async () => {
    const field = fieldOf({ type: 'string', format: 'date' }, { value: '2026-09-13' });
    const fixture = await render(field);
    const input = element(fixture).querySelector<HTMLInputElement>('phx-date-field input');

    commitText(fixture, input, '2026-09-13');
    expect(field.control.value).toBe('2026-09-13');
    expect(input?.value).toBe('09/13/2026');
    expect(field.control.dirty).toBe(false);
  });

  it('a date-time field keeps its instant through the same events and takes a new day', async () => {
    const written = '2026-09-13T10:00:00Z';
    const field = fieldOf({ type: ['string', 'null'], format: 'date-time' }, { value: written });
    const fixture = await render(field);
    const date = element(fixture).querySelector<HTMLInputElement>('phx-date-field input');
    const time = element(fixture).querySelector<HTMLInputElement>('phx-time-field input');

    commitText(fixture, date, date?.value ?? '');
    commitText(fixture, time, time?.value ?? '');
    expect(field.control.value).toBe(written);
    expect(field.control.dirty).toBe(false);

    commitText(fixture, date, '2026-10-01');
    const before = new Date(written);
    const after = new Date(2026, 9, 1, before.getHours(), before.getMinutes());
    expect(field.control.value).toBe(after.toISOString().replace('.000Z', 'Z'));
  });

  it('a date field reads and shows dates in the language of the panel', async () => {
    const principal = signal({ lang: 'ru' });
    TestBed.configureTestingModule({
      providers: [{ provide: KeelBoot, useValue: { principal } }],
    });
    const field = fieldOf({ type: 'string', format: 'date' }, { value: '2026-09-13' });
    const fixture = await render(field);
    const input = element(fixture).querySelector<HTMLInputElement>('phx-date-field input');
    expect(input?.value).toBe('13.09.2026');

    typeInto(input ?? undefined, '05.01.2027');
    input?.dispatchEvent(new Event('blur'));
    fixture.detectChanges();
    expect(field.control.value).toBe('2027-01-05');
    expect(input?.value).toBe('05.01.2027');

    principal.set({ lang: 'en' });
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();
    expect(input?.value).toBe('01/05/2027');
  });

  it('a date-time field shows its day in the language of the panel', async () => {
    TestBed.configureTestingModule({
      providers: [{ provide: KeelBoot, useValue: { principal: signal({ lang: 'ru' }) } }],
    });
    const field = fieldOf(
      { type: ['string', 'null'], format: 'date-time' },
      { value: '2027-01-05T12:00:00Z' },
    );
    const fixture = await render(field);
    const input = element(fixture).querySelector<HTMLInputElement>('phx-datetime-field input');
    expect(input?.value).toBe('05.01.2027');
  });

  it('a date-time field takes its instant in UTC and writes it in UTC, empty being null', async () => {
    const field = fieldOf(
      { type: ['string', 'null'], format: 'date-time' },
      { value: '2026-09-13T10:00:00Z' },
    );
    const fixture = await render(field);
    const picker = fixture.debugElement.query(By.directive(PhxDatetimeFieldComponent));
    expect(picker).not.toBeNull();
    const instance = picker.componentInstance as PhxDatetimeFieldComponent;
    expect(instance.value()).toMatch(/^2026-09-13T\d{2}:00:00[+-]\d{2}:\d{2}$/);

    instance.change.emit('2026-10-01T14:30:00+02:00');
    expect(field.control.value).toBe('2026-10-01T12:30:00Z');
    instance.change.emit(null);
    expect(field.control.value).toBeNull();
  });

  it('a toggle shows its finding on a phx-field-error under the control', async () => {
    const field = fieldOf({ type: 'boolean', 'x-ui': { control: 'toggle' } }, {}, true);
    const fixture = await render(field);
    expect(element(fixture).querySelector('phx-field-error')).toBeNull();

    field.control.setValue(null);
    field.control.markAsTouched();
    fixture.detectChanges();
    expect(element(fixture).querySelector('phx-field-error .text')?.textContent?.trim()).toBe(
      'Required',
    );
    expect(element(fixture).querySelector('phx-toggle input')?.getAttribute('aria-invalid')).toBe(
      'true',
    );
  });

  it('a password with generate offers the generate control', async () => {
    const fixture = await render(
      fieldOf({ type: 'string', 'x-keel': { secret: true }, 'x-ui': { generate: true } }),
    );
    expect(element(fixture).querySelector('phx-password [icon="dices"]')).not.toBeNull();
    TestBed.resetTestingModule();
    const plain = await render(fieldOf({ type: 'string', 'x-keel': { secret: true } }));
    expect(element(plain).querySelector('phx-password [icon="dices"]')).toBeNull();
  });

  it('control file renders phx-file-field with accept and maxSize from x-keel.file', async () => {
    const field = fieldOf({
      type: 'string',
      'x-ui': { control: 'file' },
      'x-keel': { file: { maxBytes: 65536, types: ['image/svg+xml', 'image/png'] } },
    });
    expect(field.mapping).toEqual({
      component: 'phx-file-field',
      accept: ['image/svg+xml', 'image/png'],
      maxSize: 65536,
      preset: null,
    });
    const fixture = await render(field);
    const file = element(fixture).querySelector('phx-file-field');
    expect(file).not.toBeNull();
    const input = element(fixture).querySelector<HTMLInputElement>(
      'phx-file-field input[type=file]',
    );
    expect(input?.getAttribute('accept')).toBe('image/svg+xml,image/png');
    expect(fixture.componentInstance['maxSize']()).toBe(65536);
    TestBed.resetTestingModule();

    const bare = fieldOf({ type: 'string', 'x-ui': { control: 'file' } });
    expect(bare.mapping).toEqual({
      component: 'phx-file-field',
      accept: [],
      maxSize: null,
      preset: null,
    });
    const plain = await render(bare);
    expect(
      element(plain)
        .querySelector<HTMLInputElement>('phx-file-field input[type=file]')
        ?.getAttribute('accept'),
    ).toBeNull();
  });

  it('a nullable number shows the field\u2019s .empty label through the scoped PHX_LABELS when the catalogue has it and phx.unlimited otherwise', async () => {
    const hue = await render(brandFieldOf('hue'));
    const number = element(hue).querySelector<HTMLInputElement>('phx-number-field input');
    expect(number?.value).toBe('From the product');
    expect(hue.componentInstance.labels.unlimited).toBe('From the product');
    expect(hue.componentInstance.labels.cancel).toBe('Cancel');
    TestBed.resetTestingModule();

    const chroma = await render(brandFieldOf('chroma'));
    const plain = element(chroma).querySelector<HTMLInputElement>('phx-number-field input');
    expect(plain?.value).toBe('No limit');
    expect(chroma.componentInstance.labels.unlimited).toBe('No limit');
  });

  it('a list column is headed by the column key of the entity', async () => {
    const fixture = await render(fieldOf(LIST_PROPERTY, { value: listRowsOf() }));
    const headers = [...element(fixture).querySelectorAll('phx-list-field .cell_header')].map(
      (header) => header.textContent?.trim(),
    );
    expect(headers).toEqual(['Kind', 'Host', 'TTL']);
    const kinds = listRows(fixture).map((row) =>
      row.querySelector('[data-column="kind"]')?.textContent?.trim(),
    );
    expect(kinds).toEqual(['web', 'Mail server']);
  });

  it('editing a list cell changes that row alone and keeps a number a number', async () => {
    const field = fieldOf(LIST_PROPERTY, { value: listRowsOf() });
    const fixture = await render(field);
    listRows(fixture)[1]
      .querySelector<HTMLButtonElement>('[data-column="ttl"] button.edit')
      ?.click();
    await settle(fixture);
    typeInto(overlayOf<HTMLInputElement>('phx-cell-edit-popup input'), '7200');
    await settle(fixture);
    overlayOf<HTMLButtonElement>('phx-cell-edit-popup button[type="submit"]').click();
    await settle(fixture);
    expect(wire(field.control.value)).toEqual([LIST_ROWS[0], { ...LIST_ROWS[1], ttl: 7200 }]);
    const ttl = listRows(fixture)[1].querySelector('[data-column="ttl"]');
    expect(ttl?.textContent?.trim()).toBe('7200');
  });

  it('Remove drops one list row', async () => {
    const field = fieldOf(LIST_PROPERTY, { value: listRowsOf() });
    const fixture = await render(field);
    listRows(fixture)[0].querySelector<HTMLButtonElement>('.kebab')?.click();
    await settle(fixture);
    overlayOf('phx-dropdown-item').click();
    await settle(fixture);
    expect(wire(field.control.value)).toEqual([LIST_ROWS[1]]);
  });

  it('Add appends a list row started from the schema, up to maxItems', async () => {
    const field = fieldOf(LIST_PROPERTY, { value: listRowsOf() });
    const fixture = await render(field);
    button(fixture, 'Add').click();
    await settle(fixture);
    expect(wire(field.control.value)).toEqual([...LIST_ROWS, { kind: 'web', host: '', ttl: 3600 }]);
    expect(listRows(fixture)).toHaveLength(3);
    expect(button(fixture, 'Add').disabled).toBe(true);
  });

  it('a_code_widget_renders_the_code_editor', async () => {
    const text = 'server {\n  listen 80;\n}';
    const field = fieldOf({ type: 'string', 'x-ui': { control: 'code' } }, { value: text });
    const fixture = await render(field);
    const editor = element(fixture).querySelector('phx-form-row phx-code-editor');
    expect(editor).not.toBeNull();
    expect(element(fixture).querySelector('phx-code-field')).toBeNull();
    const lines = [...(editor?.querySelectorAll('.cm-content .cm-line') ?? [])].map(
      (line) => line.textContent,
    );
    expect(lines).toEqual(['server {', '  listen 80;', '}']);
    expect(editor?.querySelector('.cm-content')?.getAttribute('contenteditable')).toBe('true');
    expect(field.control.value).toBe(text);
  });

  it('a_key_value_widget_edits_a_map', async () => {
    const field = fieldOf(
      {
        type: 'object',
        additionalProperties: { type: 'string' },
        propertyNames: { pattern: '^[a-z]+$' },
        'x-ui': { control: 'key_value' },
      },
      { value: { env: 'prod' } },
    );
    const fixture = await render(field);
    const keys = () =>
      [...element(fixture).querySelectorAll<HTMLInputElement>('phx-key-value-field input')].filter(
        (input) => input.getAttribute('aria-label')?.startsWith('Key'),
      );
    const values = () =>
      [...element(fixture).querySelectorAll<HTMLInputElement>('phx-key-value-field input')].filter(
        (input) => input.getAttribute('aria-label')?.startsWith('Value'),
      );
    expect(keys().map((input) => input.value)).toEqual(['env']);
    expect(values().map((input) => input.value)).toEqual(['prod']);

    button(fixture, 'Add').click();
    fixture.detectChanges();
    typeInto(keys()[1], 'tier');
    typeInto(values()[1], 'web');
    fixture.detectChanges();
    expect(field.control.value).toEqual({ env: 'prod', tier: 'web' });
    expect(field.control.valid).toBe(true);

    typeInto(keys()[1], 'env');
    fixture.detectChanges();
    expect(field.control.value).toEqual({ env: 'prod' });
    expect(field.control.valid).toBe(false);
    expect(
      element(fixture).querySelector('phx-key-value-field phx-field-error')?.textContent,
    ).toContain('This key is already used');

    typeInto(keys()[1], 'Tier');
    fixture.detectChanges();
    expect(field.control.valid).toBe(false);
    expect(
      element(fixture).querySelector('phx-key-value-field phx-field-error')?.textContent,
    ).toContain('This key is not allowed');

    button(fixture, 'Remove Tier').click();
    button(fixture, 'Remove env').click();
    fixture.detectChanges();
    expect(field.control.value).toEqual({});
    expect(field.control.valid).toBe(true);
  });

  it('a_transfer_widget_edits_a_list_of_ids', async () => {
    const field = fieldOf(
      {
        type: 'array',
        items: { type: 'string', enum: ['dns', 'mail', 'web'] },
        'x-ui': { control: 'transfer' },
      },
      { value: ['mail'] },
    );
    const fixture = await render(field);
    expect(labelsOf(fixture, 'Available')).toEqual(['DNS', 'Web']);
    expect(labelsOf(fixture, 'Chosen')).toEqual(['Mail']);

    checkbox(fixture, 'Available', 'Web')?.click();
    fixture.detectChanges();
    button(fixture, 'Move selected to chosen').click();
    fixture.detectChanges();
    expect(field.control.value).toEqual(['mail', 'web']);
    expect(labelsOf(fixture, 'Chosen')).toEqual(['Mail', 'Web']);

    checkbox(fixture, 'Chosen', 'Mail')?.click();
    fixture.detectChanges();
    button(fixture, 'Move selected to available').click();
    fixture.detectChanges();
    expect(field.control.value).toEqual(['web']);
    expect(labelsOf(fixture, 'Available')).toEqual(['DNS', 'Mail']);
  });

  it('a transfer widget with an options function lists the choices the function answers', async () => {
    const client = new KeelMockClient({
      catalogue: { lang: 'en', messages: MESSAGES },
      answers: {
        'dns.zone.options': {
          ok: true,
          data: {
            data: [
              { value: 'z1', label: 'example.com' },
              { value: 'z2', label: 'example.net', hint: 'secondary' },
            ],
            more: false,
          },
          meta: { requestId: 'req-options' },
        },
      },
    });
    const descriptor = descriptorWith({
      type: 'array',
      items: { type: 'string' },
      'x-keel': { options: 'dns.zone.options' },
      'x-ui': { control: 'transfer' },
    });
    const field = buildForm(descriptor, { client, values: { value: ['z2'] } }).field('value');
    if (field === undefined) {
      throw new Error('no field value');
    }
    const fixture = await render(field, client);
    expect(client.calls.map((call) => call.func)).toEqual(['dns.zone.options']);
    expect(labelsOf(fixture, 'Available')).toEqual(['example.com']);
    expect(labelsOf(fixture, 'Chosen')).toEqual(['example.netsecondary']);
  });

  it('the kind under an account is said in words', async () => {
    const client = new KeelMockClient({
      catalogue: {
        lang: 'en',
        messages: { ...MESSAGES, keel: { account: { kind: { reseller: 'Reseller' } } } },
      },
      answers: {
        'keel.account.options': {
          ok: true,
          data: { data: [{ value: 'a1', label: 'Acme', hint: 'reseller' }], more: false },
          meta: { requestId: 'req-accounts' },
        },
      },
    });
    const descriptor = descriptorWith({
      type: 'array',
      items: { type: 'string' },
      'x-keel': { options: 'keel.account.options' },
    });
    const field = buildForm(descriptor, { client }).field('value');
    if (field === undefined) {
      throw new Error('no field value');
    }
    const fixture = await render(field, client);
    expect(labelsOf(fixture, 'Available')).toEqual(['AcmeReseller']);
  });

  it('a readonly field renders its control disabled', async () => {
    const descriptor = descriptorWith({ type: 'string' });
    descriptor.ui = {
      ...descriptor.ui,
      title: 'demo.note.edit.title',
      fields: { value: { readonly_if: { eq: ['$mode', 'edit'] } } },
    };
    const field = buildForm(descriptor, { mode: 'edit', values: { value: 'kept' } }).field('value');
    if (field === undefined) {
      throw new Error('no field value');
    }
    const fixture = await render(field);
    const input = element(fixture).querySelector<HTMLInputElement>('phx-input input');
    expect(input?.disabled).toBe(true);
    expect(input?.value).toBe('kept');
  });
});

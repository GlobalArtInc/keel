import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import { KeelPageComponent, bodyOf, buildForm, type FormPage } from '@globalart/keel/forms';
import type { Descriptor, Envelope } from '@globalart/keel/meta';
import { KeelMockClient } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';

const box = (caption: string, ui: Record<string, unknown> = {}) => ({
  type: 'boolean',
  'x-ui': { control: 'checkbox', caption, ...ui },
});

const DESCRIPTOR: Descriptor = {
  keel: 1,
  name: 'demo.note.edit',
  module: 'demo',
  kind: 'form',
  mode: 'write',
  access: { level: 'user' },
  params: {
    type: 'object',
    properties: {
      read: box('demo.note.right.read'),
      write: box('demo.note.right.write', { beside: 'read' }),
      change: box('demo.note.right.change', { beside: 'read', help: 'demo.note.change.hint' }),
      owners: {
        type: 'array',
        items: { type: 'string' },
        'x-keel': { options: 'demo.note.options' },
        'x-ui': { control: 'select' },
      },
      quota: { type: ['integer', 'null'], 'x-ui': { unlimited: false } },
    },
  },
  result: { type: 'object' },
  ui: {
    title: 'demo.note.edit.title',
    fields: { write: { show_if: { truthy: 'read' } } },
  },
};

const CATALOGUE = {
  lang: 'en',
  messages: {
    demo: {
      note: {
        read: 'Access',
        owners: 'Owners',
        quota: 'Quota',
        'change.hint': 'Tables and indexes',
        right: { read: 'Read', write: 'Write', change: 'Change structure' },
        error: { refused: 'This right cannot be granted' },
      },
    },
  },
};

const CHOICES: Envelope = {
  ok: true,
  data: { data: [{ value: 'u1', label: 'Ada' }], more: false },
  meta: { requestId: 'r' },
};

const REFUSED: Envelope = {
  ok: false,
  error: {
    code: 'validation',
    key: 'demo.note.error.refused',
    fields: [{ path: 'change', key: 'demo.note.error.refused' }],
  },
  meta: { requestId: 'r' },
} as Envelope;

async function render(values: Record<string, unknown>) {
  const client = new KeelMockClient({
    catalogue: CATALOGUE,
    answers: { 'demo.note.options': CHOICES, 'demo.note.edit': REFUSED },
  });
  TestBed.configureTestingModule({
    imports: [KeelPageComponent],
    providers: [providePhoenixIcons(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelI18n).load('en');
  const form = buildForm(DESCRIPTOR, { values, client });
  const fixture = TestBed.createComponent(KeelPageComponent);
  fixture.componentRef.setInput('page', form.page('main') as FormPage);
  await settle(fixture);
  return { form, fixture, client, element: fixture.nativeElement as HTMLElement };
}

async function settle(fixture: ComponentFixture<unknown>): Promise<void> {
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
}

function captions(element: HTMLElement): string[] {
  const row = element.querySelector('keel-field[data-field="read"]');
  return [...(row?.querySelectorAll('phx-checkbox') ?? [])].map(
    (checkbox) => checkbox.textContent?.trim() ?? '',
  );
}

describe('checkboxes beside one another', () => {
  it('stand on the row of the named field with one label and their own captions', async () => {
    const { element, form, fixture } = await render({ read: true });
    expect(captions(element)).toEqual(['Read', 'Write', 'Change structure']);
    expect([...element.querySelectorAll('.label__text')].map((label) => label.textContent)).toEqual(
      ['Access', 'Owners', 'Quota'],
    );
    const help = element.querySelector('keel-field[data-field="change"] .help');
    const input = element.querySelector('keel-field[data-field="change"] input');
    expect(help?.textContent).toBe('Tables and indexes');
    expect(input?.getAttribute('aria-describedby')).toContain(help?.id);

    form.group.controls['read'].setValue(false);
    await settle(fixture);
    expect(captions(element)).toEqual(['Read', 'Change structure']);
  });

  it('show the refusal of the server for any of them under the row and reset one by one', async () => {
    const { element, form, fixture } = await render({ read: true, change: true });
    await form.submit();
    await settle(fixture);
    const refused = element.querySelector('keel-field[data-field="change"] phx-field-error');
    expect(refused?.textContent).toContain('This right cannot be granted');
    expect(refused?.classList).toContain('under');
    expect(element.querySelectorAll('phx-field-error')).toHaveLength(1);

    form.group.controls['change'].setValue(false);
    await settle(fixture);
    expect(element.querySelectorAll('phx-field-error')).toHaveLength(0);
    expect(bodyOf(form)['change']).toBe(false);
  });
});

describe('a choice of several', () => {
  it('shows the labels of what it was given and keeps a value the source does not know', async () => {
    const { element, form } = await render({ owners: ['u1', 'gone'] });
    const chips = [...element.querySelectorAll('keel-field[data-field="owners"] phx-chip')];
    expect(chips.map((chip) => chip.textContent?.trim())).toEqual(['Ada', 'gone']);
    expect(bodyOf(form)['owners']).toEqual(['u1', 'gone']);
  });
});

describe('a number without the unlimited switch', () => {
  it('shows an empty field for no value and sends it as null', async () => {
    const { element, form } = await render({ quota: null });
    const input = element.querySelector<HTMLInputElement>('keel-field[data-field="quota"] input');
    expect(input?.value).toBe('');
    expect(element.querySelector('keel-field[data-field="quota"] phx-checkbox')).toBeNull();
    expect(bodyOf(form)['quota']).toBeNull();
  });
});

import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import { KeelFormComponent, buildForm, type KeelForm } from '@globalart/keel/forms';
import type { Descriptor, ScreenPage } from '@globalart/keel/meta';
import { KeelMockClient } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';

const MESSAGES = {
  demo: {
    thing: {
      title: 'Thing',
      page: { one: 'One', two: 'Two', three: 'Three' },
      a: 'Alpha',
      b: 'Beta',
      c: 'Gamma',
      flag: 'Flag',
      flag_caption: 'Switch the flag on',
      hint: 'removes the limit',
      note: 'A plain note',
      warning: 'Mind this',
      create: 'Create',
    },
  },
  phx: { cancel: 'Cancel' },
  keel: { action: { save: 'Save' } },
};

const PARAMS = {
  type: 'object',
  properties: {
    a: { type: 'string', minLength: 1 },
    b: { type: 'string' },
    c: { type: 'string' },
    flag: {
      type: 'boolean',
      'x-ui': { control: 'checkbox', caption: 'demo.thing.flag_caption' },
    },
    plain: { type: 'boolean' },
    hint: { type: 'string' },
  },
  required: ['a'],
};

function descriptorOf(pages: ScreenPage[], ui: Partial<Descriptor['ui']> = {}): Descriptor {
  return {
    keel: 1,
    name: 'demo.thing.edit',
    module: 'demo',
    kind: 'form',
    mode: 'write',
    access: { level: 'user' },
    params: PARAMS,
    result: { type: 'object' },
    ui: { title: 'demo.thing.title', pages, ...ui },
  };
}

async function render(
  descriptor: Descriptor,
  values: Record<string, unknown> = {},
  answer: Record<string, unknown> = {},
): Promise<{ fixture: ComponentFixture<KeelFormComponent>; form: KeelForm }> {
  const client = new KeelMockClient({ catalogue: { lang: 'en', messages: MESSAGES } });
  TestBed.configureTestingModule({
    imports: [KeelFormComponent],
    providers: [providePhoenixIcons(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelI18n).load('en');
  const form = buildForm(descriptor, { client, values });
  form.answer.set(answer);
  const fixture = TestBed.createComponent(KeelFormComponent);
  fixture.componentRef.setInput('form', form);
  fixture.detectChanges();
  return { fixture, form };
}

function titles(fixture: ComponentFixture<KeelFormComponent>): string[] {
  const element: HTMLElement = fixture.nativeElement;
  return [...element.querySelectorAll('phx-form-section .title')].map(
    (title) => title.textContent?.trim() ?? '',
  );
}

const TWO_PAGES: ScreenPage[] = [
  { id: 'one', fields: ['a', 'b'] },
  { id: 'two', fields: ['c'] },
];

describe('sections', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('a form of several pages draws every visible page as an open section and no tabs', async () => {
    const { fixture } = await render(descriptorOf(TWO_PAGES));
    const element: HTMLElement = fixture.nativeElement;
    expect(titles(fixture)).toEqual(['One', 'Two']);
    expect(element.querySelector('phx-tab-group')).toBeNull();
    const heads = [...element.querySelectorAll('phx-form-section .header')];
    expect(heads.map((head) => head.getAttribute('aria-expanded'))).toEqual(['true', 'true']);
  });

  it('a form of one page draws no head, and a page that shows only a note is a section', async () => {
    const single = await render(descriptorOf([{ id: 'one', fields: ['a'] }]));
    expect(titles(single.fixture)).toEqual([]);
    TestBed.resetTestingModule();
    const noted = await render(
      descriptorOf([
        { id: 'one', fields: ['a'] },
        { id: 'two', fields: [], note: { text: 'demo.thing.note' } },
      ]),
    );
    expect(titles(noted.fixture)).toEqual(['One', 'Two']);
    expect(
      noted.fixture.nativeElement.querySelector('keel-page[data-page=two] keel-note'),
    ).not.toBeNull();
  });

  it('a section folds on its head and opens again', async () => {
    const { fixture } = await render(descriptorOf(TWO_PAGES));
    const element: HTMLElement = fixture.nativeElement;
    const head = element.querySelector<HTMLButtonElement>('phx-form-section .header');
    head?.click();
    fixture.detectChanges();
    expect(head?.getAttribute('aria-expanded')).toBe('false');
    head?.click();
    fixture.detectChanges();
    expect(head?.getAttribute('aria-expanded')).toBe('true');
  });

  it('a submit with an error opens the folded section of it and focuses the first field in error', async () => {
    const { fixture } = await render(descriptorOf(TWO_PAGES), { a: '' });
    const element: HTMLElement = fixture.nativeElement;
    const heads = element.querySelectorAll<HTMLButtonElement>('phx-form-section .header');
    heads[0].click();
    fixture.detectChanges();
    expect(heads[0].getAttribute('aria-expanded')).toBe('false');
    element.querySelector<HTMLButtonElement>('button.save')?.click();
    await fixture.whenStable();
    fixture.detectChanges();
    await fixture.whenStable();
    expect(heads[0].getAttribute('aria-expanded')).toBe('true');
    expect(heads[1].getAttribute('aria-expanded')).toBe('true');
    const input = element.querySelector<HTMLInputElement>('keel-field[data-field=a] input');
    expect(document.activeElement).toBe(input);
  });

  it('a section beside its title carries a static hint or one the read answer gives, as text', async () => {
    const { fixture } = await render(
      descriptorOf([
        { id: 'one', fields: ['a'], hint: 'demo.thing.hint' },
        { id: 'two', fields: ['c'], hint_from: 'hint' },
        { id: 'three', fields: ['b'], hint: 'demo.thing.hint', hint_from: 'hint' },
      ]),
      {},
      { hint: '<b>In use: 3</b>' },
    );
    const element: HTMLElement = fixture.nativeElement;
    const hints = [...element.querySelectorAll('phx-form-section .hint')].map(
      (hint) => hint.textContent,
    );
    expect(hints).toEqual(['removes the limit', '<b>In use: 3</b>', '<b>In use: 3</b>']);
    expect(element.querySelector('phx-form-section .hint b')).toBeNull();
  });

  it('a page without a hint shows none and an empty member falls back to the static one', async () => {
    const { fixture } = await render(
      descriptorOf([
        { id: 'one', fields: ['a'] },
        { id: 'two', fields: ['c'], hint: 'demo.thing.hint', hint_from: 'hint' },
      ]),
      {},
      { hint: ' ' },
    );
    const element: HTMLElement = fixture.nativeElement;
    expect(
      [...element.querySelectorAll('phx-form-section .hint')].map((h) => h.textContent),
    ).toEqual(['removes the limit']);
  });
});

describe('notes', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('a note has the tone of its banner, info unless it says warning', async () => {
    const { fixture } = await render(
      descriptorOf([
        {
          id: 'one',
          fields: ['a'],
          note: { text: 'demo.thing.note' },
          note_after: [{ text: 'demo.thing.warning', tone: 'warning' }],
        },
      ]),
    );
    const element: HTMLElement = fixture.nativeElement;
    expect(
      element.querySelector('keel-note[data-tone=info] phx-banner.status_info'),
    ).not.toBeNull();
    expect(
      element.querySelector('keel-note[data-tone=warning] phx-banner.status_warning'),
    ).not.toBeNull();
  });

  it('notes stand before the first field or under the last one, each by its own condition', async () => {
    const { fixture, form } = await render(
      descriptorOf([
        {
          id: 'one',
          fields: ['a', 'b'],
          note: { text: 'demo.thing.note' },
          note_after: [
            { text: 'demo.thing.warning', show_if: { eq: ['b', 'on'] } },
            { text: 'demo.thing.note' },
          ],
        },
      ]),
    );
    const element: HTMLElement = fixture.nativeElement;
    const order = () =>
      [...element.querySelectorAll('keel-page > *')].map((child) => child.tagName.toLowerCase());
    expect(order()).toEqual(['keel-note', 'keel-field', 'keel-field', 'keel-note']);

    form.group.controls['b'].setValue('on');
    fixture.detectChanges();
    expect(order()).toEqual(['keel-note', 'keel-field', 'keel-field', 'keel-note', 'keel-note']);
    expect(element.querySelectorAll('keel-note')[1].textContent).toContain('Mind this');
  });

  it('notes of the read answer stand after the static note and before the fields, as text', async () => {
    const { fixture } = await render(
      descriptorOf([
        { id: 'one', fields: ['a'], note: { text: 'demo.thing.note' }, notes_from: 'advice' },
        { id: 'two', fields: ['c'], notes_from: 'absent' },
      ]),
      {},
      { advice: [{ tone: 'danger', title: '', text: '<b>x</b>', command: 'GRANT a TO b;' }] },
    );
    const element: HTMLElement = fixture.nativeElement;
    const order = [...element.querySelectorAll('keel-page > *')].map((child) =>
      child.tagName.toLowerCase(),
    );
    expect(order).toEqual(['keel-note', 'keel-note-body', 'keel-field', 'keel-field']);
    const served = element.querySelector('keel-note-body[data-tone=danger]');
    expect(served?.querySelector('phx-banner.status_danger')).not.toBeNull();
    expect(served?.textContent).toContain('<b>x</b>');
    expect(served?.querySelector('code')?.textContent).toBe('GRANT a TO b;');
    expect(served?.querySelector('b')).toBeNull();
  });
});

describe('checkbox', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('a boolean with the checkbox control draws a checkbox with its caption and one without stays a toggle', async () => {
    const { fixture } = await render(descriptorOf([{ id: 'one', fields: ['flag', 'plain'] }]));
    const element: HTMLElement = fixture.nativeElement;
    const flag = element.querySelector('keel-field[data-field=flag]');
    expect(flag?.querySelector('phx-checkbox')).not.toBeNull();
    expect(flag?.querySelector('phx-toggle')).toBeNull();
    expect(flag?.querySelector('phx-checkbox')?.textContent).toContain('Switch the flag on');
    expect(flag?.querySelector('phx-form-row')?.textContent).toContain('Flag');
    const plain = element.querySelector('keel-field[data-field=plain]');
    expect(plain?.querySelector('phx-toggle')).not.toBeNull();
    expect(plain?.querySelector('phx-checkbox')).toBeNull();
  });

  it('the checkbox sets the value of the field', async () => {
    const { fixture, form } = await render(descriptorOf([{ id: 'one', fields: ['flag'] }]));
    const input = fixture.nativeElement.querySelector(
      'keel-field[data-field=flag] input[type=checkbox]',
    ) as HTMLInputElement;
    input.click();
    fixture.detectChanges();
    expect(form.group.controls['flag'].value).toBe(true);
  });
});

describe('the buttons', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('the sending button takes its words and icon from the form and Save stays the default', async () => {
    const plain = await render(descriptorOf([{ id: 'one', fields: ['a'] }]));
    const save = plain.fixture.nativeElement.querySelector('button.save') as HTMLElement;
    expect(save.textContent?.trim()).toBe('Save');
    expect(save.querySelector('phx-icon')).toBeNull();
    TestBed.resetTestingModule();
    const named = await render(
      descriptorOf([{ id: 'one', fields: ['a'] }], {
        submit: 'demo.thing.create',
        submit_icon: 'plug',
      }),
    );
    const button = named.fixture.nativeElement.querySelector('button.save') as HTMLElement;
    expect(button.textContent?.trim()).toBe('Create');
    expect(button.querySelector('phx-icon')).not.toBeNull();
  });

  it('Cancel beside it closes the form like the cross and is absent where the cross is', async () => {
    const { fixture } = await render(descriptorOf([{ id: 'one', fields: ['a'] }]));
    const element: HTMLElement = fixture.nativeElement;
    const closed = jest.fn();
    fixture.componentInstance.closed.subscribe(closed);
    const cancel = element.querySelector<HTMLButtonElement>('phx-form-footer button.cancel');
    expect(cancel?.textContent?.trim()).toBe('Cancel');
    cancel?.click();
    expect(closed).toHaveBeenCalledTimes(1);

    fixture.componentRef.setInput('closable', false);
    fixture.detectChanges();
    expect(element.querySelector('button.cancel')).toBeNull();
  });
});

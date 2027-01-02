import { Clipboard } from '@angular/cdk/clipboard';
import { TestBed } from '@angular/core/testing';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import { KeelPageComponent, buildForm, type FormPage } from '@globalart/keel/forms';
import type { Descriptor } from '@globalart/keel/meta';
import { KeelMockClient } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';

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
      title: { type: 'string', 'x-ui': { order: 2 } },
      body: { type: 'string' },
      pinned: { type: 'boolean', 'x-ui': { order: 1 } },
      color: { type: 'string' },
    },
  },
  result: { type: 'object' },
  ui: {
    title: 'demo.note.edit.title',
    pages: [{ id: 'main', fields: ['title', 'body', 'pinned', 'color'] }],
    fields: { color: { show_if: { truthy: 'pinned' } } },
  },
};

describe('keel-page', () => {
  it('renders a keel-field per visible field in the order of x-ui.order then the page', async () => {
    const form = buildForm(DESCRIPTOR);
    const page = form.page('main') as FormPage;
    TestBed.configureTestingModule({
      imports: [KeelPageComponent],
      providers: [
        providePhoenixIcons(),
        {
          provide: KeelClient,
          useValue: new KeelMockClient({ catalogue: { lang: 'en', messages: {} } }),
        },
      ],
    });
    await TestBed.inject(KeelI18n).load('en');
    const fixture = TestBed.createComponent(KeelPageComponent);
    fixture.componentRef.setInput('page', page);
    fixture.detectChanges();
    const element: HTMLElement = fixture.nativeElement;
    const labels = () =>
      [...element.querySelectorAll('keel-field .label__text')].map((label) => label.textContent);
    expect(element.getAttribute('data-page')).toBe('main');
    expect(page.fields.map((field) => field.name)).toEqual(['pinned', 'title', 'body', 'color']);
    expect(labels()).toEqual(['demo.note.pinned', 'demo.note.title', 'demo.note.body']);

    form.group.controls['pinned'].setValue(true);
    fixture.detectChanges();
    expect(labels()).toEqual([
      'demo.note.pinned',
      'demo.note.title',
      'demo.note.body',
      'demo.note.color',
    ]);
  });
});

const COMMAND = "ssh root@old 'python3 - --parts users,dns' < read-mgr5.py > old.tar";

const NOTED: Descriptor = {
  ...DESCRIPTOR,
  name: 'demo.note.add',
  kind: 'wizard',
  ui: {
    title: 'demo.note.add.title',
    pages: [
      {
        id: 'main',
        fields: ['title'],
        note: {
          text: 'demo.note.add.note',
          command: COMMAND,
          download: 'demo.reader',
          download_label: 'demo.note.add.note_download',
        },
      },
      { id: 'more', fields: ['body'] },
    ],
  },
};

const NOTE_MESSAGES = {
  demo: {
    note: { add: { note: 'Run this command', note_download: 'Download the reader' } },
  },
  keel: { error: { unavailable: 'Unavailable' } },
};

async function render(client: KeelMockClient, descriptor: Descriptor, id: string) {
  TestBed.configureTestingModule({
    imports: [KeelPageComponent],
    providers: [providePhoenixIcons(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelI18n).load('en');
  const fixture = TestBed.createComponent(KeelPageComponent);
  fixture.componentRef.setInput('page', buildForm(descriptor).page(id) as FormPage);
  fixture.detectChanges();
  return fixture;
}

describe('keel-page note', () => {
  afterEach(() => jest.restoreAllMocks());

  it('shows the text and the command above the fields and copies the command', async () => {
    const client = new KeelMockClient({ catalogue: { lang: 'en', messages: NOTE_MESSAGES } });
    const fixture = await render(client, NOTED, 'main');
    const element: HTMLElement = fixture.nativeElement;
    const children = [...element.children].map((child) => child.tagName.toLowerCase());
    expect(children).toEqual(['keel-note', 'keel-field']);
    expect(element.querySelector('.note__text')?.textContent).toBe('Run this command');
    expect(element.querySelector('.note__command code')?.textContent).toBe(COMMAND);
    const copy = jest.spyOn(TestBed.inject(Clipboard), 'copy').mockReturnValue(true);
    (element.querySelector('phx-clipboard button') as HTMLButtonElement).click();
    expect(copy).toHaveBeenCalledWith(COMMAND);
    expect(element.querySelector('keel-note phx-banner')).not.toBeNull();
  });

  it('downloads the file of the note through the client and hands it to the browser', async () => {
    const client = new KeelMockClient({ catalogue: { lang: 'en', messages: NOTE_MESSAGES } });
    client.file('demo.reader', {
      ok: true,
      file: { blob: new Blob(['print(1)']), filename: 'read-mgr5.py' },
    });
    const create = jest.fn(() => 'blob:reader');
    Object.assign(URL, { createObjectURL: create, revokeObjectURL: jest.fn() });
    const click = jest.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      expect(this.download).toBe('read-mgr5.py');
    });
    const fixture = await render(client, NOTED, 'main');
    const button = fixture.nativeElement.querySelector('.note__download') as HTMLButtonElement;
    expect(button.textContent?.trim()).toBe('Download the reader');
    button.click();
    await fixture.whenStable();
    expect(client.downloads).toEqual([{ func: 'demo.reader', params: {} }]);
    expect(create).toHaveBeenCalledTimes(1);
    expect(click).toHaveBeenCalledTimes(1);
  });

  it('shows nothing of a note on a page that has none', async () => {
    const client = new KeelMockClient({ catalogue: { lang: 'en', messages: NOTE_MESSAGES } });
    const fixture = await render(client, NOTED, 'more');
    const element: HTMLElement = fixture.nativeElement;
    expect(element.querySelector('.note')).toBeNull();
    expect(element.querySelector('.note__download')).toBeNull();
    expect([...element.children].map((child) => child.tagName.toLowerCase())).toEqual([
      'keel-field',
    ]);
  });
});

import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { KeelClient, KeelI18n, type CallOptions, type UploadFiles } from '@globalart/keel/client';
import { KeelFieldComponent, buildForm, uploadShapeOf, type KeelForm } from '@globalart/keel/forms';
import type { Descriptor, Envelope } from '@globalart/keel/meta';
import { KeelMockClient, errorEnvelope, okEnvelope } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { Observable, Subject } from 'rxjs';

const MESSAGES = {
  demo: { key: { pick: 'Key' } },
  keel: {
    form: {
      upload: 'Upload a file',
      uploading: 'Uploading the file {name}',
      uploaded: 'The file {name} is uploaded',
    },
    error: {
      file_too_large: 'The file is above {limit} bytes',
      file_type: 'The file type {type} is not accepted',
    },
  },
};

const FILE_ATTRS = { file: { maxBytes: 16, types: ['text/plain', 'application/x-pem-file'] } };

const UPLOAD: Descriptor = {
  keel: 1,
  name: 'demo.key.upload',
  module: 'demo',
  kind: 'upload',
  mode: 'write',
  access: { level: 'admin' },
  params: {
    type: 'object',
    properties: {
      name: { type: 'string' },
      file: { type: 'string', 'x-keel': FILE_ATTRS, 'x-ui': { control: 'file' } },
    },
    required: ['name', 'file'],
  },
  result: { type: 'object', properties: { name: { type: 'string' } }, required: ['name'] },
  ui: { title: 'demo.key.upload.title', pages: [{ id: 'main', fields: ['name', 'file'] }] },
};

function pickForm(keel: Record<string, unknown>): Descriptor {
  return {
    keel: 1,
    name: 'demo.key.use',
    module: 'demo',
    kind: 'form',
    mode: 'write',
    access: { level: 'user' },
    params: {
      type: 'object',
      properties: { pick: { type: 'string', 'x-keel': keel } },
      required: ['pick'],
    },
    result: { type: 'object' },
    ui: { title: 'demo.key.use.title', pages: [{ id: 'main', fields: ['pick'] }] },
  };
}

const WITH_UPLOAD = pickForm({ options: 'demo.key.options', upload: 'demo.key.upload' });
const WITHOUT_UPLOAD = pickForm({ options: 'demo.key.options' });

const CHOICES = okEnvelope({
  data: [
    { value: 'old.pem', label: 'old.pem' },
    { value: 'new.pem', label: 'new.pem' },
  ],
  more: false,
});

class HeldUploads extends KeelMockClient {
  readonly arrived = new Subject<Envelope>();

  override upload<T = unknown>(
    func: string,
    params: unknown,
    files: UploadFiles,
    options: CallOptions = {},
  ): Observable<Envelope<T>> {
    this.uploads.push({ func, params, files, options });
    return this.arrived as unknown as Observable<Envelope<T>>;
  }
}

function clientOf(upload: Envelope, held = false): KeelMockClient {
  const fixtures = {
    descriptors: [UPLOAD],
    catalogue: { lang: 'en', messages: MESSAGES },
    answers: { 'demo.key.options': CHOICES, 'demo.key.upload': upload },
  };
  return held ? new HeldUploads(fixtures) : new KeelMockClient(fixtures);
}

async function render(
  descriptor: Descriptor,
  client: KeelMockClient,
  values: Record<string, unknown> = { pick: 'old.pem' },
): Promise<{ fixture: ComponentFixture<KeelFieldComponent>; form: KeelForm }> {
  const form = buildForm(descriptor, { client, values });
  const field = form.field('pick');
  if (field === undefined) {
    throw new Error('no field pick');
  }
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
  return { fixture, form };
}

function buttonOf(fixture: ComponentFixture<KeelFieldComponent>): HTMLButtonElement | null {
  return (fixture.nativeElement as HTMLElement).querySelector<HTMLButtonElement>('.upload button');
}

function choose(fixture: ComponentFixture<KeelFieldComponent>, file: File): void {
  const input = (fixture.nativeElement as HTMLElement).querySelector<HTMLInputElement>(
    '.upload__input',
  );
  if (input === null) {
    throw new Error('no file input');
  }
  Object.defineProperty(input, 'files', {
    configurable: true,
    value: { length: 1, item: () => file },
  });
  input.dispatchEvent(new Event('change'));
  fixture.detectChanges();
}

function text(fixture: ComponentFixture<KeelFieldComponent>): string {
  return (fixture.nativeElement as HTMLElement).textContent ?? '';
}

describe('upload beside a select with options', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('reads the picker types, the name field and the cap from the upload function', () => {
    expect(uploadShapeOf(UPLOAD)).toEqual({
      fileField: 'file',
      nameField: 'name',
      types: ['text/plain', 'application/x-pem-file'],
      maxBytes: 16,
    });
  });

  it('shows the button only when the field names an upload function', async () => {
    const answer = okEnvelope({ name: 'new.pem' });
    const plain = await render(WITHOUT_UPLOAD, clientOf(answer));
    expect(buttonOf(plain.fixture)).toBeNull();
    TestBed.resetTestingModule();
    const offered = await render(WITH_UPLOAD, clientOf(answer));
    const button = buttonOf(offered.fixture);
    expect(button?.textContent?.trim()).toBe('Upload a file');
    expect(button?.disabled).toBe(false);
    const input = (offered.fixture.nativeElement as HTMLElement).querySelector('.upload__input');
    expect(input?.getAttribute('accept')).toBe('text/plain,application/x-pem-file');
  });

  it('uploads the chosen file with its name and takes the value from the answer', async () => {
    const client = clientOf(okEnvelope({ name: 'new.pem' }));
    const { fixture, form } = await render(WITH_UPLOAD, client);
    const file = new File(['pem'], 'new.pem', { type: 'text/plain' });
    choose(fixture, file);
    await fixture.whenStable();
    fixture.detectChanges();
    expect(client.uploads).toHaveLength(1);
    expect(client.uploads[0].func).toBe('demo.key.upload');
    expect(client.uploads[0].params).toEqual({ name: 'new.pem' });
    expect(client.uploads[0].files).toEqual({ file: [file] });
    expect(form.group.getRawValue()['pick']).toBe('new.pem');
    expect(client.callsOf('demo.key.options').length).toBeGreaterThan(0);
    expect(text(fixture)).toContain('The file new.pem is uploaded');
  });

  it('keeps the former value and shows the message under the field when the upload is refused', async () => {
    const client = clientOf(
      errorEnvelope({
        code: 'validation',
        key: 'keel.error.validation',
        fields: [{ path: 'file', key: 'keel.error.file_type', params: { type: 'image/png' } }],
      }),
    );
    const { fixture, form } = await render(WITH_UPLOAD, client);
    choose(fixture, new File(['x'], 'new.png', { type: 'image/png' }));
    await fixture.whenStable();
    fixture.detectChanges();
    expect(form.group.getRawValue()['pick']).toBe('old.pem');
    expect(text(fixture)).toContain('The file type image/png is not accepted');
    expect(buttonOf(fixture)?.disabled).toBe(false);
  });

  it('refuses a file above the cap before sending it', async () => {
    const client = clientOf(okEnvelope({ name: 'big.pem' }));
    const { fixture, form } = await render(WITH_UPLOAD, client);
    choose(fixture, new File([new Uint8Array(17)], 'big.pem', { type: 'text/plain' }));
    await fixture.whenStable();
    fixture.detectChanges();
    expect(client.uploads).toHaveLength(0);
    expect(form.group.getRawValue()['pick']).toBe('old.pem');
    expect(text(fixture)).toContain('The file is above 16 bytes');
  });

  it('keeps focus and the form usable while the upload runs, and holds only the submit back', async () => {
    const client = clientOf(okEnvelope({ name: 'new.pem' }), true);
    const { fixture, form } = await render(WITH_UPLOAD, client);
    const button = buttonOf(fixture);
    button?.focus();
    choose(fixture, new File(['pem'], 'new.pem', { type: 'text/plain' }));
    expect(button?.getAttribute('aria-busy')).toBe('true');
    expect(button?.getAttribute('aria-disabled')).toBe('true');
    expect(button?.disabled).toBe(false);
    expect(document.activeElement).toBe(button);
    const status = (fixture.nativeElement as HTMLElement).querySelector('.upload__status');
    expect(status?.textContent).toContain('Uploading the file new.pem');
    expect(form.uploading()).toBe(true);
    expect(form.pending()).toBe(false);
    expect(await form.submit()).toBeNull();
    expect(client.callsOf('demo.key.use')).toHaveLength(0);
    (client as HeldUploads).arrived.next(okEnvelope({ name: 'new.pem' }));
    (client as HeldUploads).arrived.complete();
    await fixture.whenStable();
    fixture.detectChanges();
    expect(form.uploading()).toBe(false);
    expect(button?.getAttribute('aria-busy')).toBeNull();
    expect(button?.getAttribute('aria-disabled')).toBeNull();
    expect(document.activeElement).toBe(button);
  });

  it('does not open the picker while the upload runs', async () => {
    const client = clientOf(okEnvelope({ name: 'new.pem' }), true);
    const { fixture } = await render(WITH_UPLOAD, client);
    const input = (fixture.nativeElement as HTMLElement).querySelector<HTMLInputElement>(
      '.upload__input',
    );
    const open = jest.spyOn(input as HTMLInputElement, 'click');
    buttonOf(fixture)?.click();
    expect(open).toHaveBeenCalledTimes(1);
    choose(fixture, new File(['pem'], 'new.pem', { type: 'text/plain' }));
    buttonOf(fixture)?.click();
    expect(open).toHaveBeenCalledTimes(1);
  });

  it('takes the value and the announcement from the answer when the server renames the file', async () => {
    const client = clientOf(okEnvelope({ name: 'renamed.pem' }));
    const { fixture, form } = await render(WITH_UPLOAD, client);
    choose(fixture, new File(['pem'], 'new.pem', { type: 'text/plain' }));
    await fixture.whenStable();
    fixture.detectChanges();
    expect(client.uploads[0].params).toEqual({ name: 'new.pem' });
    expect(form.group.getRawValue()['pick']).toBe('renamed.pem');
    expect(text(fixture)).toContain('The file renamed.pem is uploaded');
    expect(text(fixture)).not.toContain('The file new.pem is uploaded');
  });

  it('clears the message of a failed upload when the next one succeeds', async () => {
    const client = clientOf(okEnvelope({ name: 'new.pem' }));
    client.answer('demo.key.upload', [
      errorEnvelope({ code: 'validation', key: 'keel.error.file_type', params: { type: 'x' } }),
      okEnvelope({ name: 'new.pem' }),
    ]);
    const { fixture } = await render(WITH_UPLOAD, client);
    choose(fixture, new File(['x'], 'a.png'));
    await fixture.whenStable();
    fixture.detectChanges();
    expect(text(fixture)).toContain('The file type x is not accepted');
    choose(fixture, new File(['x'], 'new.pem'));
    await fixture.whenStable();
    fixture.detectChanges();
    expect(text(fixture)).not.toContain('is not accepted');
  });

  it('aborts the request when the form is destroyed', async () => {
    const client = clientOf(okEnvelope({ name: 'new.pem' }), true);
    const { fixture, form } = await render(WITH_UPLOAD, client);
    choose(fixture, new File(['pem'], 'new.pem'));
    expect((client as HeldUploads).arrived.observed).toBe(true);
    form.destroy();
    expect((client as HeldUploads).arrived.observed).toBe(false);
  });

  it('accepts the same file twice in a row', async () => {
    const client = clientOf(okEnvelope({ name: 'new.pem' }));
    const { fixture } = await render(WITH_UPLOAD, client);
    const file = new File(['pem'], 'new.pem');
    choose(fixture, file);
    await fixture.whenStable();
    choose(fixture, file);
    await fixture.whenStable();
    expect(client.uploads).toHaveLength(2);
  });

  it('asks the options again after the upload and marks the control dirty and touched', async () => {
    const client = clientOf(okEnvelope({ name: 'new.pem' }));
    const { fixture, form } = await render(WITH_UPLOAD, client);
    const before = client.callsOf('demo.key.options').length;
    const control = form.field('pick')?.control;
    expect(control?.dirty).toBe(false);
    expect(control?.touched).toBe(false);
    choose(fixture, new File(['pem'], 'new.pem'));
    await fixture.whenStable();
    expect(client.callsOf('demo.key.options').length).toBeGreaterThan(before);
    expect(client.callsOf('demo.key.options').at(-1)?.params).toEqual({ limit: 20 });
    expect(control?.dirty).toBe(true);
    expect(control?.touched).toBe(true);
  });
});

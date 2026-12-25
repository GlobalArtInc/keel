import { TestBed, type ComponentFixture } from '@angular/core/testing';
import { KeelClient, KeelI18n } from '@globalart/keel/client';
import {
  MATRIX_FILTER_ROWS,
  KeelFieldComponent,
  applyAnswer,
  applyCallError,
  bodyOf,
  buildForm,
  matrixShapeOf,
  splitFindings,
  submittedRows,
  type KeelForm,
} from '@globalart/keel/forms';
import type { Choice, Descriptor } from '@globalart/keel/meta';
import { KeelMockClient, okEnvelope } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import { setBox } from './matrix-edit';

const MESSAGES = {
  demo: {
    note: {
      databases: 'Access',
      'databases.title': 'Database on prod1',
      'databases.read': 'R',
      'databases.read.full': 'Can read',
      'databases.write': 'W',
      'databases.write.full': 'Can write',
      'databases.change': 'Ch',
      'databases.change.full': 'Can change',
      'databases.hint': 'R reads',
    },
  },
  keel: {
    form: { cut: 'Only part is shown' },
    schema: { required: 'Required' },
    error: { validation: 'Invalid' },
  },
  phx: { unlimited: 'No limit' },
};

const GRANT = {
  type: 'object',
  properties: {
    database: { type: 'string', 'x-ui': { key: true } },
    read: { type: 'boolean' },
    write: { type: 'boolean', 'x-ui': { implies: ['read'] } },
    change: { type: 'boolean', 'x-ui': { implies: ['read', 'write'] } },
  },
  required: ['database', 'read', 'write', 'change'],
};

const SHAPE = matrixShapeOf(GRANT, {});

function row(database: string, ...boxes: string[]): Record<string, unknown> {
  return {
    database,
    read: boxes.includes('read'),
    write: boxes.includes('write'),
    change: boxes.includes('change'),
  };
}

function descriptor(): Descriptor {
  return {
    keel: 1,
    name: 'demo.note.edit',
    module: 'demo',
    kind: 'form',
    mode: 'write',
    access: { level: 'user' },
    params: {
      type: 'object',
      properties: {
        databases: {
          type: 'array',
          items: { $ref: '#/$defs/Grant' },
          default: [],
          'x-keel': { options: 'db.options' },
          'x-ui': { control: 'matrix' },
        },
      },
      $defs: { Grant: GRANT },
    },
    result: { type: 'object' },
    ui: { title: 'demo.note.edit.title', pages: [{ id: 'main', fields: ['databases'] }] },
  };
}

function choices(count: number): Choice[] {
  return Array.from({ length: count }, (_, index) => ({
    value: `db${index}`,
    label: `database ${index}`,
  }));
}

interface Rendered {
  fixture: ComponentFixture<KeelFieldComponent>;
  form: KeelForm;
  client: KeelMockClient;
}

async function render(
  rows: Choice[],
  values: Record<string, unknown> = {},
  pages: Choice[][] = [rows],
): Promise<Rendered> {
  const client = new KeelMockClient({ catalogue: { lang: 'en', messages: MESSAGES } });
  client.answer(
    'db.options',
    pages.map((page, index) => okEnvelope({ data: page, more: index < pages.length - 1 })),
  );
  TestBed.configureTestingModule({
    imports: [KeelFieldComponent],
    providers: [providePhoenixIcons(), { provide: KeelClient, useValue: client }],
  });
  await TestBed.inject(KeelI18n).load('en');
  const form = buildForm(descriptor(), { client, values });
  const field = form.field('databases');
  if (field === undefined) {
    throw new Error('no field databases');
  }
  const fixture = TestBed.createComponent(KeelFieldComponent);
  fixture.componentRef.setInput('field', field);
  fixture.detectChanges();
  await fixture.whenStable();
  fixture.detectChanges();
  return { fixture, form, client };
}

function root(fixture: ComponentFixture<KeelFieldComponent>): HTMLElement {
  return fixture.nativeElement;
}

function box(fixture: ComponentFixture<KeelFieldComponent>, name: string): HTMLInputElement {
  const found = root(fixture).querySelector<HTMLInputElement>(`input[aria-label="${name}"]`);
  if (found === null) {
    throw new Error(`no box ${name}`);
  }
  return found;
}

function click(fixture: ComponentFixture<KeelFieldComponent>, name: string): void {
  box(fixture, name).click();
  fixture.detectChanges();
}

describe('matrix logic', () => {
  it('reads the key and the boolean columns with their implications from the items', () => {
    expect(SHAPE).toEqual({
      key: 'database',
      columns: [
        { name: 'read', implies: [] },
        { name: 'write', implies: ['read'] },
        { name: 'change', implies: ['read', 'write'] },
      ],
    });
  });

  it('setting a box sets what it implies and clearing a box clears what implies it', () => {
    const written = setBox([], SHAPE, 'a', 'write', true, []);
    expect(written).toEqual([row('a', 'read', 'write')]);
    const changed = setBox(written, SHAPE, 'a', 'change', true, []);
    expect(changed).toEqual([row('a', 'read', 'write', 'change')]);
    expect(setBox(changed, SHAPE, 'a', 'read', false, [])).toEqual([]);
    expect(setBox(changed, SHAPE, 'a', 'write', false, [])).toEqual([row('a', 'read')]);
  });

  it('a locked box keeps its value whatever is set or cleared around it', () => {
    const held = [row('a', 'read', 'write', 'change')];
    expect(setBox(held, SHAPE, 'a', 'read', false, ['change'])).toEqual([row('a', 'change')]);
    expect(setBox(held, SHAPE, 'a', 'change', false, ['change'])).toEqual(held);
    expect(setBox([row('a', 'change')], SHAPE, 'a', 'write', true, ['read'])).toEqual([
      row('a', 'write', 'change'),
    ]);
  });

  it('keeps the rows it was not asked about and sends only rows with a box set', () => {
    const value = [row('kept', 'read'), row('empty')];
    expect(setBox(value, SHAPE, 'b', 'read', true, []).map((held) => held['database'])).toEqual([
      'kept',
      'empty',
      'b',
    ]);
    expect(submittedRows(value, SHAPE)).toEqual([row('kept', 'read')]);
  });

  it('puts a finding on a row by the index of the submitted rows, a column or not', () => {
    const submitted = [row('a', 'read'), row('b', 'read')];
    const split = splitFindings(
      [
        { path: 'databases[1].write', code: 'x', key: 'k1' },
        { path: 'databases[0]', code: 'x', key: 'k2' },
        { path: 'databases[5]', code: 'x', key: 'k3' },
        { path: 'databases[]', code: 'x', key: 'k4' },
        { path: 'databases', code: 'x', key: 'k5' },
      ],
      'databases',
      submitted,
      'database',
    );
    expect(split.rows.get('b')?.map((held) => held.column)).toEqual(['write']);
    expect(split.rows.get('a')?.map((held) => held.column)).toEqual([null]);
    expect(split.rest.map((finding) => finding.key)).toEqual(['k3', 'k4', 'k5']);
  });
});

describe('the matrix control', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('draws a bordered table of the options with the muted hint and a named box per column', async () => {
    const { fixture, client } = await render([
      { value: 'a', label: 'alpha', hint: 'owned by this login' },
      { value: 'b', label: 'beta' },
    ]);
    expect(client.calls.map((call) => call.func)).toEqual(['db.options']);
    const table = root(fixture).querySelector('[role=table]');
    expect(table?.querySelector('.head__title')?.textContent).toBe('Database on prod1');
    expect([...(table?.querySelectorAll('.head__column') ?? [])].map((c) => c.textContent)).toEqual(
      ['R', 'W', 'Ch'],
    );
    expect(
      [...(table?.querySelectorAll('.head__column') ?? [])].map((c) =>
        c.getAttribute('aria-label'),
      ),
    ).toEqual(['Can read', 'Can write', 'Can change']);
    expect(table?.querySelector('.row__hint')?.textContent).toBe('owned by this login');
    expect(root(fixture).querySelectorAll('.row')).toHaveLength(2);
    expect(box(fixture, 'alpha, Can write')).not.toBeNull();
    expect(root(fixture).querySelectorAll('.cell__label')).toHaveLength(6);
  });

  it('the letter of a box sits inside its label, so a click on it flips the box and a locked box stays', async () => {
    const { fixture } = await render([
      { value: 'a', label: 'alpha' },
      { value: 'b', label: 'beta', locked: ['write'] },
    ]);
    const letter = (name: string): HTMLElement => {
      const found = box(fixture, name).closest('label')?.querySelector<HTMLElement>('.cell__label');
      if (found === null || found === undefined) {
        throw new Error(`no letter in the label of ${name}`);
      }
      return found;
    };
    letter('alpha, Can read').click();
    fixture.detectChanges();
    expect(box(fixture, 'alpha, Can read').checked).toBe(true);
    letter('beta, Can write').click();
    fixture.detectChanges();
    expect(box(fixture, 'beta, Can write').checked).toBe(false);
  });

  it('a click on W sets R, a click on R clears both, and the value holds only rows with a box', async () => {
    const { fixture, form } = await render(choices(2));
    click(fixture, 'database 0, Can write');
    expect(box(fixture, 'database 0, Can read').checked).toBe(true);
    expect(bodyOf(form)['databases']).toEqual([row('db0', 'read', 'write')]);
    click(fixture, 'database 0, Can read');
    expect(box(fixture, 'database 0, Can write').checked).toBe(false);
    expect(bodyOf(form)['databases']).toEqual([]);
  });

  it('a locked box is disabled and keeps what the form holds', async () => {
    const { fixture, form } = await render([{ value: 'a', label: 'alpha', locked: ['change'] }], {
      databases: [row('a', 'read', 'write', 'change')],
    });
    expect(box(fixture, 'alpha, Can change').disabled).toBe(true);
    expect(box(fixture, 'alpha, Can change').checked).toBe(true);
    click(fixture, 'alpha, Can read');
    expect(form.group.getRawValue()['databases']).toEqual([row('a', 'change')]);
  });

  it('sends only the rows with a box set, also when the form held an empty one', async () => {
    const { form } = await render(choices(2), {
      databases: [row('db0'), row('db1', 'read')],
    });
    expect(bodyOf(form)['databases']).toEqual([row('db1', 'read')]);
  });

  it('says so when the options are empty', async () => {
    const { fixture } = await render([]);
    expect(root(fixture).querySelector('.empty')?.textContent).toBe('Nothing found');
  });

  it('says under the table that a recompute cut the list, and only then', async () => {
    const { fixture, form } = await render(choices(1));
    expect(root(fixture).querySelector('.cut')).toBeNull();
    applyAnswer(form, { options: { databases: choices(2) }, more: { databases: true } });
    fixture.detectChanges();
    expect(root(fixture).querySelector('.cut')?.textContent).toBe('Only part is shown');
    expect(root(fixture).querySelectorAll('.row')).toHaveLength(2);
  });

  it('asks for the next pages of the options until there are none', async () => {
    const { fixture, client } = await render([], {}, [
      choices(2),
      [{ value: 'c', label: 'gamma' }],
    ]);
    expect(client.calls.map((call) => call.func)).toEqual(['db.options', 'db.options']);
    expect(root(fixture).querySelectorAll('.row')).toHaveLength(3);
  });

  it('offers no filter at the limit', async () => {
    const { fixture } = await render(choices(MATRIX_FILTER_ROWS));
    expect(root(fixture).querySelector('phx-searchbar')).toBeNull();
  });

  it('offers a filter above the rows past the limit', async () => {
    const { fixture } = await render(choices(MATRIX_FILTER_ROWS + 1));
    expect(root(fixture).querySelectorAll('.row')).toHaveLength(MATRIX_FILTER_ROWS + 1);
    const input = root(fixture).querySelector<HTMLInputElement>('phx-searchbar input');
    expect(input).not.toBeNull();
    if (input !== null) {
      input.value = 'database 200';
      input.dispatchEvent(new Event('input'));
    }
    fixture.detectChanges();
    expect(root(fixture).querySelectorAll('.row')).toHaveLength(1);
  });

  it('shows an error on databases[1] and on databases[1].write at the row of the second sent box', async () => {
    const { fixture, form } = await render(choices(3), {
      databases: [row('db0', 'read'), row('db2', 'read', 'write')],
    });
    applyCallError(form, {
      code: 'validation',
      key: 'keel.error.validation',
      fields: [
        { path: 'databases[1].write', code: 'bad', key: 'keel.error.validation' },
        { path: 'databases', code: 'bad', key: 'keel.schema.required' },
      ],
    });
    fixture.detectChanges();
    const rows = [...root(fixture).querySelectorAll('.row')];
    expect(rows.map((held) => held.querySelector('.row__error') !== null)).toEqual([
      false,
      false,
      true,
    ]);
    expect(rows[2]?.querySelector('.row__error')?.textContent).toContain('Invalid');
    expect(box(fixture, 'database 2, Can write').getAttribute('aria-invalid')).toBe('true');
    expect(box(fixture, 'database 2, Can read').getAttribute('aria-invalid')).toBeNull();
    expect(root(fixture).querySelectorAll('phx-field-error')).toHaveLength(2);
  });
});

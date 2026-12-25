import { resolve } from 'node:path';
import type { CallOptions } from '@globalart/keel/client';
import {
  RECOMPUTE_DEBOUNCE_MS,
  buildForm,
  findingsOf,
  recomputeBody,
  type FormField,
  type KeelForm,
  type RecomputeAnswer,
  type RecomputeRequest,
} from '@globalart/keel/forms';
import type { Choice, Descriptor, Envelope } from '@globalart/keel/meta';
import { KeelMockClient, errorEnvelope, okEnvelope, readDump } from '@globalart/keel/testing';
import { Observable, type Subscriber } from 'rxjs';

const DUMP = readDump(resolve(__dirname, '../../../../../contracts/dump'), 'admin');
const RECOMPUTE = 'hosting.database.recompute';
const DATABASE = 'hosting.database.create';
const LOGIN = 'hosting.database.user.create';
const PASSWORD = 'typed before the server';
const PLAIN = ['hosting.database.options', 'hosting.database.user.options'];

function descriptor(name: string): Descriptor {
  const found = DUMP.descriptors.find((entry) => entry.name === name);
  if (found === undefined) {
    throw new Error(`the dump has no ${name}`);
  }
  return found;
}

function choices(...names: string[]): Choice[] {
  return names.map((name) => ({ value: name, label: name }));
}

function narrowed(name: string, values: Record<string, unknown>, more = false): RecomputeAnswer {
  return {
    values,
    options: { existing: choices(`${name}_app`), rights: choices(`${name}_shop`, `${name}_blog`) },
    more: { existing: more, rights: more },
  };
}

class ServedClient extends KeelMockClient {
  private readonly waiting: { request: RecomputeRequest; reply: Subscriber<Envelope> }[] = [];

  override call<T = unknown>(
    func: string,
    params: unknown = {},
    options: CallOptions = {},
  ): Observable<Envelope<T>> {
    if (func !== RECOMPUTE) {
      return super.call<T>(func, params, options);
    }
    this.calls.push({ func, params, options });
    return new Observable<Envelope>((reply) => {
      const entry = { request: params as RecomputeRequest, reply };
      this.waiting.push(entry);
      return () => {
        const at = this.waiting.indexOf(entry);
        if (at >= 0) {
          this.waiting.splice(at, 1);
        }
      };
    }) as Observable<Envelope<T>>;
  }

  get asked(): RecomputeRequest[] {
    return this.waiting.map((entry) => entry.request);
  }

  reply(answer: RecomputeAnswer, at = 0): void {
    const [entry] = this.waiting.splice(at, 1);
    if (entry === undefined) {
      throw new Error('no recompute is waiting for an answer');
    }
    entry.reply.next(okEnvelope(answer));
    entry.reply.complete();
  }
}

function open(name: string): { client: ServedClient; form: KeelForm } {
  const client = new ServedClient();
  for (const func of PLAIN) {
    client.answer(func, okEnvelope({ data: choices('foreign'), more: false }));
  }
  client.answer('hosting.user.options', okEnvelope({ data: choices('alice'), more: false }));
  client.answer(
    'hosting.database.server.options',
    okEnvelope({ data: choices('local'), more: false }),
  );
  client.answer(name, okEnvelope({ id: 'made' }));
  return { client, form: buildForm(descriptor(name), { client, params: { access: 'new' } }) };
}

function fieldOf(form: KeelForm, name: string): FormField {
  const field = form.field(name);
  if (field === undefined) {
    throw new Error(`the form has no ${name}`);
  }
  return field;
}

function offered(form: KeelForm, name: string): string[] {
  return (fieldOf(form, name).options?.choices() ?? []).map((choice) => choice.value);
}

describe('the forms of databases', () => {
  beforeEach(() => jest.useFakeTimers());
  afterEach(() => jest.useRealTimers());

  it.each([
    [DATABASE, 'existing', ['here_app'], ['there_app'], 'APP'],
    [LOGIN, 'rights', ['here_shop', 'here_blog'], ['there_shop', 'there_blog'], 'SHOP'],
  ])(
    '%s: %s is narrowed on opening and holds the narrowed options until the next recompute',
    (name, field, here, there, typed) => {
      const { client, form } = open(name);
      const options = fieldOf(form, field).options;
      expect(client.asked).toEqual([
        { values: expect.objectContaining({ server: 'local' }), changed: 'server' },
      ]);
      client.reply(narrowed('here', { existing: null, rights: [] }));
      options?.search('');
      expect(offered(form, field)).toEqual(here);
      options?.search(typed);
      expect(offered(form, field)).toEqual([here[0]]);

      form.group.controls['server'].setValue('prod1');
      jest.advanceTimersByTime(RECOMPUTE_DEBOUNCE_MS);
      client.reply(narrowed('there', { existing: null, rights: [] }));
      options?.search('');
      expect(offered(form, field)).toEqual(there);
      expect(PLAIN.flatMap((func) => client.callsOf(func))).toEqual([]);
      form.destroy();
    },
  );

  it('a chosen value that the new options do not hold is cleared', () => {
    const { client, form } = open(LOGIN);
    client.reply(narrowed('here', { rights: [] }));
    form.group.controls['rights'].setValue([{ database: 'here_shop', read: true }]);
    form.group.controls['server'].setValue('prod1');
    jest.advanceTimersByTime(RECOMPUTE_DEBOUNCE_MS);
    client.reply(narrowed('there', { rights: [] }));
    expect(form.group.controls['rights'].value).toEqual([]);
    form.destroy();
  });

  it('what the person chose while the answer was on its way is kept and asked about again', () => {
    const { client, form } = open(LOGIN);
    const ticked = [{ database: 'here_shop', read: true }];
    form.group.controls['rights'].setValue(ticked);
    client.reply(narrowed('here', { rights: [] }));
    expect(form.group.controls['rights'].value).toBe(ticked);
    expect(client.asked.map((request) => request.values['rights'])).toEqual([ticked]);
    client.reply(narrowed('here', { rights: ticked }));
    expect(form.group.controls['rights'].value).toEqual(ticked);
    expect(client.asked).toEqual([]);
    form.destroy();
  });

  it('an answer on opening fills no field whose options it does not name', () => {
    const { client, form } = open(LOGIN);
    client.reply({ values: { name: 'suggested', rights: [] }, options: { rights: [] } });
    expect(form.group.controls['name'].value).toBeNull();
    form.destroy();
  });

  it('an answer that comes after the one of a later change is dropped', () => {
    const { client, form } = open(LOGIN);
    client.reply(narrowed('here', { rights: [] }));
    form.group.controls['server'].setValue('prod1');
    jest.advanceTimersByTime(RECOMPUTE_DEBOUNCE_MS / 2);
    form.group.controls['owner'].setValue('alice');
    jest.advanceTimersByTime(RECOMPUTE_DEBOUNCE_MS);
    expect(client.asked.map((request) => request.changed)).toEqual(['server', 'owner']);
    client.reply(narrowed('late', { rights: [] }), 1);
    client.reply(narrowed('early', { rights: [] }));
    expect(offered(form, 'rights')).toEqual(['late_shop', 'late_blog']);
    form.destroy();
  });

  it('a list that was cut says so until a whole one comes', () => {
    const { client, form } = open(LOGIN);
    client.reply(narrowed('here', { rights: [] }, true));
    expect(fieldOf(form, 'rights').cut()).toBe(true);
    form.group.controls['server'].setValue('prod1');
    jest.advanceTimersByTime(RECOMPUTE_DEBOUNCE_MS);
    client.reply(narrowed('there', { rights: [] }));
    expect(fieldOf(form, 'rights').cut()).toBe(false);
    form.destroy();
  });

  it.each([DATABASE, LOGIN])(
    '%s: a typed password is in no request but the submit',
    async (name) => {
      const { client, form } = open(name);
      client.reply(narrowed('here', {}));
      for (const [control, value] of Object.entries({
        name: 'shop',
        login: 'app',
        password: PASSWORD,
        server: 'prod1',
      })) {
        form.group.controls[control]?.setValue(value);
      }
      jest.advanceTimersByTime(RECOMPUTE_DEBOUNCE_MS);
      expect(client.callsOf(RECOMPUTE)).toHaveLength(2);
      client.reply(narrowed('there', {}));
      expect(form.group.controls['password'].value).toBe(PASSWORD);
      expect((await form.submit())?.ok).toBe(true);
      const holding = client.calls.filter((call) => JSON.stringify(call).includes(PASSWORD));
      expect(holding.map((call) => call.func)).toEqual([name]);
      form.destroy();
    },
  );
});

describe('a refused submission of a narrowed form', () => {
  const UNREADY = 'hosting.database.error.unready';
  const SHOP = '01J8A0000000000000000000A1';
  const TICKED = [{ database: SHOP, read: true, write: false, change: false }];

  beforeEach(() => jest.useFakeTimers());
  afterEach(() => jest.useRealTimers());

  function filled(): { client: ServedClient; form: KeelForm } {
    const { client, form } = open(LOGIN);
    client.reply({ values: { rights: [] }, options: { rights: choices(SHOP) } });
    form.group.patchValue({ name: 'app', password: PASSWORD, rights: TICKED });
    client.answer(
      LOGIN,
      errorEnvelope({
        code: 'validation',
        key: UNREADY,
        fields: [{ path: 'rights' }, { path: '' }],
      }),
    );
    return { client, form };
  }

  it('asks the recompute once more and keeps what was typed and what was refused', async () => {
    const { client, form } = filled();
    expect((await form.submit())?.ok).toBe(false);
    expect(client.asked).toEqual([
      { values: expect.objectContaining({ server: 'local', rights: TICKED }), changed: 'server' },
    ]);
    expect(JSON.stringify(client.asked)).not.toContain(PASSWORD);
    const told = form.unmapped();
    expect(told).toHaveLength(1);
    client.reply({
      values: {
        name: 'suggested',
        rights: [{ change: false, database: SHOP, read: true, write: false }],
      },
      options: { rights: choices(SHOP) },
      errors: [{ path: '', code: 'late', key: 'late' }],
    });
    expect(offered(form, 'rights')).toEqual([SHOP]);
    expect(form.group.getRawValue()).toEqual(
      expect.objectContaining({ name: 'app', password: PASSWORD, rights: TICKED }),
    );
    expect(findingsOf(form.group.controls['rights']).map((finding) => finding.key)).toEqual([
      UNREADY,
    ]);
    expect(form.unmapped().map((finding) => finding.key)).toEqual([UNREADY, 'late']);
    expect(PLAIN.flatMap((func) => client.callsOf(func))).toEqual([]);
    form.destroy();
  });

  it('takes away a choice that is gone from the server', async () => {
    const { client, form } = filled();
    await form.submit();
    client.reply(narrowed('there', { rights: [] }));
    expect(form.group.controls['rights'].value).toEqual([]);
    expect(offered(form, 'rights')).toEqual(['there_shop', 'there_blog']);
    form.destroy();
  });

  it('starts no second request while one is on its way', async () => {
    const { client, form } = filled();
    form.group.controls['server'].setValue('prod1');
    jest.advanceTimersByTime(RECOMPUTE_DEBOUNCE_MS);
    expect(client.asked).toHaveLength(1);
    await form.submit();
    expect(client.callsOf(RECOMPUTE)).toHaveLength(2);
    form.destroy();
  });

  it('starts none when no recompute named the options of a field', async () => {
    const { client, form } = open(LOGIN);
    client.reply({ values: {} });
    form.group.patchValue({ name: 'app', password: PASSWORD });
    client.answer(LOGIN, errorEnvelope({ code: 'validation', key: UNREADY }));
    await form.submit();
    expect(client.callsOf(RECOMPUTE)).toHaveLength(1);
    expect(client.callsOf('hosting.database.options')).toHaveLength(1);
    form.destroy();
  });
});

describe('the body of a recompute', () => {
  it('leaves secrets and password controls out at any depth and keeps the rest', () => {
    const secret = { type: 'string', 'x-keel': { secret: true } };
    const access = {
      type: 'object',
      properties: { login: { type: 'string' }, token: { $ref: '#/$defs/Token' } },
    };
    const form = buildForm(
      {
        keel: 1,
        name: 'demo.note.edit',
        module: 'demo',
        kind: 'form',
        mode: 'write',
        access: { level: 'user' },
        params: {
          type: 'object',
          properties: {
            name: { type: 'string' },
            typed: { type: ['string', 'null'], 'x-ui': { control: 'password' } },
            nested: { type: 'object', properties: { deep: { $ref: '#/$defs/Access' } } },
            rows: { type: 'array', items: { $ref: '#/$defs/Access' } },
            mode: { oneOf: [{ type: 'null' }, { $ref: '#/$defs/Access' }, { type: 'string' }] },
            headers: { type: 'object', additionalProperties: secret },
          },
          $defs: { Token: secret, Access: access },
        },
        result: { type: 'object' },
        ui: { title: 'demo.note.edit.title' },
      },
      {
        values: {
          name: 'n',
          typed: 'hidden',
          nested: { deep: { login: 'a', token: 'hidden' } },
          rows: [{ login: 'b', token: 'hidden' }],
          mode: { login: 'c', token: 'hidden' },
          headers: { authorization: 'hidden' },
        },
      },
    );
    expect(recomputeBody(form)).toEqual({
      name: 'n',
      nested: { deep: { login: 'a' } },
      rows: [{ login: 'b' }],
      mode: { login: 'c' },
      headers: {},
    });
    form.destroy();
  });
});

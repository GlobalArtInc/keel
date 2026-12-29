import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import type { Descriptor } from '@globalart/keel/meta';
import { KeelMockClient, errorEnvelope } from '@globalart/keel/testing';
import { buildForm, type FormField, type KeelForm } from './model';
import { bodyOf } from './submit';
import { findingsOf } from './validators';

const FIXTURES = resolve(__dirname, '../../../../../contracts/fixtures');

function load<T>(name: string): T {
  return JSON.parse(readFileSync(join(FIXTURES, name), 'utf8')) as T;
}

const EDIT = load<Descriptor>('descriptor-dns-zone-edit.json');

describe('buildForm in create mode', () => {
  it('a field the screen names takes the screen value unless the given values hold one', () => {
    const form = buildForm(EDIT, { params: { account: 'acc-1', ttl: 300 }, values: { ttl: 60 } });
    expect(form.mode).toBe('create');
    expect(form.field('account')?.control.value).toBe('acc-1');
    expect(form.field('ttl')?.control.value).toBe(60);
  });
});

describe('buildForm with a remote select that starts with a value', () => {
  it('looks the label of the initial value up once and shows it', () => {
    const client = new KeelMockClient({
      answers: {
        'keel.account.options': {
          ok: true,
          data: { data: [{ value: 'acme-1', label: 'Acme' }], more: false },
          meta: { requestId: 'req-model' },
        },
      },
    });
    const form = buildForm(EDIT, { values: { account: 'acme-1' }, client });
    expect(client.callsOf('keel.account.options')).toHaveLength(1);
    expect(form.field('account')?.options?.options()).toEqual([{ value: 'acme-1', label: 'Acme' }]);
  });
});

const DUMP = resolve(__dirname, '../../../../../contracts/dump/admin/functions');
const CHANNEL_SET = JSON.parse(
  readFileSync(join(DUMP, 'notify.channel.set.json'), 'utf8'),
) as Descriptor;

const EMAIL = {
  host: 'mail.example.org',
  port: 587,
  security: 'starttls',
  username: 'keel',
  from: 'keel@example.org',
  to: 'ops@example.org',
};

const CHANNEL = {
  id: '01J8A0000000000000000000C1',
  kind: 'email',
  name: 'Operations',
  enabled: true,
  email: { ...EMAIL, hasPassword: true },
};

function part(form: KeelForm, property: string): FormField {
  const found = form.field('email')?.parts.find((entry) => entry.name === `email.${property}`);
  if (found === undefined) {
    throw new Error(`the group email has no part ${property}`);
  }
  return found;
}

describe('buildForm with an object parameter', () => {
  it('never shows a secret, sends none while it is empty and drops what is not declared', () => {
    const email = { ...CHANNEL.email, password: 'from the answer' };
    const form = buildForm(CHANNEL_SET, { values: { ...CHANNEL, email } });
    expect(part(form, 'password').control.value).toBeNull();
    expect(form.field('email')?.control.value).not.toHaveProperty('password');
    expect(bodyOf(form)['email']).toStrictEqual(EMAIL);
  });

  it('sends a typed secret until the form is destroyed', () => {
    const form = buildForm(CHANNEL_SET, { values: CHANNEL });
    part(form, 'password').control.setValue('hunter2');
    expect(bodyOf(form)['email']).toStrictEqual({ ...EMAIL, password: 'hunter2' });
    expect(form.group.dirty).toBe(true);
    form.destroy();
    part(form, 'password').control.setValue('later');
    expect(bodyOf(form)['email']).toStrictEqual({ ...EMAIL, password: 'hunter2' });
  });

  it('sends null for an untouched optional object and finds nothing in it', () => {
    const form = buildForm(CHANNEL_SET, { values: { kind: 'email', name: 'Operations' } });
    expect(part(form, 'security').control.value).toBe('none');
    expect(form.group.valid).toBe(true);
    expect(bodyOf(form)['email']).toBeNull();
  });

  it('requires the inner properties once the object is filled in', () => {
    const form = buildForm(CHANNEL_SET, { values: { kind: 'email', name: 'Operations' } });
    part(form, 'host').control.setValue('mail.example.org');
    expect(part(form, 'port').required()).toBe(true);
    expect(part(form, 'username').required()).toBe(false);
    expect(findingsOf(part(form, 'port').control)).toEqual([
      expect.objectContaining({ path: 'email.port', key: 'keel.schema.required' }),
    ]);
    expect(findingsOf(part(form, 'host').control)).toEqual([]);
    expect(form.group.valid).toBe(false);

    part(form, 'host').control.setValue('');
    expect(part(form, 'port').required()).toBe(false);
    expect(findingsOf(part(form, 'port').control)).toEqual([]);
    expect(form.group.valid).toBe(true);
  });

  it('disables the parts while the object is hidden', () => {
    const form = buildForm(CHANNEL_SET, { values: { kind: 'webhook', name: 'Operations' } });
    expect(part(form, 'host').control.disabled).toBe(true);
    form.group.controls['kind'].setValue('email');
    expect(part(form, 'host').control.disabled).toBe(false);
  });

  it('puts a refusal of one property on its part and drops it on an edit', async () => {
    const refusal = { path: 'email.password', key: 'notify.channel.error.password_again' };
    const client = new KeelMockClient({
      answers: {
        'notify.channel.set': errorEnvelope({
          code: 'validation',
          key: 'keel.error.validation',
          fields: [refusal],
        }),
      },
    });
    const form = buildForm(CHANNEL_SET, { values: CHANNEL, client });
    await form.submit();
    expect(findingsOf(part(form, 'password').control)).toEqual([expect.objectContaining(refusal)]);
    expect(part(form, 'password').control.touched).toBe(true);
    expect(findingsOf(part(form, 'host').control)).toEqual([]);
    expect(form.unmapped()).toEqual([]);

    part(form, 'password').control.setValue('hunter2');
    expect(findingsOf(part(form, 'password').control)).toEqual([]);
    expect(form.group.valid).toBe(true);
  });
});

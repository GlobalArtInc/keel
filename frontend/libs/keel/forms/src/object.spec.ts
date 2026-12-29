import { fieldSchemaOf, type FieldSchema } from './mapping';
import { dropSecretProperties, isBlankObject, splitObjectFindings, wireObject } from './object';

function shapesOf(properties: Record<string, unknown>): FieldSchema[] {
  return Object.entries(properties).map(([name, property]) => fieldSchemaOf(name, property, {}));
}

const MAIL = shapesOf({
  host: { type: 'string' },
  port: { type: 'integer' },
  security: { type: 'string', enum: ['none', 'tls'], default: 'none' },
  implicit: { type: 'boolean' },
  username: { type: ['string', 'null'] },
  password: { type: ['string', 'null'], 'x-keel': { secret: true } },
});

const NESTED = shapesOf({
  tls: {
    anyOf: [
      { type: 'object', properties: { key: { type: ['string', 'null'] } } },
      { type: 'null' },
    ],
  },
});

describe('isBlankObject', () => {
  it('counts empty values and initial defaults as unset', () => {
    for (const value of [null, {}, { security: 'none' }, { host: '', implicit: false }]) {
      expect(isBlankObject(value, MAIL)).toBe(true);
    }
    for (const value of [{ security: 'tls' }, { port: 25 }, { implicit: true }]) {
      expect(isBlankObject(value, MAIL)).toBe(false);
    }
  });
});

describe('wireObject', () => {
  it('sends declared properties, an empty nullable one as null and no empty secret', () => {
    const value = {
      host: 'mail',
      port: null,
      security: 'none',
      implicit: false,
      username: '',
      password: '',
      hasPassword: true,
    };
    expect(wireObject(value, MAIL)).toStrictEqual({
      host: 'mail',
      security: 'none',
      implicit: false,
      username: null,
    });
    expect(wireObject({ password: 'typed' }, MAIL)).toStrictEqual({
      username: null,
      password: 'typed',
    });
  });

  it('goes into a nested object', () => {
    expect(wireObject({ tls: { key: '' } }, NESTED)).toStrictEqual({ tls: null });
    expect(wireObject({ tls: { key: 'k', extra: 1 } }, NESTED)).toStrictEqual({
      tls: { key: 'k' },
    });
  });
});

describe('dropSecretProperties', () => {
  it('takes the secret out and keeps the rest', () => {
    expect(
      dropSecretProperties({ host: 'mail', password: 'p', hasPassword: true }, MAIL),
    ).toStrictEqual({ host: 'mail', hasPassword: true });
  });
});

describe('splitObjectFindings', () => {
  it('gives a property what is at it or under it and keeps the rest for the group', () => {
    const at = (path: string) => ({ path });
    const split = splitObjectFindings(
      [
        at('email'),
        at('email.password'),
        at('email.password.x'),
        at('email.password[0]'),
        at('email.unknown'),
        at('emails.password'),
      ],
      'email',
      ['password'],
    );
    expect(split.own).toEqual([at('email'), at('email.unknown'), at('emails.password')]);
    expect([...split.parts]).toEqual([
      ['password', [at('email.password'), at('email.password.x'), at('email.password[0]')]],
    ]);
  });
});

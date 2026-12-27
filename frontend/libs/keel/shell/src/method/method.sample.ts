import type { Descriptor, Messages } from '@globalart/keel/meta';
import { METHOD_UPDATE } from './method';

const CREATE: Descriptor = {
  keel: 1,
  name: 'auth.method.create',
  module: 'auth',
  kind: 'form',
  mode: 'write',
  access: {
    level: 'admin',
  },
  params: {
    title: 'MethodDraft',
    type: 'object',
    properties: {
      id: {
        type: ['string', 'null'],
        minLength: 1,
        maxLength: 128,
      },
      kind: {
        type: 'string',
        enum: ['google', 'microsoft', 'apple', 'facebook', 'github', 'gitlab', 'oidc'],
      },
      name: {
        type: ['string', 'null'],
        minLength: 1,
        maxLength: 60,
      },
      issuer: {
        type: ['string', 'null'],
        maxLength: 512,
        'x-ui': {
          help: 'auth.method.help.issuer',
        },
      },
      tenant: {
        type: ['string', 'null'],
        maxLength: 128,
        'x-ui': {
          help: 'auth.method.help.tenant',
        },
      },
      clientId: {
        type: 'string',
        minLength: 1,
        maxLength: 256,
      },
      secret: {
        anyOf: [
          {
            $ref: '#/$defs/Secret',
          },
          {
            type: 'null',
          },
        ],
        'x-keel': {
          secret: true,
        },
        'x-ui': {
          control: 'password',
          placeholder: 'auth.method.placeholder.secret',
          help: 'auth.method.help.secret',
        },
        maxLength: 1024,
      },
      teamId: {
        type: ['string', 'null'],
        pattern: '^[A-Z0-9]{10}$',
      },
      keyId: {
        type: ['string', 'null'],
        pattern: '^[A-Z0-9]{10}$',
      },
      privateKey: {
        anyOf: [
          {
            $ref: '#/$defs/Secret',
          },
          {
            type: 'null',
          },
        ],
        'x-keel': {
          secret: true,
        },
        'x-ui': {
          control: 'textarea',
          help: 'auth.method.help.secret',
        },
        maxLength: 4096,
      },
      audience: {
        $ref: '#/$defs/MethodAudience',
        default: 'linked',
        'x-ui': {
          control: 'switcher',
        },
      },
      group: {
        type: ['string', 'null'],
        minLength: 1,
        maxLength: 200,
        'x-ui': {
          help: 'auth.method.help.group',
        },
      },
      createLogin: {
        type: 'boolean',
        default: false,
        'x-ui': {
          control: 'checkbox',
          caption: 'auth.method.createLogin.caption',
          help: 'auth.method.help.createLogin',
        },
      },
      account: {
        anyOf: [
          {
            $ref: '#/$defs/Id',
          },
          {
            type: 'null',
          },
        ],
        'x-keel': {
          options: 'keel.account.options',
        },
      },
      level: {
        anyOf: [
          {
            $ref: '#/$defs/MethodLevel',
          },
          {
            type: 'null',
          },
        ],
        'x-ui': {
          help: 'auth.method.help.level',
        },
      },
      factor: {
        $ref: '#/$defs/MethodFactor',
        default: 'ask',
        'x-ui': {
          control: 'select',
          help: 'auth.method.help.factor',
        },
      },
    },
    required: ['kind', 'clientId'],
    $defs: {
      Secret: {
        type: 'string',
        writeOnly: true,
      },
      MethodAudience: {
        type: 'string',
        enum: ['linked', 'group'],
      },
      Id: {
        type: 'string',
        pattern: '^[0-7][0-9A-HJKMNP-TV-Z]{25}$',
        minLength: 26,
        maxLength: 26,
      },
      MethodLevel: {
        type: 'string',
        enum: ['user', 'reseller', 'admin'],
      },
      MethodFactor: {
        type: 'string',
        enum: ['ask', 'trust'],
      },
    },
  },
  result: {
    title: 'MethodSaved',
    type: 'object',
    properties: {
      id: {
        type: 'string',
      },
    },
    required: ['id'],
  },
  ui: {
    title: 'auth.method.create.title',
    pages: [
      {
        id: 'connection',
        fields: [
          'kind',
          'name',
          'issuer',
          'tenant',
          'clientId',
          'secret',
          'teamId',
          'keyId',
          'privateKey',
        ],
      },
      {
        id: 'access',
        fields: ['audience', 'group', 'createLogin', 'account', 'level'],
        show_if: {
          eq: ['kind', 'oidc'],
        },
        note: {
          text: 'auth.method.note.admins',
          show_if: {
            eq: ['level', 'admin'],
          },
        },
      },
      {
        id: 'protection',
        fields: ['factor'],
      },
    ],
    fields: {
      account: {
        show_if: {
          and: [
            {
              eq: ['audience', 'group'],
            },
            {
              truthy: 'createLogin',
            },
          ],
        },
        required_if: {
          and: [
            {
              eq: ['audience', 'group'],
            },
            {
              truthy: 'createLogin',
            },
          ],
        },
      },
      createLogin: {
        show_if: {
          eq: ['audience', 'group'],
        },
      },
      group: {
        show_if: {
          eq: ['audience', 'group'],
        },
        required_if: {
          eq: ['audience', 'group'],
        },
      },
      issuer: {
        show_if: {
          in: ['kind', ['oidc', 'gitlab']],
        },
        required_if: {
          eq: ['kind', 'oidc'],
        },
        readonly_if: {
          eq: ['$mode', 'edit'],
        },
      },
      keyId: {
        show_if: {
          eq: ['kind', 'apple'],
        },
        required_if: {
          eq: ['kind', 'apple'],
        },
      },
      kind: {
        readonly_if: {
          eq: ['$mode', 'edit'],
        },
      },
      level: {
        show_if: {
          and: [
            {
              eq: ['audience', 'group'],
            },
            {
              truthy: 'createLogin',
            },
          ],
        },
        required_if: {
          and: [
            {
              eq: ['audience', 'group'],
            },
            {
              truthy: 'createLogin',
            },
          ],
        },
      },
      name: {
        show_if: {
          eq: ['kind', 'oidc'],
        },
        required_if: {
          eq: ['kind', 'oidc'],
        },
      },
      privateKey: {
        show_if: {
          eq: ['kind', 'apple'],
        },
        required_if: {
          and: [
            {
              eq: ['kind', 'apple'],
            },
            {
              ne: ['$mode', 'edit'],
            },
          ],
        },
      },
      secret: {
        show_if: {
          ne: ['kind', 'apple'],
        },
        required_if: {
          and: [
            {
              ne: ['kind', 'apple'],
            },
            {
              ne: ['$mode', 'edit'],
            },
          ],
        },
      },
      teamId: {
        show_if: {
          eq: ['kind', 'apple'],
        },
        required_if: {
          eq: ['kind', 'apple'],
        },
      },
      tenant: {
        show_if: {
          eq: ['kind', 'microsoft'],
        },
        required_if: {
          eq: ['kind', 'microsoft'],
        },
        readonly_if: {
          eq: ['$mode', 'edit'],
        },
      },
    },
  },
};

const UPDATE: Descriptor = {
  keel: 1,
  name: 'auth.method.update',
  module: 'auth',
  kind: 'form',
  mode: 'write',
  access: {
    level: 'admin',
  },
  key: 'id',
  params: {
    title: 'MethodUpdate',
    type: 'object',
    properties: {
      id: {
        type: 'string',
        minLength: 1,
        maxLength: 128,
      },
      kind: {
        type: 'string',
        enum: ['google', 'microsoft', 'apple', 'facebook', 'github', 'gitlab', 'oidc'],
      },
      name: {
        type: ['string', 'null'],
        minLength: 1,
        maxLength: 60,
      },
      issuer: {
        type: ['string', 'null'],
        maxLength: 512,
        'x-ui': {
          help: 'auth.method.help.issuer',
        },
      },
      tenant: {
        type: ['string', 'null'],
        maxLength: 128,
        'x-ui': {
          help: 'auth.method.help.tenant',
        },
      },
      clientId: {
        type: 'string',
        minLength: 1,
        maxLength: 256,
      },
      secret: {
        anyOf: [
          {
            $ref: '#/$defs/Secret',
          },
          {
            type: 'null',
          },
        ],
        'x-keel': {
          secret: true,
        },
        'x-ui': {
          control: 'password',
          help: 'auth.method.help.kept',
        },
        maxLength: 1024,
      },
      teamId: {
        type: ['string', 'null'],
        pattern: '^[A-Z0-9]{10}$',
      },
      keyId: {
        type: ['string', 'null'],
        pattern: '^[A-Z0-9]{10}$',
      },
      privateKey: {
        anyOf: [
          {
            $ref: '#/$defs/Secret',
          },
          {
            type: 'null',
          },
        ],
        'x-keel': {
          secret: true,
        },
        'x-ui': {
          control: 'textarea',
          help: 'auth.method.help.kept',
        },
        maxLength: 4096,
      },
      audience: {
        $ref: '#/$defs/MethodAudience',
        'x-ui': {
          control: 'switcher',
        },
      },
      group: {
        type: ['string', 'null'],
        minLength: 1,
        maxLength: 200,
        'x-ui': {
          help: 'auth.method.help.group',
        },
      },
      createLogin: {
        type: 'boolean',
        default: false,
        'x-ui': {
          control: 'checkbox',
          caption: 'auth.method.createLogin.caption',
          help: 'auth.method.help.createLogin',
        },
      },
      account: {
        anyOf: [
          {
            $ref: '#/$defs/Id',
          },
          {
            type: 'null',
          },
        ],
        'x-keel': {
          options: 'keel.account.options',
        },
      },
      level: {
        anyOf: [
          {
            $ref: '#/$defs/MethodLevel',
          },
          {
            type: 'null',
          },
        ],
        'x-ui': {
          help: 'auth.method.help.level',
        },
      },
      factor: {
        $ref: '#/$defs/MethodFactor',
        'x-ui': {
          control: 'select',
          help: 'auth.method.help.factor',
        },
      },
      links: {
        $ref: '#/$defs/MethodLinks',
        default: 'drop',
        'x-ui': {
          control: 'select',
          help: 'auth.method.help.links',
        },
      },
    },
    required: ['kind', 'clientId', 'id', 'factor'],
    $defs: {
      Secret: {
        type: 'string',
        writeOnly: true,
      },
      MethodAudience: {
        type: 'string',
        enum: ['linked', 'group'],
      },
      Id: {
        type: 'string',
        pattern: '^[0-7][0-9A-HJKMNP-TV-Z]{25}$',
        minLength: 26,
        maxLength: 26,
      },
      MethodLevel: {
        type: 'string',
        enum: ['user', 'reseller', 'admin'],
      },
      MethodFactor: {
        type: 'string',
        enum: ['ask', 'trust'],
      },
      MethodLinks: {
        type: 'string',
        enum: ['drop', 'keep'],
      },
    },
  },
  result: {
    title: 'MethodSaved',
    type: 'object',
    properties: {
      id: {
        type: 'string',
      },
    },
    required: ['id'],
  },
  ui: {
    title: 'auth.method.update.title',
    read: 'auth.method.get',
    pages: [
      {
        id: 'connection',
        fields: [
          'kind',
          'name',
          'issuer',
          'tenant',
          'clientId',
          'secret',
          'teamId',
          'keyId',
          'privateKey',
        ],
      },
      {
        id: 'access',
        fields: ['audience', 'group', 'createLogin', 'account', 'level'],
        show_if: {
          eq: ['kind', 'oidc'],
        },
        note: {
          text: 'auth.method.note.admins',
          show_if: {
            eq: ['level', 'admin'],
          },
        },
      },
      {
        id: 'protection',
        fields: ['factor', 'links'],
      },
    ],
    fields: {
      account: {
        show_if: {
          and: [
            {
              eq: ['audience', 'group'],
            },
            {
              truthy: 'createLogin',
            },
          ],
        },
        required_if: {
          and: [
            {
              eq: ['audience', 'group'],
            },
            {
              truthy: 'createLogin',
            },
          ],
        },
      },
      createLogin: {
        show_if: {
          eq: ['audience', 'group'],
        },
      },
      group: {
        show_if: {
          eq: ['audience', 'group'],
        },
        required_if: {
          eq: ['audience', 'group'],
        },
      },
      issuer: {
        show_if: {
          in: ['kind', ['oidc', 'gitlab']],
        },
        required_if: {
          eq: ['kind', 'oidc'],
        },
        readonly_if: {
          eq: ['$mode', 'edit'],
        },
      },
      keyId: {
        show_if: {
          eq: ['kind', 'apple'],
        },
        required_if: {
          eq: ['kind', 'apple'],
        },
      },
      kind: {
        readonly_if: {
          eq: ['$mode', 'edit'],
        },
      },
      level: {
        show_if: {
          and: [
            {
              eq: ['audience', 'group'],
            },
            {
              truthy: 'createLogin',
            },
          ],
        },
        required_if: {
          and: [
            {
              eq: ['audience', 'group'],
            },
            {
              truthy: 'createLogin',
            },
          ],
        },
      },
      name: {
        show_if: {
          eq: ['kind', 'oidc'],
        },
        required_if: {
          eq: ['kind', 'oidc'],
        },
      },
      privateKey: {
        show_if: {
          eq: ['kind', 'apple'],
        },
        required_if: {
          and: [
            {
              eq: ['kind', 'apple'],
            },
            {
              ne: ['$mode', 'edit'],
            },
          ],
        },
      },
      secret: {
        show_if: {
          ne: ['kind', 'apple'],
        },
        required_if: {
          and: [
            {
              ne: ['kind', 'apple'],
            },
            {
              ne: ['$mode', 'edit'],
            },
          ],
        },
      },
      teamId: {
        show_if: {
          eq: ['kind', 'apple'],
        },
        required_if: {
          eq: ['kind', 'apple'],
        },
      },
      tenant: {
        show_if: {
          eq: ['kind', 'microsoft'],
        },
        required_if: {
          eq: ['kind', 'microsoft'],
        },
        readonly_if: {
          eq: ['$mode', 'edit'],
        },
      },
    },
  },
};

export function methodSample(func: string): Descriptor {
  return func === METHOD_UPDATE ? UPDATE : CREATE;
}

export const METHOD_SAMPLE_MESSAGES: Messages = {
  auth: {
    'method.account': 'Account of new logins',
    'method.audience': 'Who can sign in',
    'method.audience.group': 'Members of a group',
    'method.audience.linked': 'Linked logins',
    'method.clientId': 'Client ID',
    'method.create.title': 'Add a method',
    'method.createLogin': 'First sign-in',
    'method.createLogin.caption': 'Create a login',
    'method.factor': 'Second factor',
    'method.factor.ask': 'Ask for the code of Keel',
    'method.factor.trust': 'Trust the one of the provider',
    'method.group': 'Group',
    'method.help.createLogin': 'Off: only a login linked beforehand gets in',
    'method.help.factor': 'Trust the provider only if it asks for a second factor itself',
    'method.help.group': 'From the groups claim',
    'method.help.issuer': 'Keel reads the rest from /.well-known/openid-configuration',
    'method.help.kept': 'Leave empty to keep the stored one',
    'method.help.level': 'Not above your own',
    'method.help.links':
      'Matters when the client ID changes: with another application the same number may belong to another person',
    'method.help.secret': 'Kept encrypted and never shown again',
    'method.help.tenant':
      'The id or the domain of your directory, or consumers for personal accounts',
    'method.issuer': 'Issuer address',
    'method.keyId': 'Key ID',
    'method.kind': 'Service',
    'method.kind.apple': 'Apple',
    'method.kind.facebook': 'Facebook',
    'method.kind.github': 'GitHub',
    'method.kind.gitlab': 'GitLab',
    'method.kind.google': 'Google',
    'method.kind.microsoft': 'Microsoft',
    'method.kind.oidc': 'OpenID Connect',
    'method.kind.passkey': 'Passkeys',
    'method.kind.password': 'Password',
    'method.level': 'Level of new logins',
    'method.links': 'Existing links',
    'method.links.drop': 'Remove',
    'method.links.keep': 'Keep',
    'method.name': 'Name on the button',
    'method.note.admins': 'Whoever manages this group at the provider manages this installation',
    'method.page.access': 'Who gets in',
    'method.page.connection': 'Connection',
    'method.page.protection': 'Protection',
    'method.placeholder.secret': 'Enter the secret',
    'method.privateKey': 'Private key (.p8)',
    'method.secret': 'Client secret',
    'method.teamId': 'Team ID',
    'method.tenant': 'Directory (tenant)',
    'method.update.title': 'Sign-in method',
  },
};

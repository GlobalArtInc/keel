import { createHash, generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http';

const DISCOVERY_PATH = '/.well-known/openid-configuration';
const KEYS_PATH = '/keys';
const AUTHORIZE_PATH = '/authorize';
const DECIDE_PATH = '/decide';
const TOKEN_PATH = '/token';
const USERINFO_PATH = '/userinfo';
const KEY_ID = 'e2e';
const TOKEN_SECONDS = 600;
const REQUEST_FIELD = /name="request" value="([0-9a-f]+)"/;

export interface OidcPerson {
  sub: string;
  email: string;
  preferred_username: string;
  groups: readonly string[];
}

export interface OidcProvider {
  issuer: string;
  clientId: string;
  clientSecret: string;
  signsIn(person: OidcPerson): void;
  approve(authorizeUrl: string): Promise<URL>;
  close(): Promise<void>;
}

interface Requested {
  redirectUri: string;
  state: string;
  nonce: string;
  challenge: string;
}

interface Grant extends Requested {
  person: OidcPerson;
}

interface Client {
  id: string;
  secret: string;
}

function random(): string {
  return randomBytes(16).toString('hex');
}

function base64Url(data: string | Buffer): string {
  return Buffer.from(data).toString('base64url');
}

function json(response: ServerResponse, status: number, body: object): void {
  response.writeHead(status, { 'content-type': 'application/json', 'cache-control': 'no-store' });
  response.end(JSON.stringify(body));
}

function redirect(response: ServerResponse, address: URL): void {
  response.writeHead(302, { location: address.href, 'cache-control': 'no-store' });
  response.end();
}

async function formOf(request: IncomingMessage): Promise<URLSearchParams> {
  const chunks: Buffer[] = [];
  for await (const chunk of request) {
    chunks.push(chunk as Buffer);
  }
  return new URLSearchParams(Buffer.concat(chunks).toString('utf8'));
}

function formDecoded(word: string): string {
  return new URLSearchParams(`word=${word}`).get('word') ?? '';
}

function basicClient(header: string | undefined): Client | null {
  if (!header?.startsWith('Basic ')) {
    return null;
  }
  const pair = Buffer.from(header.slice('Basic '.length), 'base64').toString('utf8');
  const colon = pair.indexOf(':');
  if (colon < 0) {
    return null;
  }
  return { id: formDecoded(pair.slice(0, colon)), secret: formDecoded(pair.slice(colon + 1)) };
}

function consentPage(request: string): string {
  return `<!doctype html>
<meta charset="utf-8">
<title>Test provider</title>
<form method="get" action="${DECIDE_PATH}">
  <input type="hidden" name="request" value="${request}">
  <button type="submit" name="decision" value="continue">Continue</button>
  <button type="submit" name="decision" value="cancel">Cancel</button>
</form>
`;
}

export async function serveOidc(): Promise<OidcProvider> {
  const clientId = `keel-${random()}`;
  const clientSecret = random();
  const { privateKey, publicKey } = generateKeyPairSync('ec', { namedCurve: 'P-256' });
  const jwk = { ...publicKey.export({ format: 'jwk' }), kid: KEY_ID, alg: 'ES256', use: 'sig' };
  const requests = new Map<string, Requested>();
  const grants = new Map<string, Grant>();
  const sessions = new Map<string, OidcPerson>();
  let person: OidcPerson | null = null;
  let issuer = '';

  const signed = (claims: object): string => {
    const header = { alg: 'ES256', typ: 'JWT', kid: KEY_ID };
    const content = `${base64Url(JSON.stringify(header))}.${base64Url(JSON.stringify(claims))}`;
    const signature = sign('sha256', Buffer.from(content), {
      key: privateKey,
      dsaEncoding: 'ieee-p1363',
    });
    return `${content}.${base64Url(signature)}`;
  };

  const discovery = (): object => ({
    issuer,
    authorization_endpoint: `${issuer}${AUTHORIZE_PATH}`,
    token_endpoint: `${issuer}${TOKEN_PATH}`,
    jwks_uri: `${issuer}${KEYS_PATH}`,
    userinfo_endpoint: `${issuer}${USERINFO_PATH}`,
    response_types_supported: ['code'],
    subject_types_supported: ['public'],
    id_token_signing_alg_values_supported: ['ES256'],
    token_endpoint_auth_methods_supported: ['client_secret_basic'],
    code_challenge_methods_supported: ['S256'],
    scopes_supported: ['openid', 'email', 'profile', 'groups'],
    claims_supported: ['sub', 'email', 'preferred_username', 'groups'],
  });

  const authorize = (query: URLSearchParams, response: ServerResponse): void => {
    const requested: Requested = {
      redirectUri: query.get('redirect_uri') ?? '',
      state: query.get('state') ?? '',
      nonce: query.get('nonce') ?? '',
      challenge: query.get('code_challenge') ?? '',
    };
    const complete =
      query.get('response_type') === 'code' &&
      query.get('client_id') === clientId &&
      query.get('code_challenge_method') === 'S256' &&
      (query.get('scope') ?? '').split(' ').includes('openid') &&
      Object.values(requested).every((value) => value !== '');
    if (!complete) {
      json(response, 400, { error: 'invalid_request' });
      return;
    }
    const id = random();
    requests.set(id, requested);
    response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    response.end(consentPage(id));
  };

  const decide = (query: URLSearchParams, response: ServerResponse): void => {
    const id = query.get('request') ?? '';
    const requested = requests.get(id);
    requests.delete(id);
    if (requested === undefined) {
      json(response, 400, { error: 'invalid_request' });
      return;
    }
    const back = new URL(requested.redirectUri);
    back.searchParams.set('state', requested.state);
    if (query.get('decision') !== 'continue') {
      back.searchParams.set('error', 'access_denied');
    } else if (person === null) {
      json(response, 500, { error: 'no person was set with signsIn' });
      return;
    } else {
      const code = random();
      grants.set(code, { ...requested, person });
      back.searchParams.set('code', code);
    }
    redirect(response, back);
  };

  const token = async (request: IncomingMessage, response: ServerResponse): Promise<void> => {
    const form = await formOf(request);
    const client = basicClient(request.headers.authorization);
    if (client?.id !== clientId || client.secret !== clientSecret) {
      json(response, 401, { error: 'invalid_client' });
      return;
    }
    const code = form.get('code') ?? '';
    const grant = grants.get(code);
    grants.delete(code);
    const challenge = base64Url(
      createHash('sha256')
        .update(form.get('code_verifier') ?? '')
        .digest(),
    );
    if (
      grant === undefined ||
      form.get('grant_type') !== 'authorization_code' ||
      form.get('redirect_uri') !== grant.redirectUri ||
      challenge !== grant.challenge
    ) {
      json(response, 400, { error: 'invalid_grant' });
      return;
    }
    const access = random();
    sessions.set(access, grant.person);
    const issued = Math.floor(Date.now() / 1000);
    json(response, 200, {
      access_token: access,
      token_type: 'Bearer',
      expires_in: TOKEN_SECONDS,
      id_token: signed({
        ...grant.person,
        iss: issuer,
        aud: clientId,
        nonce: grant.nonce,
        iat: issued,
        exp: issued + TOKEN_SECONDS,
      }),
    });
  };

  const userinfo = (request: IncomingMessage, response: ServerResponse): void => {
    const access = request.headers.authorization?.replace(/^Bearer /, '') ?? '';
    const known = sessions.get(access);
    if (known === undefined) {
      json(response, 401, { error: 'invalid_token' });
      return;
    }
    json(response, 200, known);
  };

  const answer = async (request: IncomingMessage, response: ServerResponse): Promise<void> => {
    const url = new URL(request.url ?? '/', issuer);
    const route = `${request.method} ${url.pathname}`;
    if (route === `GET ${DISCOVERY_PATH}`) {
      json(response, 200, discovery());
    } else if (route === `GET ${KEYS_PATH}`) {
      json(response, 200, { keys: [jwk] });
    } else if (route === `GET ${AUTHORIZE_PATH}`) {
      authorize(url.searchParams, response);
    } else if (route === `GET ${DECIDE_PATH}`) {
      decide(url.searchParams, response);
    } else if (route === `POST ${TOKEN_PATH}`) {
      await token(request, response);
    } else if (route === `GET ${USERINFO_PATH}`) {
      userinfo(request, response);
    } else {
      json(response, 404, { error: 'not_found' });
    }
  };

  const server = createServer((request, response) => {
    answer(request, response).catch((error: unknown) => {
      console.error('the test provider failed', error);
      response.destroy();
    });
  });
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => resolve());
  });
  const address = server.address();
  if (address === null || typeof address === 'string') {
    throw new Error('the test provider has no port');
  }
  issuer = `http://127.0.0.1:${address.port}`;

  return {
    issuer,
    clientId,
    clientSecret,
    signsIn: (next) => {
      person = next;
    },
    approve: async (authorizeUrl) => {
      const page = await (await fetch(authorizeUrl)).text();
      const id = REQUEST_FIELD.exec(page)?.[1];
      if (id === undefined) {
        throw new Error('the test provider refused the authorization request');
      }
      const decided = await fetch(`${issuer}${DECIDE_PATH}?request=${id}&decision=continue`, {
        redirect: 'manual',
      });
      const location = decided.headers.get('location');
      if (location === null) {
        throw new Error(`the test provider answered the decision with ${decided.status}`);
      }
      return new URL(location);
    },
    close: () =>
      new Promise<void>((resolve, reject) => {
        server.close((error) => (error ? reject(error) : resolve()));
        server.closeAllConnections();
      }),
  };
}

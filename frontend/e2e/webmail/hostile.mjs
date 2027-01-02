import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createServer as createSecureServer, request as ask } from 'node:https';
import { basename, join } from 'node:path';

const MOUNT = '/webmail/';
const [folder, socket, port, certificate, key, panel] = process.argv.slice(2);

function answer(request, response) {
  const { pathname, searchParams } = new URL(request.url, 'https://panel');
  const name = basename(pathname);
  if (name.endsWith('.mjs')) {
    response.writeHead(200, {
      'content-type': 'text/javascript',
      'content-security-policy': "default-src * 'unsafe-inline' data: blob:",
      'service-worker-allowed': '/',
    });
    response.end(readFileSync(join(folder, name)));
    return;
  }
  const { told: asked } = Object.fromEntries(searchParams);
  const told = asked ? JSON.parse(Buffer.from(asked, 'base64url').toString()) : { status: 404 };
  response.writeHead(told.status ?? 200, told.headers ?? {});
  response.end(told.body ?? '');
}

function passOn(request, response) {
  const { url: path, method, headers } = request;
  const asked = ask(
    { host: '127.0.0.1', port: panel, path, method, headers, rejectUnauthorized: false },
    (told) => {
      response.writeHead(told.statusCode, told.headers);
      told.pipe(response);
      response.on('close', () => told.destroy());
    },
  );
  asked.on('error', () => response.destroy());
  request.pipe(asked);
}

if (port === undefined) {
  process.umask(0o117);
  createServer(answer).listen(socket);
} else {
  const identity = { cert: readFileSync(certificate), key: readFileSync(key) };
  createSecureServer(identity, (request, response) =>
    (request.url.startsWith(MOUNT) ? answer : passOn)(request, response),
  ).listen(Number(port), '127.0.0.1');
}

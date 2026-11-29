import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createConnection, type Socket } from 'node:net';

assert.equal(Bun.version, '1.4.3');
const expected = { success: false, error: 'Invalid token', errorCode: 'AUTH_SESSION_INVALID', retryable: false };
const body = JSON.stringify({ padding: 'x'.repeat(512 * 1024) });
const target = Bun.argv[2];
const original = target ? null : Bun.serve({
  hostname: '0.0.0.0', port: 0, maxRequestBodySize: 2 * 1024 * 1024,
  fetch: () => Response.json(expected, { status: 401 }),
});
const url = new URL(target ?? `http://127.0.0.1:${original!.port}/upload`);

async function withSocket(probe: (socket: Socket) => Promise<void>) {
  const socket = createConnection({ host: url.hostname, port: Number(url.port) });
  socket.setTimeout(4000, () => socket.destroy(new Error('Timed out waiting for the HTTP exchange')));
  try {
    await once(socket, 'connect');
    await probe(socket);
  } finally {
    socket.destroy();
  }
}

function reply(socket: Socket, request: string): Promise<string> {
  return new Promise((resolve, reject) => {
    let raw = '';
    const failed = () => reject(new Error(`Connection closed before the response: ${raw}`));
    socket.once('error', reject);
    socket.once('close', failed);
    function received(chunk: Buffer) {
      raw += chunk.toString('utf8');
      const split = raw.indexOf('\r\n\r\n');
      if (split === -1) return;
      const length = Number(/^content-length: (\d+)$/im.exec(raw.slice(0, split))?.[1] ?? 0);
      if (raw.length < split + 4 + length) return;
      socket.off('data', received);
      socket.off('error', reject);
      socket.off('close', failed);
      resolve(raw);
    }
    socket.on('data', received);
    socket.write(request);
  });
}

function post(framing: string) {
  return `POST ${url.pathname} HTTP/1.1\r\nHost: ${url.host}\r\nContent-Type: application/json\r\n${framing}\r\n`;
}

function isRejection(raw: string) {
  assert.match(raw, /^HTTP\/1\.1 401 /);
  assert.deepEqual(JSON.parse(raw.slice(raw.indexOf('\r\n\r\n') + 4)), expected);
}

async function finishUpload(socket: Socket, rest: string) {
  const next = `GET ${url.pathname} HTTP/1.1\r\nHost: ${url.host}\r\nConnection: close\r\n\r\n`;
  const closed = once(socket, 'end');
  const [raw] = await Promise.all([reply(socket, rest + next), closed]);
  isRejection(raw);
}

try {
  await withSocket(async (socket) => {
    const early = await reply(socket, post(`Content-Length: ${body.length}\r\n`) + body.slice(0, 1024));
    isRejection(early);
    await finishUpload(socket, body.slice(1024));
  });
  await withSocket(async (socket) => {
    const early = await reply(socket, post('Transfer-Encoding: chunked\r\n') + `400\r\n${body.slice(0, 1024)}\r\n`);
    isRejection(early);
    const rest = body.slice(1024);
    await finishUpload(socket, `${rest.length.toString(16)}\r\n${rest}\r\n0\r\n\r\n`);
  });
  for (let attempt = 0; attempt < 3; attempt += 1) {
    const response = await fetch(url, { method: 'POST', body, signal: AbortSignal.timeout(5000) });
    assert.equal(response.status, 401);
    assert.deepEqual(await response.json(), expected);
  }
} finally {
  original?.stop(true);
}

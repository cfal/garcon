import assert from 'node:assert/strict';
import { mkdtemp, realpath, rm } from 'node:fs/promises';
import { createConnection, type Socket } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { startPolicyIpc } from './ipc-policy-transport.ts';

const harness = process.argv[2];
assert.ok(harness, 'Pass the http_policy test binary');
const root = await mkdtemp(join(await realpath(process.platform === 'win32' ? tmpdir() : '/tmp'), 'gcf-'));
const expected = Uint8Array.of(0, 255, 128, 127, 13, 10);
const reversed = Uint8Array.from(expected).reverse();
const held = Promise.withResolvers<void>();
const cancelled = Promise.withResolvers<void>();
const release = Promise.withResolvers<void>();
const requests: string[] = [];

function exchange(input: Buffer | string, onSent?: (socket: Socket) => void): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    const socket = createConnection(join(root, '.ipc', 'cli.sock'));
    let bytes = Buffer.alloc(0);
    let sent = false;
    socket.setTimeout(30_000, () => socket.destroy(new Error('IPC transport control timed out')));
    socket.on('error', reject);
    socket.on('data', chunk => {
      bytes = Buffer.concat([bytes, chunk]);
      if (sent || bytes.length < 24) return;
      if (bytes.subarray(0, 8).toString('hex') !== '4741524950430001') {
        socket.destroy(new Error('Expected the native IPC preface'));
        return;
      }
      bytes = bytes.subarray(24);
      sent = true;
      socket.write(input);
      onSent?.(socket);
    });
    socket.on('close', () => sent ? resolve(bytes) : reject(new Error('IPC closed before the preface')));
  });
}

try {
  const fixture = await startPolicyIpc(harness, root, 'controller', async (request, _role, _generation, wire) => {
    const { pathname } = new URL(request.url);
    requests.push(pathname);
    if (pathname === '/held') {
      request.signal.addEventListener('abort', () => cancelled.resolve(), { once: true });
      held.resolve();
      await release.promise;
      return { response: new Response('released') };
    }
    if (pathname === '/partial') return { response: new Response('partial-fixture'), truncated: true };
    assert.deepEqual(wire, { method: 'POST', target: '/byte-proof?raw=%2B', body: [...expected] });
    assert.equal(new URL(request.url).search, '?raw=%2B');
    assert.equal(request.headers.get('x-synthetic'), '\xe9');
    assert.equal(request.headers.get('x-repeat'), 'first, second');
    assert.deepEqual(new Uint8Array(await request.arrayBuffer()), expected);
    return { response: new Response(reversed, { headers: [['X-Fixture', '\xe9'], ['Set-Cookie', 'first=1'], ['Set-Cookie', 'second=2']] }) };
  });
  try {
    const post = Buffer.from('POST /byte-proof?raw=%2B HTTP/1.1\r\nHost: localhost\r\nX-Synthetic: \xe9\r\n'
      + 'X-Repeat: first\r\nX-Repeat: second\r\nContent-Length: 6\r\nConnection: close\r\n\r\n', 'latin1');
    const bytes = await exchange(Buffer.concat([post, expected]));
    const boundary = bytes.indexOf('\r\n\r\n');
    assert.ok(boundary >= 0);
    const head = bytes.subarray(0, boundary).toString('latin1').toLowerCase();
    assert.match(head, /^x-fixture: \xe9\r?$/m);
    assert.deepEqual(head.match(/^set-cookie: .+$/gm)?.map(line => line.trim()), ['set-cookie: first=1', 'set-cookie: second=2']);
    assert.deepEqual(new Uint8Array(bytes.subarray(boundary + 4)), reversed);

    const deadline = Promise.withResolvers<never>();
    const timer = setTimeout(() => deadline.reject(new Error('IPC fixture did not observe the client close')), 30_000);
    try {
      const pending = exchange('GET /held HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n', socket => {
        void held.promise.then(() => socket.destroy());
      });
      const [reply] = await Promise.race([Promise.all([pending, cancelled.promise]), deadline.promise]);
      assert.equal(reply.length, 0);
    } finally {
      clearTimeout(timer);
      release.resolve();
    }

    const partial = (await exchange('GET /partial HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n')).toString();
    assert.match(partial, /^HTTP\/1\.1 200 /);
    assert.match(partial, /\r\npartial-fixture\r\n/);
    assert.ok(!partial.endsWith('\r\n0\r\n\r\n'));
    assert.deepEqual(requests, ['/byte-proof', '/held', '/partial']);
    console.log('IPC adapter preserved opaque bytes, repeated headers, held-request cancellation and partial HTTP 200 then EOF');
  } finally {
    await fixture.stop();
  }
} finally {
  await rm(root, { recursive: true, force: true });
}

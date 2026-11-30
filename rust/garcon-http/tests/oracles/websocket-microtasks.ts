// Replays the original's callback order. Run with --record to print a new case.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { connect, createServer, type Socket } from 'node:net';

const HOST = '0.0.0.0';
const DIAL = '127.0.0.1';
const KEY = 'dGhlIHNhbXBsZSBub25jZQ==';
const GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11';
const count = 20;
assert.equal(Bun.version, '1.4.3');

function withTimeout<T>(p: Promise<T>, description: string): Promise<T> {
  const timeout = Promise.withResolvers<never>();
  const timer = setTimeout(() => timeout.reject(new Error(`Timed out: ${description}`)), 3000);
  return Promise.race([p, timeout.promise]).finally(() => clearTimeout(timer));
}

function frame(n: number, masked: boolean, opcode: number): Buffer {
  const payload = Buffer.from(`oracle-frame-${n}`);
  if (!masked) return Buffer.concat([Buffer.from([0x80 | opcode, payload.length]), payload]);
  const mask = Buffer.from([0x17, 0x2a, 0x65, 0x33]);
  const maskedPayload = payload.map((byte, i) => byte ^ mask[i % 4]);
  return Buffer.concat([Buffer.from([0x80 | opcode, 0x80 | payload.length]), mask, maskedPayload]);
}

function pair(masked: boolean, opcode = 1): Buffer {
  return Buffer.concat([frame(1, masked, opcode), frame(2, masked, opcode)]);
}

function readHeaders(socket: Socket): Promise<string> {
  return new Promise((resolve, reject) => {
    let received = '';
    const onData = (chunk: Buffer) => {
      received += chunk.toString('ascii');
      if (!received.includes('\r\n\r\n')) return;
      socket.off('data', onData);
      socket.off('error', reject);
      resolve(received);
    };
    socket.on('data', onData);
    socket.once('error', reject);
  });
}

function observation() {
  const settled = Promise.resolve();
  const log: string[] = [];
  const done = Promise.withResolvers<void>();
  let completed = 0;
  function finish() {
    if (++completed === 8) done.resolve();
  }
  async function message(data: string | Buffer | ArrayBuffer) {
    const payload = typeof data === 'string' ? data : Buffer.from(new Uint8Array(data)).toString('ascii');
    const n = /^oracle-frame-([12])$/.exec(payload)?.[1];
    if (!n) throw new Error(`Invalid oracle payload: ${payload}`);
    log.push(`start ${n}`);
    void settled.then(() => {
      log.push(`micro ${n}`);
      queueMicrotask(() => {
        log.push(`nested ${n}`);
        queueMicrotask(() => { log.push(`deep ${n}`); finish(); });
      });
    });
    setImmediate(() => { log.push(`immediate ${n}`); finish(); });
    setTimeout(() => { log.push(`timer ${n}`); finish(); }, 0);
    await settled;
    log.push(`after-await ${n}`);
    await settled;
    log.push(`after-two-awaits ${n}`);
    await settled;
    log.push(`after-three-awaits ${n}`);
    finish();
  }
  async function result() {
    await withTimeout(done.promise, 'two callbacks, both chains, and turn sentinels');
    assert.equal(log.length, 18, log.join(', '));
    return log;
  }
  return { message, result, reject: done.reject };
}

async function serverSide(adapter: 'browser' | 'noise' = 'browser'): Promise<string[]> {
  const probe = observation();
  const server = Bun.serve({
    hostname: HOST, port: 0,
    fetch(req, server) {
      return server.upgrade(req) ? undefined : new Response('Expected WebSocket upgrade', { status: 400 });
    },
    websocket: {
      perMessageDeflate: false,
      open(socket) {
        if (adapter === 'noise') socket.binaryType = 'nodebuffer';
      },
      message: adapter === 'noise'
        ? (_socket, data) => { void probe.message(data).catch(probe.reject); }
        : async (_socket, data) => { await probe.message(data).catch(probe.reject); },
    },
  });
  const raw = connect(server.port, DIAL);
  raw.setNoDelay(true);
  raw.on('error', probe.reject);
  try {
    const headers = readHeaders(raw);
    raw.write(`GET / HTTP/1.1\r\nHost: ${DIAL}:${server.port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${KEY}\r\nSec-WebSocket-Version: 13\r\n\r\n`);
    assert.match(await withTimeout(headers, 'Bun server upgrade'), /^HTTP\/1\.1 101 /);
    raw.write(pair(true, adapter === 'noise' ? 2 : 1));
    return await probe.result();
  } finally {
    raw.destroy();
    await withTimeout(server.stop(true), 'Bun server stop');
  }
}

async function clientSide(listener: 'onmessage' | 'noise-listener'): Promise<string[]> {
  const probe = observation();
  const port = Promise.withResolvers<number>();
  const upgraded = Promise.withResolvers<Socket>();
  const opened = Promise.withResolvers<void>();
  let peer: Socket | undefined;
  const server = createServer(raw => {
    peer = raw;
    raw.setNoDelay(true);
    raw.on('error', probe.reject);
    void readHeaders(raw).then(headers => {
      const key = /^Sec-WebSocket-Key:\s*(\S+)/im.exec(headers)?.[1];
      assert(key, 'Missing Sec-WebSocket-Key');
      const accept = createHash('sha1').update(key + GUID).digest('base64');
      raw.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${accept}\r\n\r\n`);
      upgraded.resolve(raw);
    }).catch(upgraded.reject);
  });
  server.once('error', port.reject);
  server.listen(0, HOST, () => {
    const address = server.address();
    assert(address && typeof address !== 'string');
    port.resolve(address.port);
  });
  let ws: WebSocket | undefined;
  try {
    const url = `ws://${DIAL}:${await withTimeout(port.promise, 'raw server listen')}`;
    ws = listener === 'noise-listener' ? new WebSocket(url, { perMessageDeflate: false }) : new WebSocket(url);
    ws.addEventListener('open', opened.resolve, { once: true });
    ws.addEventListener('error', event => {
      const error = new Error(`Bun client error: ${event.type}`);
      opened.reject(error);
      probe.reject(error);
    });
    const onMessage = (event: MessageEvent) => { void probe.message(event.data).catch(probe.reject); };
    if (listener === 'noise-listener') {
      ws.binaryType = 'arraybuffer';
      ws.addEventListener('message', onMessage);
    } else {
      ws.onmessage = onMessage;
    }
    const [raw] = await withTimeout(Promise.all([upgraded.promise, opened.promise]), 'Bun client upgrade');
    raw.write(pair(false, listener === 'noise-listener' ? 2 : 1));
    return await probe.result();
  } finally {
    ws?.close();
    peer?.destroy();
    await withTimeout(new Promise<void>((resolve, reject) => {
      server.close(error => error ? reject(error) : resolve());
    }), 'raw server stop');
  }
}

const cases = {
  'bun-server-masked-text': serverSide,
  'noise-server-sync-binary': () => serverSide('noise'),
  'bun-client-onmessage-text': () => clientSide('onmessage'),
  'noise-client-listener-binary': () => clientSide('noise-listener'),
};
let order: string[] | undefined;
for (const [name, run] of Object.entries(cases)) {
  for (let i = 0; i < count; i++) {
    const log = await run();
    const isTurn = (event: string) => event.startsWith('timer ') || event.startsWith('immediate ');
    const firstTurn = log.findIndex(isTurn);
    const context = `${name} run ${i + 1}: ${log.join(', ')}`;
    assert.ok(firstTurn > log.indexOf('start 2'), context);
    const observed = log.filter(event => !isTurn(event));
    order ??= observed;
    assert.deepEqual(observed, order, context);
  }
}
const result = { bun: Bun.version, count, cases: Object.keys(cases), order };
if (!Bun.argv.includes('--record')) {
  const fixture = Bun.file(new URL('../cases/websocket-microtasks.json', import.meta.url));
  assert.deepEqual(result, await fixture.json());
}
console.log(JSON.stringify(result, null, 2));

import assert from 'node:assert/strict';
import { createConnection } from 'node:net';

assert.equal(Bun.version, '1.4.3');

let open = Promise.withResolvers<void>();
let close = Promise.withResolvers<[number, string]>();
const server = Bun.serve({
  hostname: '0.0.0.0',
  port: 0,
  fetch(request, listener) {
    if (!listener.upgrade(request)) return new Response(null, { status: 400 });
  },
  websocket: {
    open() { open.resolve(); },
    message() {},
    close(_socket, code, reason) { close.resolve([code, reason]); },
  },
});

async function probe(payload?: Buffer) {
  open = Promise.withResolvers<void>();
  close = Promise.withResolvers<[number, string]>();
  const client = createConnection({ host: '127.0.0.1', port: server.port }, () => client.write([
    'GET /ws HTTP/1.1', 'Host: localhost', 'Connection: Upgrade', 'Upgrade: websocket',
    'Sec-WebSocket-Version: 13', 'Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==', '', '',
  ].join('\r\n')));
  client.resume();
  try {
    await open.promise;
    if (payload) {
      const mask = [1, 2, 3, 4];
      const frame = Buffer.from([0x88, 0x80 | payload.length, ...mask, ...payload]);
      for (let i = 0; i < payload.length; i++) frame[6 + i] ^= mask[i % 4];
      client.write(frame);
    } else {
      client.destroy();
    }
    return await close.promise;
  } finally {
    client.destroy();
  }
}

try {
  console.log(JSON.stringify({
    named: await probe(Buffer.concat([Buffer.from([0x0f, 0xa2]), Buffer.from('switching views')])),
    empty: await probe(Buffer.alloc(0)),
    abnormal: await probe(),
  }));
} finally {
  await server.stop(true);
}

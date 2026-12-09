import { expect, test } from 'bun:test';
import { createServer, type Server, type Socket } from 'node:net';
import { parseLinuxVmSession, type LinuxVmSession } from '../../../contract/linux-vm.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const CONNECT = 0x01, DATA = 0x02, CONTINUE = 0x03, CLOSE = 0x04;

function packet(type: number, stream: number, payload: Uint8Array = new Uint8Array()): Uint8Array<ArrayBuffer> {
  const bytes = new Uint8Array(5 + payload.length);
  bytes[0] = type;
  new DataView(bytes.buffer).setUint32(1, stream, true);
  bytes.set(payload, 5);
  return bytes;
}

function connect(stream: number, port: number, host = '127.0.0.1'): Uint8Array<ArrayBuffer> {
  const name = new TextEncoder().encode(host);
  const payload = new Uint8Array(3 + name.length);
  payload[0] = 0x01;
  new DataView(payload.buffer).setUint16(1, port, true);
  payload.set(name, 3);
  return packet(CONNECT, stream, payload);
}

interface Received { type: number; stream: number; payload: Uint8Array }

/** A Wisp v1 client that records what the server sends and can lag its reads. */
class WispProbe {
  readonly received: Received[] = [];
  readonly closed: Promise<CloseEvent>;
  readonly #socket: WebSocket;
  #waiters: Array<() => void> = [];

  private constructor(socket: WebSocket) {
    this.#socket = socket;
    socket.binaryType = 'arraybuffer';
    socket.addEventListener('message', (event) => {
      const bytes = new Uint8Array(event.data as ArrayBuffer);
      this.received.push({ type: bytes[0]!, stream: new DataView(bytes.buffer).getUint32(1, true), payload: bytes.subarray(5) });
      for (const wake of this.#waiters.splice(0)) wake();
    });
    this.closed = new Promise((resolve) => socket.addEventListener('close', resolve));
  }

  static async open(url: string): Promise<WispProbe> {
    const socket = new WebSocket(url);
    await withTimeout(new Promise((resolve, reject) => {
      socket.addEventListener('open', resolve);
      socket.addEventListener('error', () => reject(new Error(`Wisp socket failed: ${url}`)));
    }), 10_000, () => `Timed out opening ${url}`);
    return new WispProbe(socket);
  }

  send(bytes: Uint8Array<ArrayBuffer>): void {
    this.#socket.send(bytes);
  }

  close(): void {
    this.#socket.close();
  }

  async until(done: (received: Received[]) => boolean, label: string): Promise<void> {
    await withTimeout((async () => {
      while (!done(this.received)) await new Promise<void>((resolve) => this.#waiters.push(resolve));
    })(), 20_000, () => `Timed out waiting for ${label}`);
  }

  data(stream: number): Uint8Array {
    const chunks = this.received.filter((entry) => entry.type === DATA && entry.stream === stream);
    const bytes = new Uint8Array(chunks.reduce((total, chunk) => total + chunk.payload.length, 0));
    let offset = 0;
    for (const chunk of chunks) {
      bytes.set(chunk.payload, offset);
      offset += chunk.payload.length;
    }
    return bytes;
  }
}

async function listen(onSocket: (socket: Socket) => void): Promise<{ server: Server; port: number }> {
  const server = createServer(onSocket);
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  if (!address || typeof address === 'string') throw new Error('TCP fixture has no port');
  return { server, port: address.port };
}

function wsUrl(baseUrl: string, path: string): string {
  return baseUrl.replace(/^http/, 'ws') + path;
}

for (const backend of backendsForTrace(['in-process', 'remote-controller-dials', 'remote-executor-dials'] as const)) {
  test(`Linux VM sessions proxy Wisp streams through the selected executor (${backend})`, async () => {
    await withIntegrationFixture(`linux-vm-network-${backend}`, async (fixture) => {
      const { client } = fixture;
      const bulkBytes = 4 * 1024 * 1024;
      const echo = await listen((socket) => socket.on('data', (chunk) => socket.write(chunk)));
      const bulk = await listen((socket) => {
        const block = Buffer.alloc(64 * 1024);
        for (let index = 0; index < bulkBytes / block.length; index += 1) {
          block.fill(index % 251);
          socket.write(Buffer.from(block));
        }
        socket.end();
      });
      try {
        const session = parseLinuxVmSession(await client.post<LinuxVmSession>('/api/v1/linux-vm/sessions', { executorId: client.executorId }));
        expect(session).toMatchObject({ executorId: client.executorId, release: { kernel: { file: 'unkernel.wasm' } } });
        const probe = await WispProbe.open(wsUrl(client.baseUrl, session!.networkPath));
        await probe.until((received) => received.length > 0, 'the stream credit');
        expect(probe.received[0]).toMatchObject({ type: CONTINUE, stream: 0 });
        expect(new DataView(probe.received[0]!.payload.buffer, probe.received[0]!.payload.byteOffset).getUint32(0, true)).toBe(32);

        probe.send(connect(1, echo.port));
        probe.send(packet(DATA, 1, new TextEncoder().encode('synthetic ping')));
        await probe.until(() => probe.data(1).length >= 14, 'the echo');
        expect(new TextDecoder().decode(probe.data(1))).toBe('synthetic ping');

        // A download larger than the acknowledgement window arrives whole and in order.
        probe.send(connect(2, bulk.port));
        await probe.until((received) => received.some((entry) => entry.type === CLOSE && entry.stream === 2), 'the bulk stream end');
        const downloaded = probe.data(2);
        expect(downloaded.length).toBe(bulkBytes);
        for (let index = 0; index < bulkBytes / (64 * 1024); index += 1) {
          expect(downloaded[index * 64 * 1024]).toBe(index % 251);
        }

        // A refused port closes only its stream.
        const refused = await listen(() => {});
        const refusedPort = refused.port;
        await new Promise<void>((resolve) => refused.server.close(() => resolve()));
        probe.send(connect(3, refusedPort));
        await probe.until((received) => received.some((entry) => entry.type === CLOSE && entry.stream === 3), 'the refused stream');
        expect(probe.received.find((entry) => entry.type === CLOSE && entry.stream === 3)?.payload[0]).toBe(0x44);

        await client.delete(`/api/v1/linux-vm/sessions/${session!.sessionId}`);
        expect((await withTimeout(probe.closed, 10_000, () => 'Timed out waiting for the socket to close')).code).toBe(1000);
        const asset = await fetch(`${client.baseUrl}${session!.assetsPath}${session!.release.kernel.file}`);
        expect(asset.status).toBe(404);
        expect(await rejectionOf(WispProbe.open(wsUrl(client.baseUrl, session!.networkPath)))).toBeInstanceOf(Error);
      } finally {
        echo.server.close();
        bulk.server.close();
      }
    }, { executionBackend: backend });
  }, 120_000);
}

test('Linux VM sessions require an executor and an authenticated owner', async () => {
  await withIntegrationFixture('linux-vm-network-authority', async (fixture) => {
    const { client } = fixture;
    expect(await rejectionOf(client.post('/api/v1/linux-vm/sessions', {}))).toMatchObject({ status: 400 });
    expect(await rejectionOf(client.post('/api/v1/linux-vm/sessions', { executorId: 'missing' }))).toMatchObject({ status: 503 });
    const unauthenticated = await fetch(`${client.baseUrl}/api/v1/linux-vm/sessions`, {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ executorId: client.executorId }),
    });
    expect(unauthenticated.status).toBe(401);
    const session = parseLinuxVmSession(await client.post('/api/v1/linux-vm/sessions', { executorId: client.executorId }));
    expect(await rejectionOf(WispProbe.open(wsUrl(client.baseUrl, `/api/v1/linux-vm/sessions/${'0'.repeat(64)}/network/`)))).toBeInstanceOf(Error);
    await client.delete(`/api/v1/linux-vm/sessions/${session!.sessionId}`);
    expect(await rejectionOf(client.delete(`/api/v1/linux-vm/sessions/${session!.sessionId}`))).toMatchObject({ status: 404 });
  });
}, 60_000);

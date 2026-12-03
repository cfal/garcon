// Drives the original's startup transcript search status against real browser
// sockets. The service's coalescing timer is held, so each attachment is ordered
// against the publication instead of racing it. The status listener is registered
// after initialization, as the server does, and the real chat handler subscribes
// a socket to the chat topic when it opens. Prints the result as its last line.
import assert from 'node:assert/strict';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { TranscriptSearchStatusMessage } from '../../../../../common/ws-events.ts';
import { TranscriptSearchService } from '../../../../legacy/server-agents/common/src/search/transcript-search-service.ts';
import { WebSocketAdmissionController } from '../../../../legacy/server/common/websocket-capacity.ts';
import { TranscriptSearchController } from '../../../../legacy/server/controller/chats/search/controller.ts';
import { LOCAL_SERVER_PRINCIPAL } from '../../../../legacy/server/controller/lib/http-route-types.ts';
import { ChatHandler } from '../../../../legacy/server/controller/ws/chat.ts';
import { PrimarySocketDelivery } from '../../../../legacy/server/controller/ws/primary-delivery.ts';
import { PrimaryWsHandler } from '../../../../legacy/server/controller/ws/primary.ts';
import { createServerSocketHandlers, type WsConnectionData } from '../../../../legacy/server/controller/ws/server-sockets.ts';
import { publishWebSocketPayload } from '../../../../legacy/server/controller/ws/transport.ts';

assert.equal(Bun.version, '1.4.3');

// The service coalesces status changes for this long before it publishes one.
const COALESCE_MS = 250;
const PING = JSON.stringify({ type: 'ws-ping', clientRequestId: 'probe', sentAt: 1 });
type Frame = { type: string; status?: { phase: string }; clientRequestId?: string };
type Handler = (...args: unknown[]) => void;
const schedule = globalThis.setTimeout;
const cancel = globalThis.clearTimeout;
const held = new Map<object, () => void>();

// Holds only the coalescing timers armed while the hold is installed.
async function whileHolding(operation: () => Promise<void>): Promise<void> {
  globalThis.setTimeout = ((handler: Handler, delay?: number, ...args: unknown[]) => {
    if (delay !== COALESCE_MS) return schedule(handler, delay, ...args);
    const handle = { unref: () => handle, ref: () => handle };
    held.set(handle, () => handler(...args));
    return handle;
  }) as unknown as typeof setTimeout;
  globalThis.clearTimeout = ((handle: unknown) => {
    if (!held.delete(handle)) cancel(handle as Parameters<typeof cancel>[0]);
  }) as unknown as typeof clearTimeout;
  try {
    await operation();
  } finally {
    globalThis.setTimeout = schedule;
    globalThis.clearTimeout = cancel;
  }
}

function publish(): void {
  const pending = [...held.values()];
  held.clear();
  for (const fire of pending) fire();
}

// A browser socket that records what it receives. `next` is bounded only as a hang guard.
class BrowserSocket {
  readonly frames: Frame[] = [];
  readonly #socket: WebSocket;
  readonly #waiters = new Map<string, Array<(frame: Frame) => void>>();

  constructor(url: string) {
    this.#socket = new WebSocket(url);
    this.#socket.addEventListener('message', (event) => {
      const frame = JSON.parse(String(event.data)) as Frame;
      this.frames.push(frame);
      this.#waiters.get(frame.type)?.shift()?.(frame);
    });
  }

  async opened(): Promise<void> {
    await new Promise<void>((resolve, reject) => {
      this.#socket.addEventListener('open', () => resolve(), { once: true });
      this.#socket.addEventListener('error', () => reject(new Error('Fixture socket failed to open')), { once: true });
    });
  }

  send(payload: string): void {
    this.#socket.send(payload);
  }

  async next(type: string): Promise<Frame> {
    const received = this.frames.find((frame) => frame.type === type);
    if (received) return received;
    const waiter = Promise.withResolvers<Frame>();
    const waiters = this.#waiters.get(type) ?? [];
    waiters.push(waiter.resolve);
    this.#waiters.set(type, waiters);
    let guard: ReturnType<typeof setTimeout> | undefined;
    try {
      return await Promise.race([
        waiter.promise,
        new Promise<never>((_, reject) => {
          guard = schedule(() => reject(new Error(`Fixture socket received no ${type}`)), 5_000);
        }),
      ]);
    } finally {
      if (guard) clearTimeout(guard);
    }
  }

  close(): void {
    this.#socket.close();
  }
}

// Lets bytes already sent on loopback reach their sockets.
async function settle(): Promise<void> {
  for (let turn = 0; turn < 20; turn += 1) await new Promise<void>((resolve) => setImmediate(resolve));
}

async function probe(): Promise<Record<string, unknown>> {
  const root = await mkdtemp(join(tmpdir(), 'startup-search-status-'));
  const logger = { debug() {}, info() {}, warn() {}, error() {} };
  const instance = 'fixture-instance';
  const chat = new ChatHandler({
    serverInstanceId: instance,
    processing: { phase: () => null, snapshot: () => [] },
    chatViews: {
      readReplay: () => Promise.resolve({ transcriptViewId: 'view-1', messages: [], firstOrdinal: 1, lastOrdinal: 0 }),
      resendCandidates: () => [],
    },
    transcriptReload: () => Promise.resolve({
      transcriptViewId: 'view-1', messages: [], lastOrdinal: 0, pageOldestOrdinal: 0, pageNewestOrdinal: 0, hasMore: false,
    }),
    queue: {
      readChatExecutionControl: async () => ({
        serverInstanceId: instance, entries: [], controlEntries: [], recentlyDispatched: [], appliedCommands: [],
        pause: null, reorderRevision: 0, version: 0, updatedAt: null,
      }),
    },
    transientFeeds: {
      snapshot: (chatId: string, transcriptViewId: string) => ({
        serverInstanceId: instance, chatId, transcriptViewId, transientRevision: 0, rows: [],
      }),
    },
    registry: { getChat: () => null },
  });
  const primary = new PrimaryWsHandler(chat, {
    createHandler: () => ({ open() {}, async message() {}, drain() {}, close() {} }),
  } as unknown as ConstructorParameters<typeof PrimaryWsHandler>[1]);
  const delivery = new PrimarySocketDelivery(1024);
  const admission = new WebSocketAdmissionController(2);
  // Each entry is resolved by the server's open handler, which subscribes the socket.
  const serverOpens: Array<PromiseWithResolvers<void>> = [];
  const server = Bun.serve<WsConnectionData>({
    hostname: '127.0.0.1',
    port: 0,
    fetch(request, listener) {
      if (new URL(request.url).pathname !== '/ws') return new Response(null, { status: 404 });
      const connectionId = crypto.randomUUID();
      admission.tryReserve(connectionId);
      if (listener.upgrade(request, { data: { kind: 'primary', connectionId, principal: LOCAL_SERVER_PRINCIPAL } })) return;
      admission.release(connectionId);
      return new Response(null, { status: 400 });
    },
    websocket: createServerSocketHandlers({
      primary: {
        open: (peer) => {
          primary.open(peer);
          serverOpens.shift()?.resolve();
        },
        message: (peer, data) => primary.message(peer, data),
        drain: (peer) => primary.drain(peer),
        close: (peer, code, reason) => primary.close(peer, code, reason),
      },
      admission,
      delivery,
      config: { wsIdleTimeoutSeconds: 60, wsBackpressureLimit: 1024, wsMaxPayloadLength: 1024 },
      execution: { message() {} },
      logger: { error() {} },
    }),
  });
  const search = new TranscriptSearchController({
    service: new TranscriptSearchService({ workspaceDirectory: root, logger }),
    ledger: { subscribe: () => () => {} },
    adoption: {},
    listChatIds: () => [],
    hasChat: () => false,
    logger,
  });
  const sockets: BrowserSocket[] = [];
  const attach = async (): Promise<BrowserSocket> => {
    const subscribed = Promise.withResolvers<void>();
    serverOpens.push(subscribed);
    const socket = new BrowserSocket(`ws://127.0.0.1:${server.port}/ws`);
    sockets.push(socket);
    await socket.opened();
    await subscribed.promise;
    return socket;
  };
  try {
    await whileHolding(() => search.initialize(false));
    assert.equal(held.size, 1, 'initialization with search disabled arms one startup publication');
    search.onStatusChanged((status) => {
      publishWebSocketPayload(delivery, 'chat', JSON.stringify(new TranscriptSearchStatusMessage(status)));
    });
    const before = await attach();
    publish();
    const after = await attach();
    const first = await before.next('transcript-search-status');
    assert.ok(first.status, 'the startup frame carries a search status');
    await settle();
    const statuses = (socket: BrowserSocket) =>
      socket.frames.filter((frame) => frame.type === 'transcript-search-status').length;
    const result = {
      before: first.status.phase,
      beforeRepeats: statuses(before) > 1,
      after: statuses(after),
    };
    after.send(PING);
    const pong = await after.next('ws-pong');
    assert.equal(held.size, 0, 'the startup publication is not repeated');
    return { ...result, lateSocketPong: pong.clientRequestId === 'probe' };
  } finally {
    for (const socket of sockets) socket.close();
    await search.close();
    await server.stop(true);
    await rm(root, { recursive: true, force: true });
  }
}

console.log(`RESULT ${JSON.stringify(await probe())}`);

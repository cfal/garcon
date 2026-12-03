// What the original's Telegram routes do once their client has disconnected:
// nothing is cancelled and every action runs to completion. The original's
// routes run on Bun.serve with the real notifier and store, and
// api.telegram.org is replaced by an in-process fake whose replies wait until
// the scenario releases them. An observation calls a handler done only once it
// has settled, and reads what the store kept from notifications.json.
//
//   bun server/parity/cli.ts unit record server/crates/garcon-controller/tests/oracles/telegram-lifecycle.ts \
//     --inputs server/crates/garcon-controller/tests/inputs/telegram-lifecycle.jsonl \
//     --out server/crates/garcon-controller/tests/cases/telegram-lifecycle
import { promises as fs } from 'fs';
import net from 'net';
import os from 'node:os';
import path from 'node:path';
import { createTelegramRoutes } from '../../../../legacy/server/controller/routes/telegram.ts';
import { TelegramNotifier } from '../../../../legacy/server/controller/notifications/telegram.ts';
import { TelegramSettingsStore } from '../../../../legacy/server/controller/notifications/telegram-settings-store.js';

const SCENARIOS = ['resolve', 'token', 'tokenTest', 'test', 'recipient'] as const;
type Scenario = (typeof SCENARIOS)[number];
type Json = Record<string, unknown>;
const WAIT_MS = 3_000;

interface Entry { signal: AbortSignal; done: boolean }
interface Hold { arrived: Promise<void>; released: Promise<void>; arrive(): void; release(): void }
interface Reply { status: number; body: Json & { linkUrl?: string } }
interface Fixture {
  root: string;
  notifications: string;
  entries: Entry[];
  readonly changes: number;
  call(method: string, pathname: string, body?: unknown): Promise<Reply>;
  raw(method: string, pathname: string, body?: string): net.Socket;
  park(method: string): Hold;
  holdRename(): Hold;
  answer(method: string, result: unknown): void;
  answered(method: string): number;
  secrets(): Promise<Json>;
  close(): Promise<void>;
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

async function until(condition: () => boolean, what: string): Promise<void> {
  for (let i = 0; i < WAIT_MS / 10 && !condition(); i += 1) await sleep(10);
  if (!condition()) throw new Error(`Not reached: ${what}`);
}

async function within(promise: Promise<unknown>, what: string): Promise<void> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const expired = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error(`Not reached: ${what}`)), WAIT_MS);
  });
  try {
    await Promise.race([promise, expired]);
  } finally {
    clearTimeout(timer);
  }
}

// The shape of routes/__tests__/workspace-route-fixture.js, without bun:test.
const settings = {
  getRemoteSettingsSnapshotSource: () => ({
    version: 0,
    ui: {},
    paths: { pinnedProjectPaths: [], browseStartPath: '', recentProjectPaths: [] },
    pinnedChatIds: [],
    recentAgentSettings: [],
    executionDefaults: {
      global: { permissionMode: 'default', thinkingMode: 'none', agentSettingsById: {} },
      byAgent: {},
    },
  }),
  setUiSettings: async () => ({}),
};
const agents = {
  getAgentAuthStatusMap: async () => ({}),
  getAgentReadinessMap: async () => ({}),
  getAgentCatalogEntries: async () => [],
};

async function open(): Promise<Fixture> {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), 'telegram-lifecycle-'));
  const notifications = path.join(root, 'notifications.json');
  const telegram = new TelegramSettingsStore(notifications);
  await telegram.init();
  const notifier = new TelegramNotifier(telegram.getBotToken());
  const routes = createTelegramRoutes(settings, agents, notifier, telegram, '/fixture') as unknown as Record<
    string, Record<string, (request: Request) => Promise<Response>>
  >;
  let changes = 0;
  telegram.onChanged(() => { changes += 1; });

  const replies: Record<string, unknown> = {
    getMe: { id: 123, username: 'Garcon_bot', first_name: 'Garcon' },
    getUpdates: [],
  };
  const holds = new Map<string, Hold[]>();
  const answers = new Map<string, number>();
  const entries: Entry[] = [];
  const realFetch = globalThis.fetch;
  const telegramFetch: typeof fetch = async (input, init) => {
    const url = String(input instanceof Request ? input.url : input);
    if (!url.startsWith('https://api.telegram.org')) return realFetch(input, init);
    const method = url.split('/').pop()!;
    const hold = holds.get(method)?.shift();
    if (hold) {
      hold.arrive();
      await hold.released;
    }
    answers.set(method, (answers.get(method) ?? 0) + 1);
    return new Response(JSON.stringify({ ok: true, result: replies[method] ?? null }), {
      status: 200,
      headers: { 'content-type': 'application/json' },
    });
  };
  globalThis.fetch = Object.assign(telegramFetch, { preconnect: realFetch.preconnect });

  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    async fetch(request) {
      const url = new URL(request.url);
      const entry: Entry = { signal: request.signal, done: false };
      entries.push(entry);
      const handler = routes[url.pathname]?.[request.method];
      if (!handler) return new Response('Not Found', { status: 404 });
      try {
        return await handler(request);
      } finally {
        entry.done = true;
      }
    },
  });
  const base = `http://127.0.0.1:${server.port}/api/v1/app/telegram`;
  // The settings file's atomic write ends in a rename: holding it holds the write in flight.
  const writer = fs as unknown as { rename: typeof fs.rename };
  const rename = writer.rename;
  let heldRename: Hold | undefined;
  return {
    root,
    notifications,
    entries,
    get changes() { return changes; },
    async call(method, pathname, body) {
      const response = await fetch(base + pathname, {
        method,
        headers: { 'content-type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      return { status: response.status, body: await response.json() };
    },
    raw(method, pathname, body = '') {
      const socket = net.connect(server.port, '127.0.0.1');
      socket.write(`${method} /api/v1/app/telegram${pathname} HTTP/1.1\r\nHost: localhost\r\n`
        + `Content-Type: application/json\r\nContent-Length: ${body.length}\r\n\r\n${body}`);
      return socket;
    },
    park(method) {
      const hold = newHold();
      holds.set(method, [...(holds.get(method) ?? []), hold]);
      return hold;
    },
    holdRename() {
      const hold = newHold();
      heldRename = hold;
      writer.rename = async (...args) => {
        writer.rename = rename;
        hold.arrive();
        await hold.released;
        return rename(...args);
      };
      return hold;
    },
    answer(method, result) { replies[method] = result; },
    answered(method) { return answers.get(method) ?? 0; },
    async secrets() { return JSON.parse(await fs.readFile(notifications, 'utf8')).telegram; },
    async close() {
      for (const held of holds.values()) for (const hold of held) hold.release();
      holds.clear();
      heldRename?.release();
      writer.rename = rename;
      globalThis.fetch = realFetch;
      await server.stop(true);
    },
  };
}

function newHold(): Hold {
  let arrive = () => {};
  let release = () => {};
  const arrived = new Promise<void>((resolve) => { arrive = resolve; });
  const released = new Promise<void>((resolve) => { release = resolve; });
  return { arrived, released, arrive, release };
}

const startUpdate = (updateId: number, code: string) => ({
  update_id: updateId,
  message: {
    text: `/start ${code}`,
    chat: { id: 4242, type: 'private' },
    from: { username: 'Someone' },
  },
});

// Stores a token and begins a link. Returns the code of the link.
async function beginLink(f: Fixture): Promise<string> {
  await f.call('DELETE', '/token');
  await f.call('PUT', '/token', { botToken: '123:token' });
  const link = (await f.call('POST', '/recipient/link')).body.linkUrl ?? '';
  return link.slice(link.indexOf('start=') + 6);
}

// Links the recipient while the client stays connected.
async function linkRecipient(f: Fixture): Promise<void> {
  f.answer('getUpdates', [startUpdate(7, await beginLink(f))]);
  await f.call('POST', '/recipient/resolve');
}

// Sends from a client that disconnects once its handler waits on the parked
// reply. Returns the handler's entry.
async function disconnectDuring(f: Fixture, method: string, pathname: string, hold: Hold, body = ''): Promise<Entry> {
  const before = f.entries.length;
  const socket = f.raw(method, pathname, body);
  await until(() => f.entries.length > before, 'the request reaching the server');
  const entry = f.entries[before]!;
  await within(hold.arrived, 'the handler parking in Telegram');
  socket.destroy();
  await until(() => entry.signal.aborted, 'the server seeing its client leave');
  return entry;
}

// Waits for the handler to settle and reports whether it did.
async function settles(entry: Entry): Promise<boolean> {
  for (let i = 0; i < WAIT_MS / 10 && !entry.done; i += 1) await sleep(10);
  return entry.done;
}

// `whileHeld` says whether the handler had settled while its client was gone
// and its reply still held; `afterAnswer`, whether it settled once released.
const scenarios: Record<Scenario, (f: Fixture) => Promise<Json>> = {
  async resolve(f) {
    const code = await beginLink(f);
    const hold = f.park('getUpdates');
    const entry = await disconnectDuring(f, 'POST', '/recipient/resolve', hold);
    const whileHeld = entry.done;
    const changes = f.changes;
    f.answer('getUpdates', [startUpdate(7, code)]);
    hold.release();
    const afterAnswer = await settles(entry);
    const stored = await f.secrets();
    return {
      whileHeld,
      afterAnswer,
      changes: f.changes - changes,
      chatId: stored.chatId,
      updateOffset: stored.updateOffset,
    };
  },
  async token(f) {
    await f.call('DELETE', '/token');
    const hold = f.park('getMe');
    const entry = await disconnectDuring(f, 'PUT', '/token', hold, JSON.stringify({ botToken: '123:token' }));
    const whileHeld = entry.done;
    const changes = f.changes;
    hold.release();
    const afterAnswer = await settles(entry);
    const stored = await f.secrets();
    return {
      whileHeld,
      afterAnswer,
      changes: f.changes - changes,
      botToken: stored.botToken,
      pendingLink: Boolean(stored.pendingLinkCode),
    };
  },
  async tokenTest(f) {
    await beginLink(f);
    const before = f.answered('getMe');
    const hold = f.park('getMe');
    const entry = await disconnectDuring(f, 'POST', '/token/test', hold, '{}');
    const whileHeld = entry.done;
    hold.release();
    const afterAnswer = await settles(entry);
    return { whileHeld, afterAnswer, getMeAnswered: f.answered('getMe') - before };
  },
  async test(f) {
    await linkRecipient(f);
    const before = f.answered('sendMessage');
    const hold = f.park('sendMessage');
    const entry = await disconnectDuring(f, 'POST', '/test', hold);
    const whileHeld = entry.done;
    hold.release();
    const afterAnswer = await settles(entry);
    return { whileHeld, afterAnswer, sendMessageAnswered: f.answered('sendMessage') - before };
  },
  async recipient(f) {
    await linkRecipient(f);
    const hold = f.holdRename();
    const before = f.entries.length;
    const socket = f.raw('DELETE', '/recipient');
    await within(hold.arrived, 'the store write reaching its rename');
    const entry = f.entries[before]!;
    socket.destroy();
    await until(() => entry.signal.aborted, 'the server seeing its client leave');
    const whileHeld = entry.done;
    const changes = f.changes;
    hold.release();
    const afterAnswer = await settles(entry);
    return { whileHeld, afterAnswer, changes: f.changes - changes, chatId: (await f.secrets()).chatId };
  },
};

export async function telegramLifecycle(input: { scenario: Scenario }): Promise<Json> {
  const fixture = await open();
  try {
    return await scenarios[input.scenario](fixture);
  } finally {
    await fixture.close();
    await fs.rm(fixture.root, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  for (const scenario of SCENARIOS) {
    console.log(scenario, JSON.stringify(await telegramLifecycle({ scenario })));
  }
}

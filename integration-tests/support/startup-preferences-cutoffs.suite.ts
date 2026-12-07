import { expect, spyOn, test } from 'bun:test';
import { rm } from 'node:fs/promises';
import type { RemoteSettingsSnapshot } from '../../contract/settings.js';
import type { SettingsChangedMessage } from '../../contract/ws-events.js';
import { Deferred, withTimeout } from './deferred.js';
import { GarconTestClient } from './garcon-client.js';
import { createIntegrationFixture, type IntegrationFixture } from './integration-fixture.js';
import { StartupPreferencesRevisions } from './startup-preferences-observer.js';
import { rejectionOf, throwingRejectionOf } from './promise-assertions.js';

class HeldSettingsSocket extends EventTarget {
  readonly held = new Deferred<MessageEvent<string>>();
  readonly closeStarted = new Deferred<void>();
  readonly #socket: WebSocket;
  version: number | undefined;
  #released = false;

  constructor(url: string, protocols: string[], version?: number) {
    super();
    this.version = version;
    this.#socket = new WebSocket(url, protocols);
    for (const type of ['open', 'error', 'close']) {
      this.#socket.addEventListener(type, () => this.dispatchEvent(new Event(type)));
    }
    this.#socket.addEventListener('message', (event) => {
      const { data } = event;
      if (typeof data === 'string' && !this.#released && this.version !== undefined) {
        const frame = JSON.parse(data);
        if (frame.type === 'settings-changed' && frame.settings.version === this.version) {
          this.held.resolve(new MessageEvent('message', { data }));
          return;
        }
      }
      this.dispatchEvent(new MessageEvent('message', { data }));
    });
  }

  get readyState(): number { return this.#socket.readyState; }
  send(data: string): void { this.#socket.send(data); }
  close(code?: number, reason?: string): void {
    this.closeStarted.resolve();
    this.#socket.close(code, reason);
  }

  release(frame?: MessageEvent<string>): void {
    if (this.#released) return;
    this.#released = true;
    if (frame) this.dispatchEvent(frame);
  }
}

test('fixture creation rejects at the setup barrier when its own revision is held', async () => {
  const connect = GarconTestClient.connect;
  const socket = new Deferred<HeldSettingsSocket>();
  const intercept = spyOn(GarconTestClient, 'connect').mockImplementationOnce((url, options) =>
    connect.call(GarconTestClient, url, {
      ...options,
      createWebSocket: (wsUrl, protocols) => {
        const gated = new HeldSettingsSocket(wsUrl, protocols, 1);
        socket.resolve(gated);
        return gated;
      },
    }));
  let fixture: IntegrationFixture | undefined;
  const creating = createIntegrationFixture({ executionBackend: 'in-process' }).then(value => {
    fixture = value;
    return value;
  });
  const rejected = rejectionOf(creating);
  void rejected.catch(() => undefined);
  try {
    const gated = await withTimeout(socket.promise, 8_000, () => 'Fixture setup socket did not attach');
    const held = await withTimeout(gated.held.promise, 8_000, () => 'Fixture setup revision did not reach the held socket');
    expect(JSON.parse(held.data)).toMatchObject({
      type: 'settings-changed', settings: { version: 1, ui: { chatTitle: { enabled: false } } },
    });
    expect(await rejected).toMatchObject({
      message: expect.stringContaining('Timed out waiting for fixture setup settings revision 1 on the primary socket.'),
    });
    expect(gated.closeStarted.settled).toBe(true);
  } finally {
    intercept.mockRestore();
    await creating.catch(() => undefined);
    await fixture?.dispose();
  }
}, 35_000);

async function withHeldSocket(run: (fixture: IntegrationFixture, socket: HeldSettingsSocket) => Promise<void>): Promise<void> {
  const connect = GarconTestClient.connect;
  let gated: HeldSettingsSocket | undefined;
  const intercept = spyOn(GarconTestClient, 'connect').mockImplementationOnce((url, options) =>
    connect.call(GarconTestClient, url, {
      ...options,
      startupPreferences: new StartupPreferencesRevisions(),
      createWebSocket: (wsUrl, protocols) => gated = new HeldSettingsSocket(wsUrl, protocols),
    }));
  let fixture: IntegrationFixture | undefined;
  try {
    fixture = await createIntegrationFixture({ executionBackend: 'in-process' });
    if (!gated) throw new Error('Expected the starting socket');
    gated.version = fixture.setupSettingsVersion + 1;
    await run(fixture, gated);
  } finally {
    intercept.mockRestore();
    await fixture?.dispose();
  }
}

async function startWithHeldPreferences(fixture: IntegrationFixture, socket: HeldSettingsSocket): Promise<MessageEvent<string>> {
  const client = fixture.client;
  const accepted = await client.startDirectChat({
    chatId: fixture.newChatId(), content: 'Synthetic startup settings',
    projectPath: fixture.dirs.project, agent: fixture.directAgents.openAi,
  });
  expect(accepted.status).toBe('accepted');
  const held = await withTimeout(socket.held.promise, 10_000, () => 'Startup settings did not reach the socket');
  expect(JSON.parse(held.data).settings.recentAgentSettings[0].agentId).toBe(fixture.directAgents.openAi.agentId);
  await client.waitForTurnTerminal(accepted.chatId, accepted.turnId);
  return held;
}

for (const cutoff of ['restart', 'disconnect', 'teardown'] as const) {
  test(`startup preferences reach the original socket before ${cutoff}`, () => withHeldSocket(async (fixture, gated) => {
    let held: MessageEvent<string> | undefined;
    let cutting: Promise<void> | undefined;
    try {
      const client = fixture.client;
      held = await startWithHeldPreferences(fixture, gated);

      const drainEntered = new Deferred<{ pending: Promise<void> | undefined }>();
      const prepare = client.prepareSocketClose.bind(client);
      const prepareSpy = spyOn(client, 'prepareSocketClose').mockImplementation(() => {
        const pending = prepare();
        drainEntered.resolve({ pending });
        return pending;
      });
      try {
        cutting = cutoff === 'restart' ? fixture.restartGarcon()
          : cutoff === 'teardown' ? fixture.dispose() : client.disconnect();
        void cutting.catch(() => undefined);
        const { pending } = await withTimeout(Promise.race([
          drainEntered.promise,
          gated.closeStarted.promise.then(() => { throw new Error('Socket closed before the startup settings drain'); }),
        ]), 10_000, () => 'Cutoff did not reach the socket drain');
        expect(pending).toBeDefined();
        expect(gated.closeStarted.settled).toBe(false);
        gated.release(held);
        await cutting;
        const receipts = client.events().filter(event => event.type === 'settings-changed'
          && event.settings.version === gated.version);
        expect(receipts).toHaveLength(1);
        expect(gated.closeStarted.settled).toBe(true);
        if (cutoff === 'disconnect') await client.reconnect();
      } finally {
        prepareSpy.mockRestore();
      }
    } finally {
      gated.release(held);
      await cutting?.catch(() => undefined);
    }
  }), 30_000);
}

test('normal teardown rejects a committed frame never delivered to its owning socket', () => withHeldSocket(async (fixture, gated) => {
  const origin = fixture.client;
  const version = fixture.setupSettingsVersion + 1;
  const witness = await fixture.connectObserver('settings-witness');
  try {
    await startWithHeldPreferences(fixture, gated);
    await witness.waitForEvent((event): event is SettingsChangedMessage => event.type === 'settings-changed'
      && event.settings.version === version, 'startup revision received by the other socket');
    const persisted = await origin.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
    expect(persisted.version).toBe(version);
    expect(persisted.recentAgentSettings[0]?.agentId).toBe(fixture.directAgents.openAi.agentId);
    expect(await throwingRejectionOf(fixture.dispose())).toThrow(new RegExp(
      `Startup preferences on socket generation 1:.*timed out.*"persistedVersion":${persisted.version}.*publication not observed`,
    ));
    expect(gated.closeStarted.settled).toBe(true);
    expect(origin.events().some(event => event.type === 'settings-changed' && event.settings.version === gated.version)).toBe(false);
  } finally {
    gated.release();
    await fixture.dispose().catch(() => undefined);
    await rm(fixture.dirs.root, { force: true, recursive: true });
  }
}), 30_000);

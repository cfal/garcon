import { expect, test } from 'bun:test';
import { existsSync, readdirSync, watch } from 'node:fs';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer, connect, type AddressInfo, type Socket } from 'node:net';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseExecutors } from '../../../contract/executors.js';
import type { SettingsChangedMessage } from '../../../contract/ws-events.js';
import type { PrimaryWsServerMessage } from '../../../contract/ws-protocol.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { ExecutorProcess } from '../../support/execution-backend.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { webSocketProtocolsForAuth } from '../../../contract/ws-auth.js';

test('shutdown closes browser sockets and aborts remote work without waiting for its reply', async () => {
  await withIntegrationFixture('executor-shutdown', async fixture => {
    const root = join(fixture.dirs.root, 'shutdown-worker');
    const directories = {
      root, config: join(root, 'config'), workspace: join(root, 'workspace'),
      project: join(root, 'project'), home: join(root, 'home'),
    };
    for (const directory of Object.values(directories)) await mkdir(directory, { recursive: true });
    const worker = await ExecutorProcess.start({
      repoRoot: fileURLToPath(new URL('../../..', import.meta.url)), directories, environment: {},
      connection: { kind: 'listen', port: 0 },
    });
    const sockets = new Set<Socket>();
    const replies = new Set<Socket>();
    const target = new URL(await worker.connectionUrl());
    const workerPort = Number(target.port);
    const proxy = createServer(client => {
      const upstream = connect(workerPort, '127.0.0.1');
      sockets.add(client); sockets.add(upstream); replies.add(upstream);
      client.pipe(upstream); upstream.pipe(client);
      const close = () => { client.destroy(); upstream.destroy(); };
      client.on('error', close); upstream.on('error', close);
      client.on('close', close); upstream.on('close', close);
    });
    let stopping: Promise<void> | null = null;
    let browser: WebSocket | null = null;
    try {
      await new Promise<void>(resolve => proxy.listen(0, '0.0.0.0', resolve));
      target.hostname = '127.0.0.1';
      target.port = String((proxy.address() as AddressInfo).port);
      const executor = await fixture.client.post<{ id: string }>('/api/v1/executors', {
        label: 'Shutdown worker', direction: 'controller-connects', connectionUrl: target.href,
        noTls: true,
      });
      const deadline = Date.now() + 20_000;
      while (true) {
        const snapshot = await fixture.client.get<{ executors: unknown }>('/api/v1/executors');
        if (parseExecutors(snapshot.executors)?.some(entry => entry.id === executor.id && entry.availability === 'ready')) break;
        if (Date.now() >= deadline) throw new Error('Shutdown worker did not become ready');
        await Bun.sleep(20);
      }
      const agent = fixture.directAgents.openAi;
      await fixture.client.put(`/api/v1/api-provider-assignments?executorId=${executor.id}&apiProviderId=${agent.provider.providerId}`, {});
      const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: 'Synthetic shutdown input' });
      await fixture.client.startDirectChat({
        executorId: executor.id, chatId: fixture.newChatId(), projectPath: directories.project, agent,
        content: 'Synthetic shutdown input',
      });
      await held.received;
      await fixture.client.close();
      browser = new WebSocket(fixture.garcon.baseUrl.replace('http:', 'ws:') + '/ws', webSocketProtocolsForAuth(fixture.garcon.authToken));
      await new Promise<void>((resolve, reject) => {
        browser!.onopen = () => resolve();
        browser!.onerror = () => reject(new Error('Browser socket did not open'));
      });
      const closed = new Promise<CloseEvent>(resolve => { browser!.onclose = resolve; });
      const aborted = held.expectAbort();
      // The request still reaches the worker; only its confirmation is held.
      for (const socket of replies) socket.pause();
      stopping = fixture.garcon.stop();
      await aborted;
      expect((await closed).code).toBe(1001);
      // Native abort is best-effort; a withheld reply does not keep the listener alive.
      // HTTP and upgrade admission during shutdown are covered at their handler boundaries.
      await stopping;
      expect(fixture.garcon.isRunning).toBe(false);
    } finally {
      for (const socket of replies) socket.resume();
      try { await stopping; }
      finally {
        browser?.close();
        try { await worker.stop(); }
        finally {
          for (const socket of sockets) socket.destroy();
          await new Promise<void>(resolve => proxy.close(() => resolve()));
        }
      }
    }
  }, { executionBackend: 'in-process' });
}, 30_000);

test.skipIf(process.platform === 'win32')('shutdown does not wait for automatic title discovery', async () => {
  const serverEnvironment: Record<string, string> = {};
  await withIntegrationFixture('shutdown-title-discovery', async (fixture) => {
    const { client, dirs, garcon } = fixture;
    const revisionIs = (version: number) => (event: PrimaryWsServerMessage): event is SettingsChangedMessage =>
      event.type === 'settings-changed' && event.settings.version === version;
    await client.waitForEvent(revisionIs(fixture.setupSettingsVersion), 'initial settings revision');
    const settingsMark = client.markEvents();
    const saved = await client.updateSettings({ ui: { chatTitle: { enabled: true } } });
    expect(saved.settings.version).toBe(fixture.setupSettingsVersion + 1);
    expect(saved.settings.ui.chatTitle).toEqual({ enabled: true });
    const published = await client.waitForEvent(revisionIs(saved.settings.version), 'enabled Auto title settings revision', {
      afterIndex: settingsMark,
    });
    expect(published.settings.ui.chatTitle).toEqual({ enabled: true });
    await client.ping();

    const marker = (name: string) => join(dirs.root, `title-probe-${name}`);
    const entries = () => readdirSync(dirs.root).filter(file => file.startsWith('title-probe-entered-'));
    const assertHeld = () => {
      expect(entries()).toHaveLength(1);
      expect(existsSync(marker('release')) || existsSync(marker('returned'))).toBe(false);
    };
    const entered = new Deferred<void>();
    const watchEntry = () => {
      if (entries().length) entered.resolve();
    };
    const watcher = watch(dirs.root, watchEntry);
    const chatId = fixture.newChatId();
    const cursor = client.markEvents();
    let stopping: Promise<void> | undefined;
    try {
      await writeFile(marker('armed'), '');
      expect(entries()).toHaveLength(0);
      // A CLI start still generates an automatic title but does not record startup preferences.
      const turn = await client.startChat({
        ...client.directStartRequest({
          chatId, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi,
          content: 'Synthetic title discovery shutdown',
        }),
        origin: 'cli',
      });
      const terminal = await client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex: cursor });
      expect(terminal.type).toBe('agent-run-finished');
      watchEntry();
      await withTimeout(entered.promise, 5_000, () => 'Automatic title discovery did not start its Local Amp auth probe');
      assertHeld();
      stopping = garcon.stop();
      await withTimeout(stopping, 3_000, () => 'Shutdown waited for the held automatic title discovery probe');
      expect(garcon.isRunning).toBe(false);
      assertHeld();
      await client.close();
      const stored = await Bun.file(join(dirs.workspace, 'project-settings.json')).json();
      expect(stored.chatNames?.[chatId]).toBeUndefined();
      expect(stored.remoteSettingsVersion).toBe(saved.settings.version);
      expect(client.eventsSince(cursor).some(event =>
        event.type === 'chat-title-updated' && event.chatId === chatId)).toBe(false);
    } finally {
      watcher.close();
      await writeFile(marker('release'), '');
      await stopping?.catch(() => undefined);
    }
  }, {
    executionBackend: 'remote-controller-dials',
    serverEnvironment,
    executorEnvironment: { AMP_BINARY: '/does-not-exist/amp' },
    async prepareControllerWorkspace(dirs) {
      const binary = join(dirs.root, 'title-probe-amp');
      serverEnvironment.AMP_BINARY = binary;
      // Auto checks Amp auth, and a signed-out result preserves the other generation defaults.
      await writeFile(binary, `#!${process.execPath}
import { existsSync, watch, writeFileSync } from 'node:fs';
const root = new URL('.', import.meta.url);
const marker = name => new URL('title-probe-' + name, root);
if (process.argv[2] === 'usage' && existsSync(marker('armed'))) {
  await new Promise(resolve => {
    const released = () => {
      if (existsSync(root) && !existsSync(marker('release'))) return;
      watcher.close();
      clearTimeout(timeout);
      resolve();
    };
    const watcher = watch(root, released);
    const timeout = setTimeout(() => {
      watcher.close();
      resolve();
    }, 20_000);
    writeFileSync(marker('entered-' + process.pid), '');
    released();
  });
  if (existsSync(root)) writeFileSync(marker('returned'), '');
}
process.exit(1);
`, { mode: 0o700 });
    },
  });
}, 30_000);

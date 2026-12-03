import { expect, test } from 'bun:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer, connect, type AddressInfo, type Socket } from 'node:net';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseExecutors } from '../../../contract/executors.js';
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
    await client.get('/api/v1/app/settings');
    await client.ping();
    const chatId = fixture.newChatId();
    const cursor = client.markEvents();
    try {
      await writeFile(join(dirs.root, 'title-probe-armed'), '');
      // A CLI start still generates an automatic title but does not record startup preferences.
      const turn = await client.startChat({
        ...client.directStartRequest({
          chatId, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi,
          content: 'Synthetic title discovery shutdown',
        }),
        origin: 'cli',
      });
      expect((await client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex: cursor })).type)
        .toBe('agent-run-finished');
      const deadline = performance.now() + 5_000;
      while (!await Bun.file(join(dirs.root, 'title-probe-entered')).exists()) {
        if (performance.now() >= deadline) throw new Error('Automatic title discovery did not start its Local probe');
        await Bun.sleep(20);
      }
      const started = performance.now();
      await garcon.stop();
      expect(performance.now() - started).toBeLessThan(3_000);
      expect((await Bun.file(join(dirs.workspace, 'project-settings.json')).json()).chatNames?.[chatId])
        .toBeUndefined();
      expect(client.eventsSince(cursor).some(event =>
        event.type === 'chat-title-updated' && event.chatId === chatId)).toBe(false);
    } finally {
      await writeFile(join(dirs.root, 'title-probe-release'), '');
    }
  }, {
    executionBackend: 'remote-controller-dials',
    serverEnvironment,
    executorEnvironment: { GARCON_ANTIGRAVITY_BINARY: '/does-not-exist/agy' },
    async prepareControllerWorkspace(dirs) {
      const binary = join(dirs.root, 'title-probe-agy');
      serverEnvironment.GARCON_ANTIGRAVITY_BINARY = binary;
      await writeFile(binary, `#!/bin/sh
set -eu
root="\${0%/*}"
if [ "\${1:-}" = models ] && [ -f "$root/title-probe-armed" ]; then
  : > "$root/title-probe-entered"
  i=0
  while [ -d "$root" ] && [ ! -f "$root/title-probe-release" ] && [ "$i" -lt 300 ]; do
    sleep 0.025
    i=$((i + 1))
  done
fi
exit 1
`, { mode: 0o700 });
    },
  });
}, 30_000);

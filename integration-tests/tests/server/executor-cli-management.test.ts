import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { ExecutorConnection, ExecutorSnapshot } from '../../../contract/executors.js';
import type { TicketBootstrap, TicketWriteResult } from '../../../contract/tickets.js';
import { ApiProvidersInvalidatedMessage, SettingsChangedMessage } from '../../../contract/ws-events.js';
import { withCliFixture, runCli, setExecutorCliPolicy } from '../../support/cli-fixture.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import type { ExecutorScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { ExecutionBackendFixture } from '../../support/execution-backend.js';
import type { IntegrationDirectories } from '../../support/integration-fixture.js';
import { holdOperation, inspectCliContextAt, invokeCliProbe } from '../../support/ipc-cli-probe.js';
import { rejectionOf, throwingRejectionOf } from '../../support/promise-assertions.js';

for (const executionBackend of ['local', 'remote-controller-dials', 'remote-executor-dials'] as const) {
  test(`executor administration and provider assignments work through the CLI (${executionBackend})`, async () => {
    await withCliFixture(`executor-cli-management-${executionBackend}`, async fixture => {
      const origin = fixture.client.executorId;
      const invoke = async (args: string[]) => {
        const result = await runCli(fixture, ['executor', ...args, '--json']);
        expect(result, result.stderr).toMatchObject({ exitCode: 0, stderr: '' });
        return JSON.parse(result.stdout);
      };
      expect((await invoke(['list'])).executors.some((entry: ExecutorSnapshot) => entry.id === origin)).toBe(true);
      if (origin !== 'local') {
        const denied = await runCli(fixture, ['executor', 'providers', '--json']);
        expect(denied).toMatchObject({ exitCode: 3, stdout: '' });
        expect(denied.stderr).toContain('CLI_ACCESS_DENIED');
        await setExecutorCliPolicy(fixture.client, origin, { mode: 'full' }, true);
        const inherited = await fixture.client.post<{ id: string }>('/api/v1/executors', {
          label: 'Synthetic inherited address', direction: 'executor-connects',
        });
        const reveal = await invoke(['connection', inherited.id]) as { connectionUrl: string };
        expect(reveal.connectionUrl).toMatch(new RegExp(`^ws://127\\.0\\.0\\.1:\\d+/executor/${inherited.id}#secret=`, 'u'));
        expect(reveal.connectionUrl).not.toContain('controller.invalid');
        const missing = await runCli(fixture, ['executor', 'create', '--label', 'Synthetic missing address',
          '--direction', 'executor-connects', '--json']);
        expect(missing).toMatchObject({ exitCode: 3, stdout: '' });
        expect(missing.stderr).toContain('GARCON_PUBLIC_URL');
        expect(missing.stderr).not.toContain('outcome is unknown');
        expect((await invoke(['list'])).executors.some((entry: ExecutorSnapshot) => entry.label === 'Synthetic missing address')).toBe(false);
        await invoke(['delete', inherited.id]);
      }
      const { id } = await invoke(['create', '--label', 'Synthetic worker', '--direction', 'executor-connects',
        '--advertise-url', 'wss://controller.test/proxy/{executorId}?route=synthetic']);
      for (const label of ['SYNTHETIC WORKER', 'local']) {
        const duplicate = await runCli(fixture, ['executor', 'create', '--label', label, '--direction', 'executor-connects',
          '--advertise-url', 'wss://controller.test/executor/{executorId}']);
        expect(duplicate).toMatchObject({ exitCode: 3, stdout: '' });
        expect(duplicate.stderr).toContain('VALIDATION_FAILED');
        expect(duplicate.stderr).not.toContain('outcome is unknown');
      }
      expect((await invoke(['list'])).executors.filter((entry: ExecutorSnapshot) => entry.label.toLowerCase() === 'synthetic worker')).toHaveLength(1);
      const oversized = await runCli(fixture, ['executor', 'create', '--label', 'Synthetic oversized address', '--direction', 'executor-connects',
        '--advertise-url', `wss://controller.test/${'{executorId}'.repeat(150)}`]);
      expect(oversized).toMatchObject({ exitCode: 3, stdout: '' });
      expect(oversized.stderr).toContain('exceeds 4096');
      expect((await invoke(['list'])).executors.some((entry: ExecutorSnapshot) => entry.label === 'Synthetic oversized address')).toBe(false);
      expect(await invoke(['show', id])).toMatchObject({ id, availability: 'offline', allowExecutorManagement: false, allowControllerCli: false });
      const descriptor = await invoke(['connection', id]) as ExecutorConnection;
      expect(descriptor.connectionUrl).toStartWith(`wss://controller.test/proxy/${id}?route=synthetic#secret=`);
      expect(JSON.stringify(await invoke(['list']))).not.toContain('secret');
      expect(await invoke(['update', id, '--label', 'Synthetic renamed worker']))
        .toMatchObject({ label: 'Synthetic renamed worker', allowExecutorManagement: false });
      if (origin !== 'local') {
        const denied = await runCli(fixture, ['executor', 'update', id, '--allow-controller-cli', 'true']);
        expect(denied).toMatchObject({ exitCode: 3, stdout: '' });
        expect(denied.stderr).toContain('CLI_ACCESS_DENIED');
      }
      expect(await setExecutorCliPolicy(fixture.client, id, { mode: 'full' }, true))
        .toMatchObject({ cliPermissions: { mode: 'full' }, allowExecutorManagement: true });
      expect(await invoke(['disable', id])).toMatchObject({ enabled: false });
      expect(await invoke(['enable', id])).toMatchObject({ enabled: true });
      const provider = fixture.directAgents.openAi.provider.providerId;
      expect((await invoke(['providers'])).providers.some((entry: { id: string }) => entry.id === provider)).toBe(true);
      expect(await invoke(['assign-provider', id, '--provider', provider])).toEqual({ executorId: id, providerId: provider, assigned: true });
      expect((await invoke(['providers'])).providers.find((entry: { id: string }) => entry.id === provider).executorIds).toContain(id);
      expect(await invoke(['unassign-provider', id, '--provider', provider])).toEqual({ executorId: id, providerId: provider, assigned: false });
      if (origin !== 'local') {
        for (const args of [['list'], ['show', id], ['providers'], ['connection', id]]) {
          const direct = await runCli(fixture, ['executor', ...args, '--json'], 'controller');
          expect(direct, direct.stderr).toMatchObject({ exitCode: 0, stderr: '' });
          expect(await runCli(fixture, ['executor', ...args, '--json'], 'executor')).toEqual(direct);
        }
      }
      const { id: outbound } = await invoke(['create', '--label', 'Synthetic listener', '--direction', 'controller-connects',
        '--connection-url', `ws://127.0.0.1:9/executor#secret=${'A'.repeat(43)}`, '--no-tls', 'true']);
      const duplicateRename = await runCli(fixture, ['executor', 'update', outbound, '--label', 'SYNTHETIC RENAMED WORKER']);
      expect(duplicateRename).toMatchObject({ exitCode: 3, stdout: '' });
      expect(duplicateRename.stderr).toContain('VALIDATION_FAILED');
      expect(await invoke(['show', outbound])).toMatchObject({ label: 'Synthetic listener' });
      expect(await invoke(['show', outbound])).toMatchObject({ direction: 'controller-connects' });
      await invoke(['delete', outbound]);
      if (origin !== 'local') {
        expect(await invoke(['update', origin, '--label', 'Synthetic origin'])).toMatchObject({ label: 'Synthetic origin' });
        for (const args of [['disable', origin], ['delete', origin], ['update', origin, '--allow-executor-management', 'false']]) {
          const result = await runCli(fixture, ['executor', ...args]);
          expect(result).toMatchObject({ exitCode: 3, stdout: '' });
          expect(result.stderr).toContain('CLI_ACCESS_DENIED');
        }
        await setExecutorCliPolicy(fixture.client, origin, { mode: 'full' }, false);
        expect((await runCli(fixture, ['executor', 'connection', id])).stderr).toContain('CLI_ACCESS_DENIED');
        expect((await runCli(fixture, ['executor', 'delete', id])).stderr).toContain('CLI_ACCESS_DENIED');
        expect((await invoke(['list'])).executors.some((entry: ExecutorSnapshot) => entry.id === id)).toBe(true);
        await setExecutorCliPolicy(fixture.client, origin, { mode: 'full' }, true);
      }
      const afterIndex = fixture.client.markEvents();
      expect(await invoke(['delete', id])).toEqual({ id, deleted: true });
      const cleanupVersion = origin === 'local' ? 3 : 4;
      await Promise.all([
        fixture.client.waitForEvent(
          (event): event is SettingsChangedMessage => event instanceof SettingsChangedMessage && event.settings.version === cleanupVersion,
          `settings-changed v${cleanupVersion} after deleting the assigned executor`, { afterIndex },
        ),
        fixture.client.waitForEvent(
          (event): event is ApiProvidersInvalidatedMessage => event instanceof ApiProvidersInvalidatedMessage,
          'provider assignment invalidation after deletion', { afterIndex },
        ),
      ]);
      await fixture.client.ping();
    }, { executionBackend });
  }, 60_000);

  test(`CLI onboarding inherits the controller public URL (${executionBackend})`, async () => {
    await withCliFixture(`executor-cli-public-url-${executionBackend}`, async fixture => {
      const origin = fixture.client.executorId;
      if (origin !== 'local') await setExecutorCliPolicy(fixture.client, origin, { mode: 'full' }, true);
      const created = await runCli(fixture, ['executor', 'create', '--label', 'Synthetic inherited worker', '--direction', 'executor-connects', '--json']);
      expect(created, created.stderr).toMatchObject({ exitCode: 0, stderr: '' });
      const { id } = JSON.parse(created.stdout);
      const reveal = await runCli(fixture, ['executor', 'connection', id, '--json']);
      expect(reveal, reveal.stderr).toMatchObject({ exitCode: 0, stderr: '' });
      const connection = JSON.parse(reveal.stdout) as ExecutorConnection;
      expect(connection.connectionUrl).toStartWith(`wss://controller.test/garcon/executor/${id}#secret=`);
      const stored = JSON.parse(await readFile(join(fixture.dirs.workspace, 'executors.json'), 'utf8'));
      expect(stored.executors.find((entry: { id: string }) => entry.id === id).connection)
        .toEqual({ kind: 'executor-connects', advertisedUrl: null });
    }, { executionBackend, serverEnvironment: { GARCON_PUBLIC_URL: 'https://controller.test/garcon/', GARCON_BASE_PATH: '/garcon' } });
  }, 60_000);
}

for (const executionBackend of ['remote-controller-dials', 'remote-executor-dials'] as const) {
  test(`CLI dispatch preserves the live grant and ticket actor (${executionBackend})`, async () => {
    const root = await mkdtemp(join(tmpdir(), 'garcon-cli-dispatch-'));
    function directories(root: string): IntegrationDirectories {
      return { root, config: join(root, 'config'), workspace: join(root, 'workspace'),
        project: join(root, 'project'), home: join(root, 'home') };
    }
    const controller = directories(join(root, 'controller'));
    const worker = directories(join(root, 'worker'));
    const backend = new ExecutionBackendFixture(executionBackend, worker, {});
    try {
      await Promise.all([controller, worker].flatMap(dirs =>
        Object.values(dirs).map(directory => mkdir(directory, { recursive: true }))));
      const process = await backend.start({
        repoRoot: fileURLToPath(new URL('../../..', import.meta.url)),
        configDir: controller.config, workspaceDir: controller.workspace,
        projectDir: controller.project, homeDir: controller.home,
      });
      const client = await GarconTestClient.connect(process.baseUrl, { authToken: process.authToken });
      try {
        const role = 'executor';
        const context = () => inspectCliContextAt(worker.config, role);
        expect(await throwingRejectionOf(context())).toThrow('HTTP 403');
        await setExecutorCliPolicy(client, backend.executorId, { mode: 'full' });
        expect((await context()).target).toBe(backend.executorId);
        const { storeId } = await invokeCliProbe<TicketBootstrap>(worker.config, role, 'ticket-bootstrap', null);
        const mutation = (title: string) => ({
          requestId: crypto.randomUUID(), expectedStoreId: storeId,
          payload: { action: 'create' as const, input: { project: 'fixture', title } },
        });
        const invalid = mutation('Synthetic invalid \ud800');
        const denied = await invokeCliProbe<{ status: number; body: unknown }>(worker.config, role, 'malformed-ticket',
          { body: JSON.stringify(invalid) });
        expect(denied).toMatchObject({
          status: 400,
          body: { error: 'Request body is not well-formed Unicode.', errorCode: 'VALIDATION_FAILED', retryable: false },
        });
        const direct = await fetch(`${process.baseUrl}/api/v1/tickets/mutate`, {
          method: 'POST', headers: { authorization: `Bearer ${process.authToken}`, 'content-type': 'application/json' },
          body: JSON.stringify(invalid),
        });
        expect({ status: direct.status, body: await direct.json() }).toEqual({ status: denied.status, body: denied.body });
        const valid = mutation('Synthetic replacement \ufffd');
        const created = await invokeCliProbe<TicketWriteResult>(worker.config, role, 'ticket-mutate', valid);
        expect(created.ticket).toMatchObject({
          title: 'Synthetic replacement \ufffd',
          createdBy: { kind: 'executor', executorId: backend.executorId },
        });
        const legacy = client.patch(`/api/v1/executors/${backend.executorId}`, { allowExecutorManagement: true });
        expect(await rejectionOf(legacy)).toMatchObject({ status: 409, body: { errorCode: 'SCRIPT_POLICY_CHANGED' } });
        expect(await setExecutorCliPolicy(client, backend.executorId, { mode: 'full' }, true))
          .toMatchObject({ allowExecutorManagement: true });
        const objectFormDirection = JSON.stringify({ label: 'Synthetic worker', direction: { 'executor-connects': null } });
        const forwardedRefusal = await invokeCliProbe<{ status: number; body: unknown }>(worker.config, role,
          'invalid-executor-create', { body: objectFormDirection });
        expect(forwardedRefusal).toMatchObject({ status: 400, body: { errorCode: 'VALIDATION_FAILED' } });
        const directRefusal = await fetch(`${process.baseUrl}/api/v1/executors`, {
          method: 'POST', headers: { authorization: `Bearer ${process.authToken}`, 'content-type': 'application/json' },
          body: objectFormDirection,
        });
        expect({ status: directRefusal.status, body: await directRefusal.json() }).toEqual(forwardedRefusal);
        await setExecutorCliPolicy(client, backend.executorId, { mode: 'off' });
        expect(await throwingRejectionOf(context())).toThrow('HTTP 403');
      } finally {
        try { await client.close(); }
        finally { await process.stop(); }
      }
    } finally {
      try { await backend.stop(); }
      finally { await rm(root, { recursive: true, force: true }); }
    }
  }, 60_000);

  test(`CLI management preserves active work and restart fencing (${executionBackend})`, async () => {
    await withCliFixture(`executor-cli-fences-${executionBackend}`, async fixture => {
      const origin = fixture.client.executorId;
      await setExecutorCliPolicy(fixture.client, origin, { mode: 'full' }, true);
      const role = 'executor';
      const pinned = await holdOperation(fixture, role, 'create-executor', '');
      try {
        const held = fixture.fakeProviders.openAi.holdNext({ model: fixture.directAgents.openAi.provider.model });
        try {
          const chatId = fixture.newChatId();
          const turn = await fixture.client.startDirectChat({ chatId, content: 'Synthetic held management turn',
            projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi });
          await held.received;
          const blocked = await runCli(fixture, ['executor', 'disable', origin], 'controller');
          expect(blocked).toMatchObject({ exitCode: 3, stdout: '' });
          expect(blocked.stderr).toContain('EXECUTOR_IN_USE');
          held.releaseText('Synthetic completion');
          await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
        } finally { held.releaseText('Synthetic cleanup'); }
        await fixture.crashAndRestartGarcon({ preserveExecutorWorker: true });
        const denied = await pinned.release();
        expect(denied).toMatchObject({ kind: 'http', status: 409, errorCode: 'CLI_CONTROLLER_CHANGED' });
        expect(denied).toHaveProperty('message', expect.stringContaining('restarted'));
      } finally { await pinned.close(); }
      const current = await runCli(fixture, ['executor', 'show', origin, '--json']);
      expect(current, current.stderr).toMatchObject({ exitCode: 0 });
      expect(JSON.parse(current.stdout)).toMatchObject({ allowExecutorManagement: true });
      expect(await fixture.client.get<ExecutorScriptPolicySnapshot>(`/api/v1/script-permissions/executors/${origin}`))
        .toMatchObject({ cliPermissions: { mode: 'full' }, allowExecutorManagement: true });
    }, { executionBackend });
  }, 60_000);
}

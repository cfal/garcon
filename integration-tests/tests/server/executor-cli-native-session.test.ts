import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseExecutors } from '../../../contract/executors.js';
import { ExecutorsChangedMessage } from '../../../contract/ws-events.js';
import { runCli, withCliFixture, type IntegrationFixture } from '../../support/cli-fixture.js';
import { ExecutorProcess, exportControllerConnection, remoteBackendsForTrace } from '../../support/execution-backend.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';

const REPO = fileURLToPath(new URL('../../..', import.meta.url));
const ABSENT = '22222222-2222-4222-8222-222222222222';
const UNSUPPORTED = 'synthetic-unsupported-agent';

async function waitForAvailability(fixture: IntegrationFixture, id: string, availability: 'ready' | 'offline') {
  const client = fixture.client;
  const afterIndex = client.markEvents();
  const result = await client.get<{ executors: unknown }>('/api/v1/executors');
  const executors = parseExecutors(result.executors);
  if (!executors) throw new Error('Invalid executor snapshot');
  if (executors.some(executor => executor.id === id && executor.availability === availability)) return;
  await client.waitForEvent(
    (message): message is ExecutorsChangedMessage => message instanceof ExecutorsChangedMessage
      && message.executors.some(executor => executor.id === id && executor.availability === availability),
    `executor ${id} is ${availability}`, { afterIndex, timeoutMs: 20_000 },
  );
}

for (const executionBackend of remoteBackendsForTrace()) {
  test(`native session lookup uses durable bindings with or without inventory (${executionBackend})`, async () => {
    await withCliFixture('executor-cli-native-session', async fixture => {
      const { client, directAgents, dirs } = fixture;
      const agent = directAgents.openAi;
      const root = join(dirs.root, 'lookup-target');
      const workerDirs = { root, config: join(root, 'config'), workspace: join(root, 'workspace'), project: join(root, 'project'), home: join(root, 'home') };
      for (const directory of Object.values(workerDirs)) await mkdir(directory, { recursive: true });
      const target = await client.post<{ id: string }>('/api/v1/executors', {
        label: 'Lookup target', direction: 'executor-connects', noTls: true,
      });
      const connection = new URL(await exportControllerConnection({
        repoRoot: REPO, configDir: dirs.config, homeDir: dirs.home,
      }, target.id));
      connection.protocol = 'ws:';
      connection.host = new URL(fixture.garcon.baseUrl).host;
      const worker = await ExecutorProcess.start({
        repoRoot: REPO, directories: workerDirs, environment: {},
        connection: { kind: 'dial', url: connection.href },
      });
      try {
        await waitForAvailability(fixture, target.id, 'ready');
        await client.put(`/api/v1/api-provider-assignments?executorId=${target.id}&apiProviderId=${agent.provider.providerId}`, {});
        const chatId = fixture.newChatId();
        const turn = await client.startDirectChat({
          chatId, executorId: target.id, projectPath: workerDirs.project, agent, content: 'Synthetic stored native binding',
        });
        expect(await client.waitForTurnTerminal(chatId, turn.turnId)).toMatchObject({ type: 'agent-run-finished' });
        const { agentSessionId } = await waitForPersistedNativeSession({ directories: dirs, chatId, agentId: agent.agentId });
        if (!agentSessionId) throw new Error('Expected a durable native session');

        const found = async (filter?: string) => {
          for (const runtime of ['controller', 'executor'] as const) {
            const args = ['lookup-native-session', agentSessionId, '--executor', target.id];
            if (filter) args.push('--agent', filter);
            expect(await runCli(fixture, args, runtime)).toEqual({ exitCode: 0, stdout: `${chatId}\n`, stderr: '' });
          }
        };
        const refused = async (id: string, code: string, filter?: string) => {
          for (const runtime of ['controller', 'executor'] as const) {
            const args = ['lookup-native-session', agentSessionId, '--executor', id];
            if (filter) args.push('--agent', filter);
            const result = await runCli(fixture, args, runtime);
            expect(result).toMatchObject({ exitCode: 2, stdout: '' });
            expect(result.stderr).toContain(code);
          }
        };

        await found();
        await found(agent.agentId);
        await refused(ABSENT, 'NATIVE_SESSION_NOT_FOUND');
        await refused(ABSENT, 'NATIVE_SESSION_NOT_FOUND', agent.agentId);
        await refused(target.id, 'UNSUPPORTED_AGENT', UNSUPPORTED);

        await client.patch(`/api/v1/executors/${target.id}`, { enabled: false });
        await waitForAvailability(fixture, target.id, 'offline');
        await found();
        await found(agent.agentId);
        await refused(target.id, 'UNSUPPORTED_AGENT', UNSUPPORTED);

        await fixture.restartGarcon();
        await waitForAvailability(fixture, target.id, 'offline');
        await found();
        await found(agent.agentId);
        await refused(target.id, 'NATIVE_SESSION_NOT_FOUND', UNSUPPORTED);
      } finally {
        await worker.stop();
      }
    }, { executionBackend });
  }, 90_000);
}

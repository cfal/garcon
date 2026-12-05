import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { AgentCredentialReference } from '../../../contract/agent-execution.js';
import type { ApiProviderManagement } from '../../../contract/api-providers.js';
import { parseExecutors, type ExecutorConnection } from '../../../contract/executors.js';
import type { ChatTitleUpdatedMessage, ExecutorsChangedMessage, SettingsChangedMessage } from '../../../contract/ws-events.js';
import { servePairedRuntime } from '../../../legacy/server/remote/__tests__/runtime-adapter.js';
import { ProducerRelay } from '../../../legacy/server/remote/server/producer-relay.js';
import { createExecutorSecret, executorConnectionUrl, parseConnectionUrl } from '../../../legacy/server/remote/transport/connection-url.js';
import { RpcReplyJournal } from '../../../legacy/server/remote/transport/rpc-journal.js';
import { WebSocketLink } from '../../../legacy/server/remote/transport/websocket-link.js';
import { defaultAgentIntegrations } from '../../../legacy/server/runtime/agents/default-agent-integrations.js';
import { ExecutionRuntime } from '../../../legacy/server/runtime/execution-runtime.js';
import { remoteBackendsForTrace, type ExecutionBackend } from '../../support/execution-backend.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { INTEGRATION_OPENAI_API_KEY } from '../../support/openai-test-contract.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const native = process.env.GARCON_TEST_CONTROLLER === 'rust';
const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const nativeController = process.env.GARCON_TEST_RUST_STANDALONE_CONTROLLER_BINARY
  ?? join(repoRoot, 'target/release', process.platform === 'win32' ? 'garcon-controller.exe' : 'garcon-controller');

for (const executionBackend of remoteBackendsForTrace()) {
  test(`releases an assigned Direct Chat Completions credential without a Local integration (${executionBackend})`, async () => {
    const previousController = process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
    if (native) process.env.GARCON_TEST_RUST_CONTROLLER_BINARY = nativeController;
    try {
      await withIntegrationFixture('remote-provider-credential-release', async (fixture) => {
        const { client, directAgents, fakeProviders } = fixture;
        const agent = directAgents.openAi;
        const { providerId, endpointId, model, protocol } = agent.provider;
        const { executorId } = client;
        const management = () => client.get<ApiProviderManagement>('/api/v1/api-providers');
        const assignment = `/api/v1/api-provider-assignments?executorId=${executorId}&apiProviderId=${providerId}`;
        const start = (content: string) => client.startDirectChat({
          chatId: fixture.newChatId(), agent, projectPath: fixture.executionDirs.project, content,
        });
        expect((await management()).assignments.assignments[executorId]).toContain(providerId);
        expect((await management()).assignments.assignments.local ?? []).not.toContain(providerId);
        if (native) {
          const { executors } = await client.get<{ executors: unknown }>('/api/v1/executors');
          expect(parseExecutors(executors)?.find((entry) => entry.id === 'local'))
            .toMatchObject({ availability: 'offline', lastError: { message: 'Local executor is unavailable' } });
        } else {
          const { catalog } = await client.get<{ catalog: { agents: { id: string }[] } }>('/api/v1/models?executorId=local');
          expect(catalog.agents.some((entry) => entry.id === agent.agentId)).toBe(false);
        }

        const cursor = client.markEvents();
        const { settings } = await client.updateSettings({ ui: { chatTitle: {
          enabled: true, executorId, agentId: agent.agentId, model,
          apiProviderId: providerId, modelEndpointId: endpointId, modelProtocol: protocol, thinkingMode: 'none',
        } } });
        await client.waitForEvent((event): event is SettingsChangedMessage =>
          event.type === 'settings-changed' && event.settings.version === settings.version,
        'remote title selection committed on the socket', { afterIndex: cursor });

        const content = 'Synthetic remote chat prompt';
        const title = 'Synthetic remote title';
        const turn = fakeProviders.openAi.holdNext({ lastUserText: content });
        const titleRequest = fakeProviders.openAi.holdNext({});
        const started = await start(content);
        try {
          // The server records a request only after checking its configured synthetic Bearer key.
          const [chatRequest, generatedRequest] = await Promise.all([turn.received, titleRequest.received]);
          expect(chatRequest.body.messages).toEqual([{ role: 'user', content }]);
          expect(generatedRequest.body.model).toBe(model);
          expect(generatedRequest.body.messages).toHaveLength(1);
          expect(generatedRequest.lastUserText).toContain(`<chat_history>\n${content}\n</chat_history>`);
        } finally {
          turn.releaseEcho();
          titleRequest.releaseText(title);
        }
        expect(await client.waitForTurnTerminal(started.chatId, started.turnId, { afterIndex: cursor }))
          .toMatchObject({ type: 'agent-run-finished' });
        expect(await client.waitForEvent((event): event is ChatTitleUpdatedMessage =>
          event.type === 'chat-title-updated' && event.chatId === started.chatId,
        'credentialed remote title', { afterIndex: cursor })).toMatchObject({ title });
        const stored = await Bun.file(join(fixture.dirs.workspace, 'project-settings.json')).json();
        expect(stored.chatNames[started.chatId]).toBe(title);

        await client.delete(assignment);
        expect(await rejectionOf(start('Synthetic revoked direct start')))
          .toMatchObject({ status: 409, body: { errorCode: 'API_PROVIDER_UNAVAILABLE' } });
        expect(await rejectionOf(client.generateChatTitle({ chatId: started.chatId, message: content })))
          .toMatchObject({ status: 502, body: { errorCode: 'TITLE_GENERATION_FAILED' } });
        expect(fakeProviders.openAi.requests()).toHaveLength(2);

        const profile = (await management()).providers.find((entry) => entry.id === providerId);
        if (!profile) throw new Error('Missing the configured provider profile');
        await assertReverseCredentialPolicy(fixture, executionBackend, {
          kind: 'api-provider-endpoint', apiProviderId: providerId, endpointId, revision: profile.revision,
        });
      }, {
        executionBackend,
        serverEnvironment: native ? {} : {
          BUN_OPTIONS: '--preload ./integration-tests/support/reference-without-local-direct.ts',
        },
        executorEnvironment: { BUN_OPTIONS: '' },
      });
    } finally {
      if (previousController === undefined) delete process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
      else process.env.GARCON_TEST_RUST_CONTROLLER_BINARY = previousController;
    }
  }, 45_000);
}

// Exercises the live reverse call separately: a rejected start alone might never read credentials.
async function assertReverseCredentialPolicy(
  fixture: IntegrationFixture,
  backend: Exclude<ExecutionBackend, 'in-process'>,
  reference: AgentCredentialReference,
) {
  const { client } = fixture;
  const { openAi, anthropic } = fixture.directAgents;
  const workspaceDir = join(fixture.dirs.root, 'credential-peer');
  await mkdir(workspaceDir);
  const relay = new ProducerRelay();
  const journal = new RpcReplyJournal();
  const scopes: ReturnType<typeof servePairedRuntime>[] = [];
  let peer: WebSocketLink | undefined;
  let runtime: ExecutionRuntime | undefined;
  const attach = (secret: string, executorId?: string) => {
    const link = new WebSocketLink({ role: 'worker', executorId, secret, noTls: true });
    peer = link;
    link.onSession((session) => {
      runtime ??= new ExecutionRuntime({
        id: session.executorId, workspaceDir, projectBasePath: fixture.dirs.project,
        integrations: defaultAgentIntegrations.filter((entry) =>
          entry.integrationId === openAi.agentId || entry.integrationId === anthropic.agentId),
        resolveCredential: async () => null,
      });
      scopes.push(servePairedRuntime(link, session, runtime, relay, journal));
    });
    return link;
  };
  try {
    const cursor = client.markEvents();
    const label = 'Credential policy peer';
    let executorId: string;
    if (backend === 'remote-controller-dials') {
      const secret = createExecutorSecret();
      const url = attach(secret).listen(0, '127.0.0.1');
      const created = await client.post<{ id: string }>('/api/v1/executors', {
        label, direction: 'controller-connects', connectionUrl: executorConnectionUrl(url, secret), noTls: true,
      });
      executorId = created.id;
    } else {
      const created = await client.post<ExecutorConnection & { id: string }>('/api/v1/executors', {
        label, direction: 'executor-connects', noTls: true,
      });
      executorId = created.id;
      const { socketUrl, secret } = parseConnectionUrl(created.connectionUrl);
      const url = new URL(socketUrl);
      url.host = new URL(fixture.garcon.baseUrl).host;
      attach(secret, executorId).dial(url.href);
    }
    await client.waitForEvent((event): event is ExecutorsChangedMessage =>
      event.type === 'executors-changed' && event.executors.some((entry) =>
        entry.id === executorId && entry.availability === 'ready'),
    'credential policy peer installed', { afterIndex: cursor });
    const rpc = scopes.at(-1)?.connection.primary;
    if (!rpc) throw new Error('Missing authenticated credential policy connection');
    const resolve = (agentId = openAi.agentId, selected = reference) =>
      rpc.call(agentId, 'credentials.resolve', { reference: selected });
    const denied = { outcome: 'rejected', code: 'API_PROVIDER_UNAVAILABLE' };
    expect(await rejectionOf(resolve())).toMatchObject(denied);

    const assignment = `/api/v1/api-provider-assignments?executorId=${executorId}&apiProviderId=${reference.apiProviderId}`;
    await client.put(assignment, {});
    expect(await resolve()).toEqual({ kind: 'api-key', value: INTEGRATION_OPENAI_API_KEY });
    expect(await rejectionOf(resolve('synthetic-uninstalled'))).toMatchObject({
      outcome: 'rejected', message: 'Operation is not permitted on the controller',
    });
    expect(await rejectionOf(resolve(anthropic.agentId))).toMatchObject({ outcome: 'rejected', code: 'INVALID_ENDPOINT' });
    expect(await rejectionOf(resolve(openAi.agentId, { ...reference, endpointId: 'wrong_endpoint' }))).toMatchObject(denied);
    expect(await rejectionOf(resolve(openAi.agentId, { ...reference, revision: reference.revision + 1 }))).toMatchObject({
      outcome: 'rejected', code: 'API_PROVIDER_CONFIGURATION_CHANGED',
    });
    await client.delete(assignment);
    expect(await rejectionOf(resolve())).toMatchObject(denied);
  } finally {
    await peer?.dispose();
    for (const scope of scopes) await scope.dispose();
    relay.dispose();
    journal.dispose();
    await runtime?.dispose();
  }
}

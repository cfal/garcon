import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { AgentCredentialReference } from '../../../contract/agent-execution.js';
import type { ApiProviderManagement } from '../../../contract/api-providers.js';
import type { AgentHandoffCommandRequest, AgentHandoffCommandResponse } from '../../../contract/chat-command-contracts.js';
import { parseExecutors, type ExecutorConnection } from '../../../contract/executors.js';
import type { ChatTitleUpdatedMessage, ExecutorsChangedMessage, SettingsChangedMessage } from '../../../contract/ws-events.js';
import { servePairedRuntime } from '../../../legacy/server/remote/__tests__/runtime-adapter.js';
import { ProducerRelay } from '../../../legacy/server/remote/server/producer-relay.js';
import { createExecutorSecret, executorConnectionUrl, parseConnectionUrl } from '../../../legacy/server/remote/transport/connection-url.js';
import { RpcReplyJournal } from '../../../legacy/server/remote/transport/rpc-journal.js';
import { WebSocketLink } from '../../../legacy/server/remote/transport/websocket-link.js';
import { defaultAgentIntegrations } from '../../../legacy/server/runtime/agents/default-agent-integrations.js';
import { ExecutionRuntime } from '../../../legacy/server/runtime/execution-runtime.js';
import { withTimeout } from '../../support/deferred.js';
import { remoteBackendsForTrace, type ExecutionBackend } from '../../support/execution-backend.js';
import { withIntegrationFixture, type IntegrationFixture, type IntegrationFixtureOptions } from '../../support/integration-fixture.js';
import { INTEGRATION_OPENAI_API_KEY } from '../../support/openai-test-contract.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

const native = (process.env.GARCON_TEST_CONTROLLER ?? 'rust') === 'rust';
const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const nativeController = process.env.GARCON_TEST_RUST_STANDALONE_CONTROLLER_BINARY
  ?? join(repoRoot, 'target/release', process.platform === 'win32' ? 'garcon-controller.exe' : 'garcon-controller');
const fixtureEnvironment: Pick<IntegrationFixtureOptions, 'serverEnvironment' | 'executorEnvironment'> = {
  serverEnvironment: native ? {} : {
    BUN_OPTIONS: '--preload ./integration-tests/support/reference-without-local-direct.ts',
  },
  executorEnvironment: { BUN_OPTIONS: '' },
};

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
        await assertNoLocalDirectIntegration(fixture);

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
      }, { executionBackend, ...fixtureEnvironment });
    } finally {
      if (previousController === undefined) delete process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
      else process.env.GARCON_TEST_RUST_CONTROLLER_BINARY = previousController;
    }
  }, 45_000);

  test(`continues on the assigned Direct Chat Completions profile after a promptless handoff (${executionBackend})`, async () => {
    const previousController = process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
    if (native) process.env.GARCON_TEST_RUST_CONTROLLER_BINARY = nativeController;
    try {
      await withIntegrationFixture('remote-provider-credential-handoff', verifyHandoffContinuation,
        { executionBackend, ...fixtureEnvironment });
    } finally {
      if (previousController === undefined) delete process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
      else process.env.GARCON_TEST_RUST_CONTROLLER_BINARY = previousController;
    }
  }, 45_000);
}

async function assertNoLocalDirectIntegration({ client, directAgents }: IntegrationFixture) {
  if (native) {
    const { executors } = await client.get<{ executors: unknown }>('/api/v1/executors');
    expect(parseExecutors(executors)?.find((entry) => entry.id === 'local'))
      .toMatchObject({ availability: 'offline', lastError: { message: 'Local executor is unavailable' } });
  } else {
    const { catalog } = await client.get<{ catalog: { agents: { id: string }[] } }>('/api/v1/models?executorId=local');
    expect(catalog.agents.some((entry) => entry.id === directAgents.openAi.agentId)).toBe(false);
  }
}

async function verifyHandoffContinuation(fixture: IntegrationFixture) {
  const { client, dirs, executionDirs, fakeProviders } = fixture;
  const { agentId, agentSettings, provider } = fixture.directAgents.openAi;
  const { executorId } = client;
  const model = fakeProviders.openAi;
  const chatId = fixture.newChatId();
  const rows = () => probeTranscriptLedger(transcriptLedgerPath(dirs.workspace, chatId));
  const terminals = (cursor: number) => client.eventRecords().slice(cursor).flatMap(({ parsed }) =>
    (parsed.type === 'agent-run-finished' || parsed.type === 'agent-run-failed') && parsed.chatId === chatId
      ? [parsed] : []);
  const target = {
    executorId, agentId, agentSettings, model: provider.model, apiProviderId: provider.providerId,
    modelEndpointId: provider.endpointId, modelProtocol: provider.protocol,
    permissionMode: 'default', thinkingMode: 'none',
  } satisfies AgentHandoffCommandRequest['handoff']['target'];
  let stage = 'remote-only credential setup';
  try {
    await assertNoLocalDirectIntegration(fixture);
    const { assignments } = await client.get<ApiProviderManagement>('/api/v1/api-providers');
    expect(Object.entries(assignments.assignments)
      .filter(([, profiles]) => profiles.includes(provider.providerId)).map(([id]) => id)).toEqual([executorId]);
    const { settings } = await client.updateSettings({ ui: {
      chatTitle: { enabled: false },
      agentSwitchCompaction: { enabled: false },
    } });
    expect(settings.ui.chatTitle?.enabled).toBe(false);
    expect(settings.ui.agentSwitchCompaction?.enabled).toBe(false);

    stage = 'worker Shell source turn';
    const sourceCommand = 'printf synthetic-source-output';
    const sourceCursor = client.markEvents();
    const source = await client.startChat({
      executorId, chatId, agentId: 'shell', model: 'sh', projectPath: executionDirs.project,
      permissionMode: 'default', thinkingMode: 'none', origin: 'interactive',
      agentSettings: { ownerId: 'shell', schemaVersion: 1, values: {} },
      clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), command: sourceCommand,
    });
    expect(await client.waitForTurnTerminal(chatId, source.turnId, { afterIndex: sourceCursor }))
      .toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
    await client.waitForProcessing(chatId, false, { afterIndex: sourceCursor });
    const before = (await client.getChatSnapshot(chatId)).chat;
    expect(before).toMatchObject({ id: chatId, executorId, agentId: 'shell', apiProviderId: null });
    const beforeRows = rows();
    expect(beforeRows.filter(({ kind }) => kind === 'run-ended')).toHaveLength(1);
    expect(model.requests()).toHaveLength(0);

    stage = 'promptless handoff';
    const handoffCursor = client.markEvents();
    const request = {
      chatId, clientRequestId: crypto.randomUUID(),
      handoff: { expectedAgentOwnershipEpoch: before.agentOwnershipEpoch, target },
    } satisfies AgentHandoffCommandRequest;
    const moved = await client.post<AgentHandoffCommandResponse>('/api/v1/chats/agent-handoff', request);
    expect(moved).toMatchObject({ success: true, chatId });
    expect(moved).not.toHaveProperty('turnId');
    const after = (await client.getChatSnapshot(chatId)).chat;
    const selected = {
      id: chatId, executorId, agentId, model: provider.model, apiProviderId: provider.providerId,
      modelEndpointId: provider.endpointId, modelProtocol: provider.protocol,
      agentOwnershipEpoch: moved.chat.agentOwnershipEpoch,
    };
    expect(after).toMatchObject(selected);
    expect(after.agentOwnershipEpoch).not.toBe(before.agentOwnershipEpoch);
    const switched = rows();
    expect(switched.slice(0, beforeRows.length)).toEqual(beforeRows);
    expect(switched.slice(beforeRows.length)).toMatchObject([{
      kind: 'agent-switch', value: { fromAgentId: 'shell', toAgentId: agentId },
    }]);
    expect(switched).toHaveLength(beforeRows.length + 1);
    expect(terminals(handoffCursor)).toHaveLength(0);
    expect(model.requests()).toHaveLength(0);

    stage = 'continue after successful worker Shell turn and promptless handoff';
    const command = 'continue';
    const answer = 'Synthetic destination answer after handoff';
    const held = model.holdNext({
      model: provider.model,
      matchesLastUserText: (text) => text === command || text.endsWith(`\n${command}`),
    });
    const cursor = client.markEvents();
    const clientRequestId = crypto.randomUUID();
    const clientMessageId = crypto.randomUUID();
    const continued = await client.runChat({ chatId, clientRequestId, clientMessageId, command });
    expect(continued).toMatchObject({ chatId, clientRequestId });
    expect(continued.turnId).not.toBe(source.turnId);
    const terminal = client.waitForTurnTerminal(chatId, continued.turnId, { afterIndex: cursor });
    try {
      // Only a request that passed the fake server's synthetic Bearer check can enter this hold.
      const received = await withTimeout(Promise.race([
        held.received,
        terminal.then((event) => {
          const reason = event.type === 'agent-run-failed' ? event.error : event.outcome ?? event.type;
          throw new Error(`Turn ended before the authenticated destination request: ${reason}`);
        }),
      ]), 8_000, () => 'No authenticated destination request within 8 seconds');
      expect(received.body.model).toBe(provider.model);
      expect(model.requests()).toEqual([received]);
    } finally {
      held.releaseText(answer);
    }
    const done = await terminal;
    expect(done).toMatchObject({ type: 'agent-run-finished', outcome: 'finished', turnId: continued.turnId, clientRequestId });
    await client.waitForProcessing(chatId, false, { afterIndex: cursor });
    await client.ping();

    stage = 'persisted continuation';
    expect(terminals(handoffCursor)).toEqual([done]);
    expect(model.requests()).toHaveLength(1);
    const persisted = rows();
    expect(persisted.slice(0, switched.length)).toEqual(switched);
    const followup = persisted.slice(switched.length);
    expect(followup.filter(({ kind }) => kind === 'user-input')).toMatchObject([
      { clientMessageId, value: { message: { type: 'user-message', content: command } } },
    ]);
    expect(followup.filter(({ kind }) => kind === 'provider-row')).toMatchObject([
      { value: { type: 'assistant-message', content: answer } },
    ]);
    expect(followup.filter(({ kind }) => kind === 'run-ended')).toMatchObject([{ value: { outcome: 'finished' } }]);
    expect(persisted.filter(({ kind }) => kind === 'agent-switch')).toHaveLength(1);
    expect((await client.getChatSnapshot(chatId)).chat).toMatchObject(selected);
  } catch (error) {
    throw new Error(`${stage}: ${error instanceof Error ? error.message : String(error)}; accepted destination model calls=${model.requests().length}`,
      { cause: error });
  }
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

import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { AgentAuthStatus } from '../../../contract/agent-execution.js';
import { LOGIN_INSTANCE_QUERY } from '../../../contract/agent-auth.js';
import type { AgentCatalog } from '../../../contract/agents.js';
import type { ApiProviderCatalogEntry, ApiProviderManagement } from '../../../contract/api-providers.js';
import { parseChatListResponse } from '../../../contract/chat-list.js';
import { parseExecutors } from '../../../contract/executors.js';
import { CATALOG_INSTANCE_HEADER, LOGIN_AGENT_QUERY, type ModelCatalogResponse } from '../../../contract/model-catalog.js';
import type { RemoteSettingsSnapshot } from '../../../contract/settings.js';
import type { ChatProcessingSnapshotResult } from '../../../contract/ws-events.js';
import { withTimeout } from '../../support/deferred.js';
import { GarconApiError, type DirectStartInput } from '../../support/garcon-client.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { INTEGRATION_OPENAI_API_KEY } from '../../support/openai-test-contract.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';

// Controller authority inventory (API paths relative to /api/v1).
// Workspace-wide: /executors and executors-changed; /chats, /chats/details registry facts,
// /chats/{snapshot,messages,rows,combined-messages,export,handoff-artifact,turn-receipt},
// /chats/search{,/status,/navigate,/rebuild}; chat-subscribe, ws-pong, reconnect-state,
// chat list and processing events. /chats/queue and queue edits don't need an executor
// unless they dispatch admitted work. Provider profile management/list and app settings
// are workspace state, even when they contain executor-qualified assignments or selections.
// Explicit executor or resource owner: /agents{,/auth,/readiness,/auth/login,/auth/login/complete},
// /models (full, selected, confirmation), /agents/cli-updates, /usage, /commands,
// /api-provider-assignments mutations, /api-providers/{test,models}, and reverse
// credentials.resolve (receiver-bound). /chats/{start,validate-start,lookup-native-session,
// run,stop,interrupt-and-send,steer,permissions/decision,compact,clear,fork,fork-run,
// handoff-run,agent-handoff,execution-settings,model,project-path}, queue dispatch/steer,
// DELETE /chats, chat-reload, and scheduled starts/continues use the named or captured target.
// /chats/details transcriptSource uses the captured chat owner's integration, not a query target.
// Delegated agent start uses its explicit executor or the parent's executor for strict catalog
// selection and child admission; unlike an unqualified fresh start, it does not default to Local.
// /projects/resolve, /preambles/selection-preview, /tickets/project-default,
// /files/{tree,browse,directories,list,identity,
// revision,content,text}, all /git repository operations, /gh/{status,pull-requests,pull-request},
// repository-bound pull request review actions and /terminals (HTTP and socket) use their
// owning executor. Generation's executor is independent of the repository and chat owners:
// /app/generation/{effective,test}, /chats/title/generate, background titles, /prompts/refine,
// /git/generate-{name,commit-message}, and one-shot carryover compaction use the saved or
// explicitly selected model target.
// Intentionally Local-only: generation Auto of each family, and unqualified catalog,
// native-session, new chat, project, Files, Git/GH, CLI status, usage and terminal selectors
// where omission is supported. A stored/chat-bound owner is not an omitted selector.

const ABSENT = '22222222-2222-4222-8222-222222222222';
const WORKER_INPUT = 'Standalone capability worker input';
const WORKER_ANSWER = 'Standalone capability worker answer';
const WORKER_TITLE = 'Standalone Capability Title';
const LOCAL_MODEL = 'standalone-capability-local-model';
const LOCAL_INPUT = 'Combined capability Local input';
const UNAVAILABLE = { status: 503, body: { errorCode: 'EXECUTOR_UNAVAILABLE' } };

const lanes = [
  { composition: 'standalone', executionBackend: 'remote-controller-dials' },
  { composition: 'standalone', executionBackend: 'remote-executor-dials' },
  { composition: 'combined', executionBackend: 'remote-executor-dials' },
] as const;

const catalogReads = [
  ['agents', '/agents'],
  ['models', '/models'],
  ['selected model', '/models', 'agent'],
  ['auth map', '/agents/auth'],
  ['selected auth', '/agents/auth', 'agent'],
  ['readiness', '/agents/readiness'],
] as const;

function api(path: string, query: Record<string, string> = {}): string {
  const params = new URLSearchParams(query);
  return `/api/v1${path}${params.size === 0 ? '' : `?${params}`}`;
}

function binary(variable: string): string {
  const path = process.env[variable];
  if (!path) throw new Error(`${variable} is required for the standalone capability matrix`);
  return resolve(path);
}

for (const { composition, executionBackend } of lanes) {
  test(`preserves executor authority while a worker turn is held (${composition}, ${executionBackend})`, async () => {
    expect([process.env.GARCON_TEST_CONTROLLER, process.env.GARCON_TEST_WORKER]).toEqual(['rust', 'rust']);
    const priorController = process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
    const combined = binary('GARCON_TEST_RUST_CONTROLLER_BINARY');
    const standalone = binary('GARCON_TEST_RUST_STANDALONE_CONTROLLER_BINARY');
    const worker = binary('GARCON_TEST_RUST_EXECUTOR_BINARY');
    // garcon-controller serves both compositions; only GARCON_LOCAL_EXECUTOR differs.
    expect(new Set([combined, worker]).size).toBe(2);
    expect(new Set([standalone, worker]).size).toBe(2);
    const selectedController = composition === 'standalone' ? standalone : combined;
    const executorEnvironment: Record<string, string> = {};
    process.env.GARCON_TEST_RUST_CONTROLLER_BINARY = selectedController;
    try {
      await withIntegrationFixture('standalone-remote-capabilities', async (fixture) => {
        await assertHeldCapabilityChain(fixture, composition);
      }, {
        executionBackend, projectRoots: 'separate', executorEnvironment,
        // The standalone controller serves without Local (ADR-030).
        controllerEnvironment: composition === 'standalone' ? { GARCON_LOCAL_EXECUTOR: 'false' } : {},
        async prepareWorkspace({ home }) {
          // Direct endpoints support explicit generation, but have no native Auto model.
          const cli = fileURLToPath(new URL('../../support/fake-claude-cli.ts', import.meta.url));
          const launcher = join(home, 'claude');
          await writeFile(launcher, `#!/bin/sh\nexec ${JSON.stringify(process.execPath)} ${JSON.stringify(cli)} "$@"\n`, { mode: 0o700 });
          executorEnvironment.CLAUDE_BINARY = launcher;
        },
        prepareRemoteController: async ({ home }) => ({ CLAUDE_BINARY: join(home, 'missing-claude') }),
      });
    } finally {
      if (priorController === undefined) delete process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
      else process.env.GARCON_TEST_RUST_CONTROLLER_BINARY = priorController;
    }
  }, 45_000);
}

async function assertHeldCapabilityChain(fixture: IntegrationFixture, composition: 'standalone' | 'combined') {
  const { client, fakeProviders } = fixture;
  const executorId = client.executorId;
  const workerAgent = fixture.directAgents.openAi;
  const executors = parseExecutors((await client.get<{ executors: unknown }>(api('/executors'))).executors);
  if (!executors) throw new Error('Invalid executor inventory');
  expect(executors.map(({ id }) => id).sort()).toEqual(['local', executorId].sort());
  const local = executors.find(({ id }) => id === 'local');
  const worker = executors.find(({ id }) => id === executorId);
  const workerInstance = worker?.instanceId;
  expect(executorId).not.toBe(ABSENT);
  expect(worker?.availability).toBe('ready');
  if (!workerInstance) throw new Error('No instance ID for the ready worker');

  let localChat: Awaited<ReturnType<typeof createLocalWitness>> | undefined;
  if (composition === 'combined') {
    expect(local?.availability).toBe('ready');
    localChat = await createLocalWitness(fixture);
  } else {
    expect(local).toMatchObject({
      id: 'local', availability: 'offline',
      lastError: { code: 'UNAVAILABLE', message: 'Local executor is unavailable' },
    });
    expect(local?.instanceId ?? null).toBeNull();
    expect(local?.projectBasePath ?? null).toBeNull();
    expect(local?.executorServices).toEqual({ files: false, git: false, gh: false, terminals: false, directoryCreation: false });
  }

  const chatId = fixture.newChatId();
  const cursor = client.markEvents();
  const held = fakeProviders.openAi.holdNext({ lastUserText: WORKER_INPUT });
  let turnId: string;
  try {
    const accepted = await client.startDirectChat({
      chatId, executorId, agent: workerAgent, content: WORKER_INPUT, projectPath: fixture.executionDirs.project,
    });
    expect(accepted.chatId).toBe(chatId);
    turnId = accepted.turnId;
    const request = await withTimeout(held.received, 10_000, () => 'Worker model never received its known input');
    expect(request.body.model).toBe(workerAgent.provider.model);
    expect(request.body.messages).toEqual([{ role: 'user', content: WORKER_INPUT }]);
    const running = await client.waitForProcessing(chatId, true, { afterIndex: cursor });
    expect(running.phase).toBe('running');

    await assertPublicCatalogs(fixture, chatId, workerInstance, localChat?.provider);
    await assertProjectReads(fixture, localChat !== undefined);
    const binding = await waitForPersistedNativeSession({ directories: fixture.dirs, chatId, agentId: workerAgent.agentId });
    const nativeSessionId = binding.agentSessionId;
    if (!nativeSessionId) throw new Error('Worker did not persist a native session');
    const lookup = (target: string, id: string) => client.post(api('/chats/lookup-native-session'), {
      executorId: target, nativeSessionId: id,
    });
    expect(await lookup(executorId, nativeSessionId)).toEqual({ chatId });
    for (const target of ['local', ABSENT]) {
      expect(await rejectionOf(lookup(target, nativeSessionId))).toMatchObject({
        status: 404, body: { errorCode: 'NATIVE_SESSION_NOT_FOUND' },
      });
    }
    if (localChat) {
      expect(localChat.nativeSessionId).not.toBe(nativeSessionId);
      expect(await lookup('local', localChat.nativeSessionId)).toEqual({ chatId: localChat.chatId });
      const wrongScope = await lookup(executorId, localChat.nativeSessionId).then(
        body => ({ status: 200, body }),
        (error: unknown) => {
          if (!(error instanceof GarconApiError)) throw error;
          return { status: error.status, body: error.body };
        },
      );
      expect(wrongScope, 'Remote lookup must not return the known Local chat').toMatchObject({
        status: 404, body: { errorCode: 'NATIVE_SESSION_NOT_FOUND' },
      });
    }

    const refusedChat = fixture.newChatId();
    const beforeRefusal = fakeProviders.openAi.requests().length;
    expect(await rejectionOf(client.startDirectChat({
      chatId: refusedChat, executorId: ABSENT, agent: workerAgent, content: 'Refused executor input',
      projectPath: fixture.executionDirs.project,
    }))).toMatchObject(UNAVAILABLE);
    expect(fakeProviders.openAi.requests()).toHaveLength(beforeRefusal);
    await assertProcessingProjections(fixture, chatId, true, localChat?.chatId);
    expect(await rejectionOf(client.getChatSnapshot(refusedChat))).toMatchObject({
      status: 404, body: { errorCode: 'SESSION_NOT_FOUND' },
    });
  } finally {
    held.releaseText(WORKER_ANSWER);
  }

  expect(await client.waitForTurnTerminal(chatId, turnId, { afterIndex: cursor })).toMatchObject({
    type: 'agent-run-finished', chatId, turnId,
  });
  const idle = await client.waitForProcessing(chatId, false, { afterIndex: cursor });
  expect(idle.phase).toBeNull();
  await assertProcessingProjections(fixture, chatId, false, localChat?.chatId);
  await assertExplicitGeneration(fixture, chatId);
  expect(fakeProviders.openAi.requests().map(({ body }) => body.model)).toEqual([
    ...(localChat ? [LOCAL_MODEL] : []), workerAgent.provider.model, workerAgent.provider.model,
  ]);
}

async function createLocalWitness(fixture: IntegrationFixture) {
  const { client } = fixture;
  const provider = await client.post<ApiProviderCatalogEntry>(api('/api-providers', { executorId: 'local' }), {
    templateId: 'custom', label: 'Local capability endpoint', endpoint: {
      protocol: 'openai-compatible', baseUrl: `${fixture.fakeProviders.openAi.baseUrl}/v1`,
      apiKey: INTEGRATION_OPENAI_API_KEY, capabilities: { chatCompletions: true, responses: false },
      defaultModel: LOCAL_MODEL, models: [{ value: LOCAL_MODEL, label: 'Local capability model' }],
      supportsImages: false,
    },
  });
  const endpoint = provider.endpoints[0];
  if (!endpoint) throw new Error('Missing the Local witness endpoint');
  const agent: DirectStartInput['agent'] = {
    ...fixture.directAgents.openAi,
    provider: { protocol: 'openai-compatible', model: LOCAL_MODEL, providerId: provider.id, endpointId: endpoint.id },
  };
  const chatId = fixture.newChatId();
  const cursor = client.markEvents();
  const turn = await client.startDirectChat({
    chatId, executorId: 'local', projectPath: fixture.dirs.project, agent, content: LOCAL_INPUT,
  });
  expect(await client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex: cursor })).toMatchObject({
    type: 'agent-run-finished', chatId,
  });
  const binding = await waitForPersistedNativeSession({ directories: fixture.dirs, chatId, agentId: agent.agentId });
  if (!binding.agentSessionId) throw new Error('Local witness has no native session');
  return { chatId, nativeSessionId: binding.agentSessionId, provider };
}

async function assertPublicCatalogs(
  fixture: IntegrationFixture, chatId: string, workerInstance: string, localProvider?: ApiProviderCatalogEntry,
) {
  const { client } = fixture;
  const { agentId, provider } = fixture.directAgents.openAi;
  const target = { executorId: client.executorId };
  const agentQuery = { ...target, agent: agentId };
  const assertCatalog = (catalog: AgentCatalog, expectedProvider: string, excludedProvider?: string) => {
    expect(catalog.agents.find(({ id }) => id === agentId)).toMatchObject({
      id: agentId, acceptsApiProviderEndpoints: true, supportedProtocols: ['openai-compatible'],
    });
    expect(catalog.apiProviders.map(({ id }) => id)).toContain(expectedProvider);
    if (excludedProvider) expect(catalog.apiProviders.map(({ id }) => id)).not.toContain(excludedProvider);
  };
  const agents = await client.get<AgentCatalog>(api('/agents', target));
  assertCatalog(agents, provider.providerId, localProvider?.id);
  const full = await client.fetch(api('/models', target));
  expect(full.status).toBe(200);
  const { catalog } = await full.json() as ModelCatalogResponse;
  expect(catalog.agents.find(({ id }) => id === agentId)?.models.map(model => model.rawModel)).toContain(provider.model);
  assertCatalog(catalog, provider.providerId, localProvider?.id);
  expect(full.headers.get(CATALOG_INSTANCE_HEADER)).toBe(workerInstance);
  const selected = await client.get<ModelCatalogResponse>(api('/models', agentQuery));
  expect(selected.catalog.agents.map(({ id }) => id)).toEqual([agentId]);
  expect(selected.catalog.agents[0]?.models).toContainEqual(expect.objectContaining({
    apiProviderId: provider.providerId, endpointId: provider.endpointId, rawModel: provider.model,
  }));
  assertCatalog(selected.catalog, provider.providerId, localProvider?.id);
  const confirmation = await client.get<ModelCatalogResponse>(api('/models', {
    ...target, [LOGIN_INSTANCE_QUERY]: workerInstance, [LOGIN_AGENT_QUERY]: agentId,
  }));
  assertCatalog(confirmation.catalog, provider.providerId, localProvider?.id);
  const auth = await client.get<Record<string, AgentAuthStatus>>(api('/agents/auth', target));
  expect(auth[agentId]).toMatchObject({ label: expect.any(String), authenticated: false });
  expect(auth.claude).toMatchObject({ authenticated: true });
  expect(agents.agents.find(({ id }) => id === 'claude')?.generation).toEqual({ priority: 10, model: 'haiku' });
  expect(await client.get(api('/agents/auth', agentQuery))).toEqual({ [agentId]: auth[agentId] });
  const readiness = await client.get(api('/agents/readiness', target));
  expect(readiness).toMatchObject({ [agentId]: { ready: true, nativeReady: false, endpointReady: true } });
  const management = await client.get<ApiProviderManagement>(api('/api-providers'));
  expect(management.assignments.assignments[client.executorId]).toContain(provider.providerId);
  expect(management.assignments.assignments.local ?? []).not.toContain(provider.providerId);
  for (const [name, route, needsAgent] of catalogReads) {
    const query: Record<string, string> = needsAgent ? { agent: agentId } : {};
    expect(await rejectionOf(client.get(api(route, { ...query, executorId: ABSENT }))), name).toMatchObject(UNAVAILABLE);
    if (!localProvider) expect(await rejectionOf(client.get(api(route, query))), name).toMatchObject(UNAVAILABLE);
  }

  if (localProvider) {
    expect(management.assignments.assignments.local).toContain(localProvider.id);
    const localAuth = await client.get(api('/agents/auth', { agent: 'claude' }));
    expect(localAuth).toMatchObject({ claude: { authenticated: false } });
    const local = await client.get<ModelCatalogResponse>(api('/models', { agent: agentId }));
    assertCatalog(local.catalog, localProvider.id, provider.providerId);
    expect(local.catalog.agents[0]?.models).toContainEqual(expect.objectContaining({
      apiProviderId: localProvider.id, rawModel: LOCAL_MODEL,
    }));
  } else {
    const settings = await client.get<RemoteSettingsSnapshot>(api('/app/settings'));
    expect(settings.uiEffective.chatTitle).toMatchObject({ executorId: 'local', model: '', agentId: '' });
    const count = fixture.fakeProviders.openAi.requests().length;
    expect(await rejectionOf(client.generateChatTitle({ chatId, message: WORKER_INPUT }))).toMatchObject({
      status: 409, body: { errorCode: 'TITLE_GENERATION_UNAVAILABLE' },
    });
    expect(fixture.fakeProviders.openAi.requests()).toHaveLength(count);
  }
}

async function assertExplicitGeneration(fixture: IntegrationFixture, chatId: string) {
  const { client } = fixture;
  const { agentId, provider } = fixture.directAgents.openAi;
  const selection = {
    enabled: false, executorId: client.executorId, agentId, model: provider.model,
    apiProviderId: provider.providerId, modelEndpointId: provider.endpointId, modelProtocol: provider.protocol,
  };
  const { settings } = await client.updateSettings({ ui: { chatTitle: selection } });
  expect(settings.uiEffective.chatTitle).toMatchObject(selection);
  const held = fixture.fakeProviders.openAi.holdNext({});
  const title = client.generateChatTitle({ chatId, message: WORKER_INPUT });
  try {
    const request = await Promise.race([
      withTimeout(held.received, 10_000, () => 'Explicit remote title did not reach its model'),
      title.then(() => { throw new Error('Title returned without the held worker model request'); }),
    ]);
    expect(request.body.model).toBe(provider.model);
    expect(request.lastUserText).toContain(WORKER_INPUT);
  } finally {
    held.releaseText(WORKER_TITLE);
  }
  expect(await title).toEqual({ success: true, chatId, title: WORKER_TITLE });
  expect((await client.getChatSnapshot(chatId, 0)).chat.title).toBe(WORKER_TITLE);

  const offline = await client.post<{ id: string }>(api('/executors'), {
    label: 'Offline title generator', direction: 'executor-connects',
  });
  await client.updateSettings({ ui: { chatTitle: { ...selection, executorId: offline.id } } });
  const count = fixture.fakeProviders.openAi.requests().length;
  expect(await rejectionOf(client.generateChatTitle({ chatId, message: WORKER_INPUT }))).toMatchObject({
    status: 502, body: { errorCode: 'TITLE_GENERATION_FAILED' },
  });
  expect(fixture.fakeProviders.openAi.requests()).toHaveLength(count);
  expect((await client.getChatSnapshot(chatId, 0)).chat.title).toBe(WORKER_TITLE);
}

async function assertProjectReads(fixture: IntegrationFixture, hasLocal: boolean) {
  const { client } = fixture;
  const projectPath = fixture.executionDirs.project;
  const executorId = client.executorId;
  const path = 'capability.txt';
  const workerText = 'Worker capability marker';
  const localText = 'Local capability marker';
  await writeFile(join(projectPath, path), workerText);
  await writeFile(join(fixture.dirs.project, path), localText);
  expect(await client.get(api('/chats/validate-start', { executorId, path: projectPath }))).toMatchObject({ valid: true });
  expect(await client.get(api('/projects/resolve', { executorId, projectPath }))).toMatchObject({
    resolution: { kind: 'available', effectiveProjectKey: projectPath },
  });
  expect(await client.get(api('/files/text', { executorId, projectPath, path }))).toMatchObject({ content: workerText });
  expect(await rejectionOf(client.get(api('/projects/resolve', { executorId: ABSENT, projectPath })))).toMatchObject(UNAVAILABLE);
  expect(await rejectionOf(client.get(api('/files/text', { executorId: ABSENT, projectPath, path })))).toMatchObject(UNAVAILABLE);
  const local = api('/files/text', { projectPath: fixture.dirs.project, path });
  if (hasLocal) expect(await client.get(local)).toMatchObject({ content: localText });
  else expect(await rejectionOf(client.get(local))).toMatchObject(UNAVAILABLE);
}

async function assertProcessingProjections(fixture: IntegrationFixture, chatId: string, active: boolean, localChatId?: string) {
  const { client } = fixture;
  const phase = active ? 'running' : null;
  const { sessions } = parseChatListResponse(await client.listChats());
  expect(sessions.map(({ id }) => id).sort()).toEqual([chatId, ...(localChatId ? [localChatId] : [])].sort());
  expect(sessions.find(({ id }) => id === chatId)).toMatchObject({
    executorId: client.executorId, isProcessing: active, processingPhase: phase,
  });
  const snapshot = await client.getChatSnapshot(chatId, 10);
  expect(snapshot).toMatchObject({ chat: { id: chatId, executorId: client.executorId }, processingPhase: phase });
  if (snapshot.transcript.availability !== 'available') throw new Error('Worker transcript is not readable');
  const assistantTexts = snapshot.transcript.messages.flatMap(({ message }) =>
    message.type === 'assistant-message' ? [message.content] : []);
  expect(assistantTexts).toEqual(active ? [] : [WORKER_ANSWER]);
  const processing: ChatProcessingSnapshotResult = {
    outcome: 'snapshot', chats: phase === null ? [] : [{ chatId, phase }],
  };
  const pong = await client.ping();
  expect(pong.processing).toEqual(processing);
  const reconnect = await client.reconnectState([chatId]);
  expect(reconnect.serverInstanceId).toBe(pong.serverInstanceId);
  expect(reconnect.processing).toEqual(processing);
  expect(reconnect.controlResults).toEqual([{ chatId, outcome: 'snapshot', control: snapshot.control }]);
}

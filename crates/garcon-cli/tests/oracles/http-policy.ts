import { createHmac } from 'node:crypto';
import { chmod, mkdir, mkdtemp, readFile, readdir, realpath, rename, rm, stat, symlink, utimes, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { createServer } from 'node:http';
import { createServer as createLocalServer, type Socket } from 'node:net';
import { join } from 'node:path';
import { cliRuntimeFile } from '../../../../contract/cli-runtime-paths.ts';
import { runtimeProofPayload } from '../../../../contract/server-runtime.ts';
import { GarconClient, GarconHttpError, GarconTransportError } from '../../../../legacy/cli/garcon-client.ts';
import { newChatDefinition, scheduleDefinition, scheduleId, schedulePrompt, scheduleSnapshot } from '../../../../legacy/cli/__tests__/schedule-fixtures.ts';
import catalog from '../fixtures/catalog-query.json';
import chatCatalog from '../fixtures/chat-catalog.json';
import { searchCatalog, searchFixture } from './search-fixtures.ts';
import { statusFixture } from './status-fixtures.ts';
import { startPolicyIpc, type PolicyWireRequest } from './ipc-policy-transport.ts';

const rustBinary = process.argv[2];
const rustHarness = process.argv[3];
const fullReference = Boolean(rustBinary) || process.env.GARCON_POLICY_ORIGINAL_ONLY === '1';
const root = await mkdtemp(join(await realpath(tmpdir()), 'gcp-'));
const instanceId = 'synthetic-controller';
const capability = `garcon_local_${'a'.repeat(43)}`;
const startedAt = '2026-01-01T00:00:00.000Z';
const descriptorPath = cliRuntimeFile(root, 'controller');
const replacementInstance = 'synthetic-replacement';
const gatewayRoot = join(root, 'gateway');
const gatewayInstanceId = 'synthetic-executor-gateway';
const executorId = '11111111-1111-4111-8111-111111111111';
const reservedExecutorId = "synthetic /%?#[]!'()*~\u00e9";
const chatId = '1785337200123456';
const turnId = 'turn-1';
const ticketStore = '22222222-2222-4222-8222-222222222222';
const ticketRequest = '11111111-1111-4111-8111-111111111111';
const ticketVersion = { storeId: ticketStore, collectionRevision: 1 };
const ticket = { id: 'G-1', number: 1, revision: 1, title: 'Synthetic task', description: 'Synthetic body',
  project: 'Release', status: 'open', resolution: null, priority: 2, labels: [], assignee: null, parentId: null,
  createdAt: startedAt, updatedAt: startedAt, createdBy: { kind: 'user', username: 'local', principalMode: 'local', declaredChatId: null } };
const document = 'Synthetic transcript.\n\n';
const documentTarget = join(root, 'artifact.txt');
const credentialTarget = join(root, 'connection.txt');
const unsafeTitle = 'Synthetic\x1b[2J\x07\u009b\u202e\u2066';
const tagOutcomes = {
  'consult-tags-applied': { status: 'applied', addedTags: ['follow-up'] },
  'consult-tags-not-applied': { status: 'not-applied', errorCode: 'CHAT_TAG_SAVE_FAILED', retryable: true },
  'consult-tags-unknown': { status: 'unknown', errorCode: 'CHAT_TAG_SAVE_UNKNOWN', recoveryRequired: true },
} as const;
const messages = [
  { ordinal: 1, message: { type: 'user-message', timestamp: startedAt, content: 'Synthetic request' } },
  { ordinal: 2, message: { type: 'thinking', timestamp: startedAt, content: 'Synthetic reasoning' } },
  { ordinal: 3, message: { type: 'assistant-message', timestamp: startedAt, content: 'Synthetic response' } },
];
const toolMessages = [...messages, { ordinal: 4, message: {
  type: 'bash-tool-use', timestamp: startedAt, toolId: 'tool-1', command: 'printf synthetic',
} }, { ordinal: 5, message: {
  type: 'tool-result', timestamp: startedAt, toolId: 'tool-1', content: { text: 'Synthetic result' }, isError: false,
} }];
const paginatedMessages = Array.from({ length: 405 }, (_, index) => ({
  ordinal: index + 1,
  message: { type: [1, 201, 405].includes(index + 1) ? 'assistant-message' : 'thinking',
    timestamp: startedAt, content: `Synthetic message ${index + 1}` },
}));
const sparseMessages = [
  messages[0]!,
  { ordinal: 350, message: { type: 'assistant-message', timestamp: startedAt, content: 'Synthetic next visible row' } },
  { ordinal: 400, message: { type: 'thinking', timestamp: startedAt, content: 'Synthetic latest hidden row' } },
];
const connection = { connectionUrl: `wss://synthetic.invalid/executor#secret=${'A'.repeat(43)}`, noTls: false, allowUnverifiedTls: false };
const settings = {
  version: 2, ui: {}, uiEffective: {}, paths: { pinnedProjectPaths: [], browseStartPath: '', recentProjectPaths: [] },
  pinnedChatIds: [], recentAgentSettings: [], projectBasePath: '/synthetic',
  executionDefaults: { global: { permissionMode: 'default', thinkingMode: 'none', agentSettingsById: {} }, byAgent: {} },
  telegram: { botTokenAvailable: false, botUsername: null, botFirstName: null, recipientUsername: null,
    recipientDisplayName: null, recipientLinked: false, pendingLink: false, linkUrl: null },
};
const searchStatus = { version: 1, phase: 'ready', chats: { total: 2, indexed: 1, pending: 1, failed: 0, unindexed: 0 },
  queuedJobs: 1, resync: { completedChats: 1, totalChats: 2 }, backlogRows: 3, activeChat: null, lastErrorCode: null, updatedAt: startedAt,
  queryStats: { served: 2, timedOut: 0, rejectedBusy: 0, p50Ms: 10, p95Ms: 20, maxMs: 20,
    admissionP50Ms: 1, admissionP95Ms: 2, admissionMaxMs: 2, totalP50Ms: 11, totalP95Ms: 22, totalMaxMs: 22 } };
const executor = { id: executorId, label: 'Synthetic', enabled: true, kind: 'remote', direction: 'executor-connects',
  allowExecutorManagement: false, allowControllerCli: false, instanceId: 'synthetic-worker', availability: 'ready',
  bulk: { availability: 'ready', lastError: null }, projectBasePath: null, lastError: null,
  executorServices: { files: true, git: false, gh: false, terminals: true, directoryCreation: false } };

let mode = 'proxy';
type TargetRequest = {
  path: string; query: string; bearer: string | null; instance: string | null; method: string; body: string;
};
let targetRequests: TargetRequest[] = [];
let redirected = 0;
let proxyRequests = 0;
let descriptorListenerRequests = 0;
let submission: { chatId: string; clientRequestId: string } | undefined;
let submittedBody: string | undefined;
let submissionCount = 0;
let controlRouteTimes: number[] = [];
let brokenMutations: string[] = [];
const nativeEndpoints: Awaited<ReturnType<typeof startPolicyIpc>>[] = [];
let servingControllerId = instanceId;
const restartTargets: Partial<Record<string, { method: string; path: string }>> = {
  'gateway-restarted': { method: 'GET', path: '/api/v1/chats/turn-receipt' },
  'wait-restarted': { method: 'GET', path: '/api/v1/chats/turn-receipt' },
  'consult-restarted': { method: 'POST', path: '/api/v1/chats/run' },
  'control-stop-replaced': { method: 'POST', path: '/api/v1/chats/stop' },
};
type FenceObservation = { wire: PolicyWireRequest; expected: string | null; serving: string };
let admittedFences: FenceObservation[] = [];
let refusedFences: FenceObservation[] = [];
let hold: { path: string; method: string; entered: () => void; wait: Promise<void> } | undefined;
const proxy = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch() {
  proxyRequests++;
  return new Response('Synthetic proxy', { status: 502 });
} });
const endpoint = Bun.serve({
  hostname: '127.0.0.1', port: 0, fetch: request => handlePolicyRequest(request),
});
async function handlePolicyRequest(request: Request, ipc?: { role: 'controller' | 'executor'; generation: string }) {
  if (!ipc) descriptorListenerRequests++;
  const url = new URL(request.url);
  const body = await request.text();
  targetRequests.push({ path: url.pathname, query: url.pathname.endsWith('/runtime') ? '' : url.search,
    bearer: request.headers.get('authorization'), instance: request.headers.get('x-garcon-server-instance'),
    method: request.method, body });
  if (mode === 'control-exhausted' && ['/api/v1/chats/run', '/api/v1/chats/steer'].includes(url.pathname)) {
    controlRouteTimes.push(performance.now());
  }
  if (hold && url.pathname === hold.path && request.method === hold.method) {
    hold.entered();
    await hold.wait;
    return new Response(null, { status: 503 });
  }
  if (mode.startsWith('one-shot-') && request.method !== 'GET') {
    if (mode.endsWith('invalid-json')) return new Response('invalid JSON');
    if (mode.endsWith('invalid-result')) return Response.json({ unexpected: true });
    if (mode.endsWith('proxy-failure')) return new Response('Synthetic intermediary failure', { status: 502 });
    if (mode.endsWith('internal-error')) return Response.json({ error: 'Synthetic failure', errorCode: 'INTERNAL_ERROR' }, { status: 500 });
    if (mode.endsWith('validation')) return Response.json({ error: 'Synthetic rejection', errorCode: 'VALIDATION_FAILED' }, { status: 400 });
    if (mode.endsWith('denied')) return Response.json({ error: 'Synthetic rejection', errorCode: 'CLI_ACCESS_DENIED' }, { status: 403 });
    if (mode.endsWith('changed')) return Response.json({ error: 'Synthetic rejection', errorCode: 'CLI_CONTROLLER_CHANGED' }, { status: 409 });
    if (mode.endsWith('busy')) return Response.json({ error: 'Synthetic rejection', errorCode: 'CLI_SERVICE_BUSY' }, { status: 503 });
    if (mode.endsWith('unavailable')) return Response.json({ error: 'Synthetic rejection', errorCode: 'CLI_CONTROLLER_UNAVAILABLE' }, { status: 503 });
    throw new Error(`Unknown one-shot response: ${mode}`);
  }
  switch (url.pathname) {
    case '/api/v1/runtime': {
      const challenge = url.searchParams.get('challenge') ?? '';
      const replaced = (mode === 'wait-restarted' && targetRequests.some((entry) => (entry as { path: string }).path === '/api/v1/chats/turn-receipt'))
        || (['consult-restarted', 'control-stop-replaced'].includes(mode) && submissionCount > 0);
      const executorGateway = mode.startsWith('gateway-') || mode.startsWith('selection-executor') || mode === 'search-role-tool';
      const endpointId = executorGateway ? gatewayInstanceId : instanceId;
      if (mode === 'selection-executor-timeout') {
        if (!ipc) endpoint.timeout(request, 7);
        await Bun.sleep(6_000);
        return new Response(null, { status: 503 });
      }
      if (mode === 'selection-replaced-during-proof') {
        const original = JSON.parse(await readFile(descriptorPath, 'utf8'));
        const rotated = `garcon_local_${'b'.repeat(43)}`;
        await writeFile(descriptorPath, JSON.stringify({ ...original, instanceId: replacementInstance, localCapability: rotated }));
        return Response.json({ schemaVersion: 1, instanceId: replacementInstance, proof: createHmac('sha256', rotated)
          .update(runtimeProofPayload(replacementInstance, challenge)).digest('base64url') });
      }
      if (mode === 'selection-executor-busy') return new Response('', { status: 503 });
      return Response.json({ schemaVersion: 1, instanceId: endpointId, proof: createHmac('sha256', capability)
        .update(runtimeProofPayload(endpointId, mode === 'stale-proof' || mode === 'selection-executor-proof' || replaced ? 'stale' : challenge)).digest('base64url') });
    }
    case '/api/v1/cli/context':
      if (mode === 'gateway-denied') return Response.json({ error: 'Synthetic access denied' }, { status: 403 });
      if (mode === 'selection-executor-context' && (!ipc || ipc.role === 'executor')) return new Response('', { status: 503 });
      const changed = mode === 'gateway-restarted' && targetRequests.some((entry) => (entry as { path: string }).path === '/api/v1/chats/turn-receipt');
      return Response.json({ serverInstanceId: ipc ? servingControllerId : changed ? 'synthetic-replacement' : instanceId,
        defaultExecutorId: (ipc ? ipc.role === 'executor'
          : mode.startsWith('gateway-') || mode.startsWith('selection-executor') || mode === 'search-role-tool')
          ? executorId : 'local', workspaceName: 'synthetic',
        ...(ipc && { role: ipc.role, endpointGeneration: ipc.generation }) });
    case '/api/v1/models':
      if (mode === 'consult-held-catalog' && (url.searchParams.get('executorId') !== executorId || url.searchParams.get('agent') !== 'codex')) {
        return Response.json({ error: 'Expected the captured executor and agent' }, { status: 400 });
      }
      if (mode === 'consult-handoff') return Response.json({ catalog: { ...catalog.catalog,
        agents: [...catalog.catalog.agents, { ...catalog.catalog.agents[0], id: 'synthetic-agent',
          defaultSettings: { ownerId: 'synthetic-agent', schemaVersion: 1, values: {} } }] } });
      if (mode.startsWith('consult-')) return Response.json(catalog);
      if (mode === 'redirect') return new Response(null, { status: 302, headers: { Location: '/unexpected' } });
      if (mode === 'redirect-without-location') return new Response(null, { status: 302 });
      if (mode === 'controller-changed') return Response.json({ error: 'Synthetic controller changed', errorCode: 'CLI_CONTROLLER_CHANGED' }, { status: 409 });
      if (mode === 'outcome-unknown') return Response.json({ error: 'Synthetic outcome is unknown', errorCode: 'CLI_OUTCOME_UNKNOWN' }, { status: 503 });
      if (mode.startsWith('list-')) {
        const result = structuredClone(catalog);
        const [agent] = result.catalog.agents;
        const [provider] = result.catalog.apiProviders;
        if (mode.startsWith('list-no-execution-policy')) Reflect.deleteProperty(agent!, 'executionPolicy');
        if (mode.startsWith('list-selection-label')) Object.assign(agent!, {
          selectionLabel: 'Runtime', executionPolicy: 'literal', acceptsApiProviderEndpoints: false,
          supportedProtocols: [], defaultModel: 'variant', models: [{ value: 'variant', label: 'Variant', isLocal: true }],
        });
        if (mode.startsWith('list-duplicate-provider') || mode.startsWith('list-provider-order')) {
          result.catalog.apiProviders.push({ ...provider!, id: 'duplicate-provider', endpoints: [] });
        }
        if (mode.startsWith('list-provider-order')) agent!.acceptsApiProviderEndpoints = false;
        if (mode.startsWith('list-provider-incompatible')) {
          result.catalog.apiProviders.push({ ...provider!, id: 'incompatible', label: 'Incompatible',
            endpoints: provider!.endpoints.filter((endpoint) => endpoint.id === 'west') });
        }
        return Response.json(result);
      }
      return Response.json({ catalog: { agents: [], apiProviders: [] } });
    case '/api/v1/preambles':
      return Response.json({ revision: mode === 'list-preambles-malformed' ? -1 : 1, preambles: mode === 'list-preambles' ? [{
        id: '3502b645-222b-49d2-ac39-1c91f9fb1174', enabled: true, title: 'Synthetic guidance', content: 'Synthetic guidance content',
        scope: { type: 'global' }, agentIds: [], tagFilter: { mode: 'all', tags: [] }, createdAt: startedAt, updatedAt: startedAt,
      }] : [] });
    case '/api/v1/app/settings':
      if (request.method === 'PUT') {
        const { features } = JSON.parse(body);
        return Response.json({ success: true, settings: { ...settings, features: mode === 'search-bad-enable' ? undefined : features } });
      }
      return Response.json(settings);
    case '/api/v1/chats':
      return Response.json(mode === 'chats-malformed' ? { ...chatCatalog, total: chatCatalog.total + 1 } : searchCatalog(mode, chatCatalog));
    case '/api/v1/chats/search': {
      if (mode === 'search-disabled') return Response.json({ error: 'Synthetic disabled', errorCode: 'TRANSCRIPT_SEARCH_DISABLED' }, { status: 409 });
      if (mode === 'search-timeout') return Response.json({ error: 'Synthetic timeout', errorCode: 'SEARCH_TIMEOUT' }, { status: 503 });
      if (mode === 'search-unavailable') return Response.json({ error: 'Synthetic unavailable', errorCode: 'SEARCH_INDEX_UNAVAILABLE', retryable: true }, { status: 503 });
      if (mode === 'search-validation') return Response.json({ error: 'Synthetic validation', errorCode: 'VALIDATION_FAILED' }, { status: 400 });
      const { query, offset, limit, snippetLimit } = JSON.parse(body);
      const outOfRange = mode === 'search-offset';
      return Response.json(searchFixture(mode, { query: mode === 'search-wrong-query' ? 'different' : query, mode: 'page', snippetLimit, results: outOfRange ? [] : [{
        chatId, transcriptViewId: 'synthetic-view', score: 1, matchedMessageCount: 1,
        snippets: [{ ordinal: 2, role: 'assistant', timestamp: startedAt, text: 'Synthetic\n search result' }],
      }], page: { offset: mode === 'search-wrong-offset' ? offset + 1 : offset, limit, total: 1, hasMore: false, nextOffset: null },
        index: { indexedChatCount: 1, pendingChatCount: outOfRange ? 0 : 1, failedChatCount: 0, unindexedChatCount: 0,
          unsupportedChatCount: 0, resultsTruncated: false, failedChats: [], failedChatsOmittedCount: 0 },
        removedStaleResultCount: 0 }));
    }
    case '/api/v1/chats/search/status':
      return Response.json(mode === 'search-bad-status' ? { ...searchStatus, queryStats: {} } : searchStatus);
    case '/api/v1/chats/search/rebuild':
      if (mode === 'search-rebuild-row-busy-code') {
        return Response.json({ error: 'Synthetic capacity', errorCode: 'TRANSCRIPT_WORK_BUSY', retryable: true }, { status: 503 });
      }
      return Response.json({ success: true, status: { ...searchStatus, phase: mode === 'search-bad-rebuild' ? 'nonsense' : 'rebuilding' } });
    case '/api/v1/chats/lookup-native-session':
      if (mode === 'lookup-ambiguous') return Response.json({ error: 'Synthetic ambiguous', errorCode: 'NATIVE_SESSION_AMBIGUOUS' }, { status: 409 });
      if (mode === 'lookup-unsupported') return Response.json({ error: 'Synthetic unsupported', errorCode: 'UNSUPPORTED_AGENT' }, { status: 422 });
      if (mode === 'lookup-auth') return Response.json({ error: 'Synthetic denied', errorCode: 'VALIDATION_FAILED' }, { status: 401 });
      if (mode === 'lookup-invalid-missing') return Response.json({});
      if (mode === 'lookup-invalid-short') return Response.json({ chatId: '123' });
      if (mode === 'lookup-invalid-type') return Response.json({ chatId: Number(chatId) });
      return mode === 'lookup-missing' ? Response.json({ error: 'Synthetic missing', errorCode: 'NATIVE_SESSION_NOT_FOUND' }, { status: 404 })
        : Response.json({ chatId });
    case '/api/v1/chats/pin':
    case '/api/v1/chats/archive': {
      const supplied = JSON.parse(body);
      const isPinned = supplied.isPinned ?? false;
      const isArchived = supplied.isArchived ?? false;
      return Response.json({ success: true, chatId, orderGroup: isPinned ? 'pinned' : isArchived ? 'archived' : 'normal',
        isPinned, isArchived, changed: mode !== 'metadata-pin-unchanged' });
    }
    case '/api/v1/chats/parent': {
      const { parentChatId } = JSON.parse(body);
      return Response.json({ success: true, chatId, parentChatId, changed: true });
    }
    case '/api/v1/chats/tags':
      if (request.method === 'GET') return Response.json({ success: true, chatId: mode === 'metadata-wrong-tags' ? '1785337200123457' : chatId, tags: [] });
      return Response.json({ success: true, chatId, tags: JSON.parse(body).tags, changed: true });
    case '/api/v1/chats/rows': {
      if (request.method === 'GET') return Response.json({ success: true, chatId, transcriptViewId: 'view-1' });
      const submitted = JSON.parse(body);
      submissionCount++;
      if (mode === 'metadata-row-stale') return Response.json({ error: 'Synthetic stale view', errorCode: 'STALE_TRANSCRIPT_VIEW' }, { status: 409 });
      const uncertainFirst = ['metadata-row-recover', 'metadata-row-busy-during-recovery', 'metadata-row-shutdown-during-recovery'].includes(mode) && submissionCount === 1;
      if (submissionCount === 1) submittedBody = body;
      if (submittedBody !== undefined && submittedBody !== body) throw new Error('Row retry changed its wire body');
      const busyStatus = mode === 'metadata-row-busy-first' && submissionCount === 1 ? 503
        : mode === 'metadata-row-busy-during-recovery' && submissionCount === 2 ? 503
        : mode === 'metadata-row-busy-wrong-status' && submissionCount === 1 ? 502 : undefined;
      if (busyStatus !== undefined) {
        return Response.json({ error: 'Synthetic capacity', errorCode: 'TRANSCRIPT_WORK_BUSY', retryable: true }, { status: busyStatus });
      }
      if (mode === 'metadata-row-shutdown-first' && submissionCount === 1
        || mode === 'metadata-row-shutdown-during-recovery' && submissionCount === 2) {
        return Response.json({ error: 'Synthetic shutdown', errorCode: 'SERVER_SHUTTING_DOWN', retryable: true }, { status: 503 });
      }
      return Response.json({ success: true, commandType: 'chat-row-add', chatId, clientRequestId: submitted.clientRequestId,
        clientMessageId: uncertainFirst ? 'other-message' : submitted.clientMessageId,
        transcriptViewId: 'view-1', ordinal: 4, presentation: submitted.presentation, format: submitted.format, title: submitted.title,
        disclosure: submitted.disclosure, status: 'appended', timestamp: startedAt });
    }
    case '/api/v1/chats/snapshot': {
      if (mode.endsWith('status-missing')) return Response.json({ error: 'Synthetic missing chat', errorCode: 'SESSION_NOT_FOUND' }, { status: 404 });
      if (mode === 'status-invalid') return Response.json({});
      const limit = Number(url.searchParams.get('limit'));
      // Catalog lookup changes the owner visible to any subsequent snapshot read.
      const ownerChanged = mode === 'consult-held-catalog' && targetRequests.some(({ path }) => path === '/api/v1/models');
      const tool = mode === 'status-question' ? {
        type: 'ask-user-question-tool-use', timestamp: startedAt, toolId: 'tool-1', questions: [
          { id: 'q1', prompt: 'Synthetic question', options: [{ id: 'a', label: 'A' }], allowFreeText: true, allowNotes: true },
          { id: 'q2', prompt: 'Synthetic acknowledgment', options: [] },
        ],
      } : { type: 'bash-tool-use', timestamp: startedAt, toolId: 'tool-1', command: 'printf synthetic' };
      const rows = mode === 'status-question' || mode.endsWith('status-permission')
        ? [{ permissionOccurrenceId: 'permission-1', runId: 'run-1', transcript: { transcriptViewId: 'view-1', afterOrdinal: 0 },
          displayOrder: 0, message: { type: 'permission-request', timestamp: startedAt, permissionOccurrenceId: 'permission-1',
            requestedTool: tool, reason: 'Synthetic approval reason' } }]
        : [];
      return Response.json(statusFixture(mode, {
        observedAt: startedAt, messageLimit: limit,
        chat: { id: chatId, executorId: ownerChanged ? 'local' : executorId,
          title: mode === 'status-permission' ? '\u001b[31mSynthetic' : 'Synthetic', agentId: 'codex',
          agentOwnershipEpoch: ownerChanged ? 'epoch-2' : 'epoch-1',
          carryOverRevision: 'carry-v1:0', model: 'synthetic-model', apiProviderId: null, modelEndpointId: null, modelProtocol: null,
          permissionMode: 'default', thinkingMode: 'none', projectPath: '/synthetic', tags: [], activityStatus: null,
          canReloadFromNativeHistory: false, activity: { createdAt: null, lastActivityAt: null } },
        processingPhase: mode === 'status-question' ? 'stopping' : null,
        control: { serverInstanceId: mode === 'status-wrong-instance' ? 'synthetic-replacement' : instanceId,
          queue: { entries: [], steeringEntryId: null, recentlyDispatched: [], pause: null, reorderRevision: 0 }, version: 0, updatedAt: null },
        transientFeed: { serverInstanceId: instanceId, chatId, transcriptViewId: 'view-1', transientRevision: rows.length, rows },
        transcript: limit === 0 ? { availability: 'not-requested' } : ['consult-degraded', 'status-degraded', 'status-render-queue'].includes(mode)
          ? { availability: 'unavailable', errorCode: 'TRANSCRIPT_UNAVAILABLE', retryable: true, message: 'Synthetic unavailable transcript' }
          : { availability: 'available', transcriptViewId: 'view-1', messages: [], lastOrdinal: 0, pageOldestOrdinal: 0,
            pageNewestOrdinal: 0, nextBeforeOrdinal: null, hasMore: false },
      }));
    }
    case '/api/v1/chats/fork':
    case '/api/v1/chats/fork-run': {
      const parsed = JSON.parse(body);
      submission = parsed;
      submissionCount++;
      if (mode.endsWith('-collision') && submissionCount === 1) return Response.json({ error: 'Synthetic collision', errorCode: 'CHAT_ID_COLLISION' }, { status: 409 });
      if (mode === 'fork-conflict') return Response.json({ error: 'Synthetic conflict', errorCode: 'IDEMPOTENCY_CONFLICT' }, { status: 409 });
      if (mode === 'fork-unknown') return Response.json({ error: 'Synthetic loss' }, { status: 503 });
      if (mode === 'fork-run-recover' && submissionCount === 1) {
        submittedBody = body;
        return Response.json({ success: true }, { status: 202 });
      }
      if (submittedBody !== undefined && submittedBody !== body) throw new Error('Fork retry changed its wire body');
      const lineage = { sourceChatId: mode === 'fork-wrong-source' ? '1785337200123457' : parsed.sourceChatId,
        kind: 'fork', transcriptViewId: 'view-1', ordinal: 3 };
      const chat = { ...chatCatalog.sessions[0], id: parsed.chatId, lineage: mode === 'fork-run-wrong-lineage'
        ? { ...lineage, transcriptViewId: 'other-view', ordinal: 4 } : lineage };
      return Response.json(url.pathname.endsWith('/fork') ? { success: true, chat } : {
        success: true, chat, chatId: parsed.chatId, turnId, clientRequestId: parsed.clientRequestId, commandType: 'fork-run',
        status: 'accepted', acceptedAt: startedAt, parentChatId: null, lineage,
      });
    }
    case '/api/v1/chats/start':
    case '/api/v1/chats/run': {
      const start = url.pathname.endsWith('/start');
      const parsed = JSON.parse(body);
      submission = parsed;
      submissionCount++;
      if (mode === 'consult-held-catalog' && (parsed.expectedAgentOwnershipEpoch !== 'epoch-1'
        || !targetRequests.some(({ path, query }) => path === '/api/v1/models' && new URLSearchParams(query).get('executorId') === executorId))) {
        return Response.json({ error: 'Expected the captured ownership epoch' }, { status: 409 });
      }
      if (mode.startsWith('gateway-admission-')) {
        const errorCode = mode.slice('gateway-admission-'.length);
        const status = errorCode === 'CLI_CONTROLLER_CHANGED' ? 409 : errorCode === 'CLI_ACCESS_DENIED' ? 403 : 503;
        return Response.json({ error: 'Synthetic rejected before dispatch', errorCode, retryable: status === 503 }, { status });
      }
      if (mode === 'control-busy-500') return Response.json({ error: 'Synthetic busy', errorCode: 'SESSION_BUSY' }, { status: 500 });
      if (mode === 'control-agent-mismatch') return Response.json({ error: 'Synthetic mismatch', errorCode: 'EXPECTED_AGENT_MISMATCH' }, { status: 409 });
      if ((mode.startsWith('control-steer') || ['control-busy', 'control-flip', 'control-exhausted'].includes(mode))
          && (submissionCount === 1 || mode === 'control-busy' || mode === 'control-exhausted')) {
        submittedBody = body;
        return Response.json({ error: 'Synthetic busy', errorCode: 'SESSION_BUSY' }, { status: 409 });
      }
      if (mode === 'consult-collision' && submissionCount === 1) return Response.json({ error: 'Synthetic collision', errorCode: 'CHAT_ID_COLLISION' }, { status: 409 });
      if (mode === 'consult-invalid-body' && submissionCount === 1) {
        submittedBody = body;
        return new Response('{"success":true', { status: 202 });
      }
      if (['consult-retry', 'consult-fenced', 'consult-restarted', 'consult-uncertain'].includes(mode) && submissionCount === 1) {
        submittedBody = body;
        if (mode !== 'consult-fenced') return Response.json({ error: 'Synthetic loss' }, { status: 503 });
      }
      if (submittedBody !== undefined && submittedBody !== body) throw new Error('Submission retry changed its wire body');
      if (mode === 'consult-uncertain' && submissionCount === 2) return Response.json({ error: 'Synthetic busy', errorCode: 'SESSION_BUSY' }, { status: 409 });
      const accepted = { success: true, commandType: start ? 'chat-start' : 'agent-run',
        chatId: parsed.chatId, clientRequestId: mode === 'consult-fenced' && submissionCount === 1 ? 'wrong-request' : parsed.clientRequestId,
        turnId, status: 'accepted', acceptedAt: startedAt, parentChatId: null, lineage: null,
        tagMutation: tagOutcomes[mode as keyof typeof tagOutcomes] };
      return Response.json(start ? { ...accepted, chat: null } : accepted);
    }
    case '/api/v1/chats/steer': {
      const parsed = JSON.parse(body);
      submissionCount++;
      if (mode === 'control-steer-uncertain') {
        const earlier = targetRequests.filter((entry) => (entry as { path: string }).path === url.pathname).length === 1;
        if (earlier) submittedBody = body;
        else if (submittedBody !== body) throw new Error('Steer recovery changed its wire body');
        return Response.json({ error: 'Synthetic unavailable',
          errorCode: earlier ? 'CLI_OUTCOME_UNKNOWN' : 'CLI_SERVICE_BUSY' }, { status: 503 });
      }
      if (mode === 'control-flip' || mode === 'control-exhausted') return Response.json({ error: 'Synthetic turn changed', errorCode: 'STEER_TURN_CHANGED' }, { status: 409 });
      if (mode.startsWith('control-steer-rejected-')) {
        const errorCode = mode.slice('control-steer-rejected-'.length);
        return Response.json({ error: 'Synthetic steer rejection', errorCode }, {
          status: errorCode === 'STEER_TURN_UNAVAILABLE' ? 500 : errorCode === 'INVALID_AUTH' ? 401 : 409,
        });
      }
      if (mode === 'control-steer-definite') return Response.json({ error: 'Synthetic upstream failure', errorCode: 'STEER_OUTCOME_UNKNOWN' }, { status: 503 });
      if (mode === 'control-steer-ambiguous') {
        if (submissionCount === 2) submittedBody = body;
        else if (submittedBody !== body) throw new Error('Steer recovery changed its wire body');
        return Response.json({ error: 'Synthetic response lost' }, { status: 502 });
      }
      return Response.json({ success: true, commandType: 'steer', chatId, turnId, clientRequestId: parsed.clientRequestId,
        status: 'accepted', acceptedAt: startedAt, parentChatId: null, lineage: null });
    }
    case '/api/v1/chats/stop': {
      const parsed = JSON.parse(body);
      if (mode === 'control-stop-replaced') {
        submissionCount++;
        return new Response('Synthetic intermediary failure', { status: 502 });
      }
      if (mode === 'control-stop-recover' && submissionCount++ === 0) {
        submittedBody = body;
        return new Response('Synthetic intermediary failure', { status: 502 });
      }
      if (mode === 'control-stop-recover' && submittedBody !== body) throw new Error('Stop recovery changed its wire body');
      return Response.json({ success: true, commandType: 'agent-stop', chatId, clientRequestId: parsed.clientRequestId,
        status: 'accepted', acceptedAt: startedAt, outcome: mode === 'control-stop-malformed-outcome' ? 'stopped-somehow'
          : mode === 'control-stop-failed' ? 'failed'
          : mode === 'control-stop-idle' ? 'already-idle' : 'interrupt-requested',
        parentChatId: null, lineage: null,
        control: mode === 'control-stop-malformed-control' ? { serverInstanceId: instanceId }
          : { serverInstanceId: instanceId, queue: { entries: [], steeringEntryId: null, recentlyDispatched: [], pause: null, reorderRevision: 0 }, version: 0, updatedAt: null } });
    }
    case '/api/v1/chats/permissions/decision': {
      const parsed = JSON.parse(body);
      if (mode === 'control-permission-recover' && submissionCount++ === 0) {
        submittedBody = body;
        return new Response('Synthetic intermediary failure', { status: 502 });
      }
      if (mode === 'control-permission-recover' && submittedBody !== body) throw new Error('Permission recovery changed its wire body');
      if (mode === 'control-permission-stale') return Response.json({ error: 'Synthetic stale request', errorCode: 'PERMISSION_NOT_ACTIONABLE' }, { status: 409 });
      if (mode === 'control-permission-unknown') return Response.json({ error: 'Synthetic delivery unknown', errorCode: 'PERMISSION_DECISION_OUTCOME_UNKNOWN' }, { status: 503 });
      if (mode === 'control-permission-not-delivered') return Response.json({ error: 'Synthetic failure',
        errorCode: 'PERMISSION_DECISION_NOT_DELIVERED', retryable: true }, { status: 503 });
      if (mode === 'control-permission-invalid' || mode === 'control-permission-answer-invalid') {
        return Response.json({ error: 'Synthetic invalid decision', errorCode: 'VALIDATION_FAILED' }, { status: 400 });
      }
      return Response.json({ success: true, commandType: 'permission-decision', chatId, clientRequestId: parsed.clientRequestId,
        status: ['control-permission-answer-text', 'control-permission-recover'].includes(mode) ? 'duplicate' : 'accepted', acceptedAt: startedAt });
    }
    case '/api/v1/app/session-name': {
      if (mode.endsWith('-title-rejected')) return Response.json({ error: 'Synthetic title rejection', errorCode: 'VALIDATION_FAILED' }, { status: 400 });
      const { chatId, title } = JSON.parse(body);
      return Response.json({ success: true, chatId, title: mode.startsWith('metadata-rename-unsafe') ? unsafeTitle : title, changed: true });
    }
    case '/unexpected':
      redirected++;
      return Response.json({ catalog: { agents: [], apiProviders: [] } });
    case '/api/v1/scheduled-prompts':
    case '/api/v1/scheduled-prompts/enabled': {
      if (request.method === 'GET') {
        if (mode === 'schedule-read-failure') return Response.json({ error: 'Synthetic read failure' }, { status: 503 });
        if (mode === 'schedule-history-deleted' || mode === 'schedule-show-deleted') {
          const entry = { at: startedAt, scheduledPromptId: scheduleId, promptLabel: 'Synthetic', outcome: 'missed',
            chatId: null, message: 'Synthetic missed occurrence' };
          return Response.json({ revision: 2, prompts: [], runLog: [entry, { ...entry, scheduledPromptId: null, promptLabel: null },
            { ...entry, at: '2026-01-02T00:00:00.000Z' }, { ...entry, at: '2026-01-03T00:00:00.000Z' }] });
        }
        if (mode === 'schedule-list-unsafe') return Response.json({ ...scheduleSnapshot, prompts: [{ ...schedulePrompt, name: '\x1b[31mSynthetic' }] });
        return Response.json(scheduleSnapshot);
      }
      if (mode.includes('-conflict')) return Response.json({ error: 'Synthetic conflict', errorCode: 'SCHEDULED_PROMPT_REVISION_CONFLICT' }, { status: 409 });
      if (mode.includes('-executor-unavailable')) return Response.json({ error: 'Synthetic executor unavailable', errorCode: 'EXECUTOR_UNAVAILABLE' }, { status: 503 });
      if (mode === 'schedule-invalid-confirmation') return Response.json({ success: true, snapshot: scheduleSnapshot });
      const submitted = JSON.parse(body);
      const updated = { ...schedulePrompt, enabled: submitted.enabled ?? schedulePrompt.enabled };
      const snapshot = { ...scheduleSnapshot, revision: submitted.expectedRevision + 1,
        prompts: request.method === 'DELETE' ? [] : [updated] };
      if (mode === 'schedule-enable-no-state') return Response.json({ success: true,
        snapshot: { ...snapshot, prompts: [{ ...updated, enabled: undefined }] } });
      if (mode === 'schedule-disable-unconfirmed' || mode === 'schedule-delete-retained') {
        return Response.json({ success: true, snapshot: { ...snapshot, prompts: [schedulePrompt] } });
      }
      if (mode.startsWith('schedule-create-malformed-')) {
        const result = [
          {}, { success: false, snapshot, scheduledPrompt: updated }, { success: true, snapshot },
          { success: true, snapshot: { ...snapshot, prompts: [] }, scheduledPrompt: updated },
          { success: true, snapshot, scheduledPrompt: { ...updated, prompt: 'Wrong record' } },
          { success: true, snapshot: { ...snapshot, runLog: ['invalid'] }, scheduledPrompt: updated },
          { success: true, snapshot, scheduledPrompt: { ...updated, enabled: undefined } },
          { success: true, snapshot: scheduleSnapshot, scheduledPrompt: updated },
        ];
        return Response.json(result[Number(mode.split('-').at(-1))]);
      }
      if (mode.startsWith('schedule-delete-http-')) return Response.json({ error: 'Synthetic failure',
        errorCode: 'SCHEDULED_PROMPT_REVISION_CONFLICT', retryable: true }, { status: Number(mode.split('-').at(-1)) });
      if (mode.startsWith('schedule-create-domain-')) {
        const status = Number(mode.split('-').at(-1));
        const errorCode = status === 404 ? 'SESSION_NOT_FOUND' : status === 422 ? 'UNSUPPORTED_AGENT' : 'SCHEDULED_PROMPT_VALIDATION_FAILED';
        return Response.json({ error: 'Synthetic domain rejection', errorCode, retryable: false }, { status });
      }
      if (request.method === 'POST') return Response.json({ success: true, scheduledPrompt: updated, snapshot });
      return Response.json({ success: true, snapshot });
    }
    case '/api/v1/executors':
      if (request.method === 'POST') return Response.json({ id: executorId, ...connection });
      if (mode === 'executor-list-malformed' || mode === 'executor-wait-malformed') return Response.json({});
      if (mode === 'executor-wait-disabled') return Response.json({ executors: [{ ...executor, enabled: false, availability: 'offline' }] });
      if (mode === 'executor-wait-missing') return Response.json({ executors: [] });
      if (mode === 'executor-wait-timeout') return Response.json({ executors: [{ ...executor, availability: 'offline',
        lastError: { code: 'EXECUTOR_UNAVAILABLE', message: 'Synthetic unavailable' } }] });
      if (mode === 'executor-wait-transient' && targetRequests.filter(({ path }) => path === url.pathname).length < 3) {
        return Response.json({ error: 'Synthetic connecting', errorCode: 'CLI_CONTROLLER_UNAVAILABLE', retryable: true }, { status: 503 });
      }
      if (mode === 'executor-wait-denied') return Response.json({ error: 'Synthetic denied', errorCode: 'CLI_ACCESS_DENIED', retryable: true }, { status: 403 });
      if (mode === 'executor-wait-replaced') return Response.json({ error: 'Synthetic changed', errorCode: 'CLI_CONTROLLER_CHANGED', retryable: true }, { status: 409 });
      if (mode === 'executor-list-bulk-offline') return Response.json({ executors: [{ ...executor,
        bulk: { availability: 'offline', lastError: null } }] });
      return Response.json({ executors: [executor] });
    case `/api/v1/executors/${executorId}/connection`:
    case `/api/v1/executors/${encodeURIComponent(reservedExecutorId)}/connection`:
      if (mode === 'executor-connection-race') await writeFile(credentialTarget, 'Other writer', { mode: 0o600 });
      return Response.json(connection);
    case `/api/v1/executors/${executorId}`:
    case `/api/v1/executors/${encodeURIComponent(reservedExecutorId)}`:
      if (mode === 'executor-conflict') return Response.json({ error: 'Synthetic conflict', errorCode: 'VALIDATION_FAILED' }, { status: 400 });
      if (mode === 'executor-unknown') return Response.json({ error: 'Synthetic uncertainty', errorCode: 'CLI_OUTCOME_UNKNOWN' }, { status: 503 });
      if (request.method === 'DELETE') return Response.json({ executors: [] });
      return Response.json({ executors: [{ ...executor, ...JSON.parse(body) }] });
    case '/api/v1/api-provider-assignments':
      if (mode === 'executor-providers-malformed') return Response.json({});
      if (mode === 'executor-providers-duplicate') return Response.json({ providers: [{ id: 'synthetic', label: 'One' },
        { id: 'synthetic', label: 'Two' }], assignments: { revision: 1, assignments: {} } });
      if (mode === 'executor-providers-invalid-assignment') return Response.json({ providers: [], assignments: { revision: 1, assignments: { bad: [] } } });
      return Response.json({ providers: [{ id: 'synthetic', label: 'Synthetic' }], assignments: {
        revision: 1, assignments: request.method === 'DELETE' ? {} : { [executorId]: ['synthetic'] },
      } });
    case '/api/v1/tickets/bootstrap':
      return Response.json({ ...ticketVersion, viewerKey: 'local' });
    case '/api/v1/tickets/project-default':
      return Response.json({ project: 'Release', kind: 'repository' });
    case '/api/v1/tickets':
      return Response.json({ ...ticketVersion, items: [], nextBeforeNumber: null });
    case '/api/v1/tickets/detail':
      return Response.json({ ...ticketVersion, ticket, links: [],
        comments: { ...ticketVersion, items: [], nextBeforeSequence: null } });
    case '/api/v1/tickets/history':
      return Response.json({ ...ticketVersion, items: [], nextBeforeSequence: null });
    case '/api/v1/tickets/mutate':
      if (mode === 'ticket-unknown') return new Response('Synthetic intermediary failure', { status: 503 });
      if (mode.startsWith('ticket-ambiguous-')) return new Response('Synthetic intermediary failure', { status: Number(mode.split('-').at(-1)) });
      if (mode === 'ticket-conflict') return Response.json({ error: unsafeTitle, errorCode: 'TICKET_REVISION_CONFLICT' }, { status: 409 });
      return Response.json({ success: true, ...ticketVersion, storeId: mode === 'ticket-wrong-store' ? ticketRequest : ticketStore,
        ticket: mode === 'ticket-wrong-target' ? { ...ticket, id: 'G-2', number: 2 } : ticket });
    case '/api/v1/chats/messages': {
      if (mode === 'read-stale') return Response.json({ error: 'Synthetic stale view', errorCode: 'STALE_TRANSCRIPT_VIEW' }, { status: 409 });
      if (mode === 'read-degraded') return Response.json({ historyState: { kind: 'degraded', errorCode: 'TRANSCRIPT_UNAVAILABLE', retryable: true }, chatId, messages: [] });
      const rows = mode === 'read-paginated' ? paginatedMessages : mode === 'read-sparse' ? sparseMessages
        : mode === 'read-tool-results' || mode === 'read-tool-calls' || mode.startsWith('search-role-') ? toolMessages : messages;
      const limit = Number(url.searchParams.get('limit'));
      const lastOrdinal = rows.at(-1)?.ordinal ?? 0;
      const before = Math.min(Number(url.searchParams.get('beforeOrdinal') ?? lastOrdinal + 1), lastOrdinal + 1);
      const lower = Math.max(1, before - limit);
      const page = rows.filter((entry) => entry.ordinal >= lower && entry.ordinal < before);
      const oldest = page[0]?.ordinal ?? 0;
      return Response.json({ historyState: { kind: 'complete' }, chatId, messages: page, resendCandidates: [],
        transcriptViewId: mode === 'read-wrong-view' ? 'other-view' : 'synthetic-view',
        lastOrdinal, pageOldestOrdinal: oldest, pageNewestOrdinal: before - 1,
        nextBeforeOrdinal: lower > 1 ? lower : null, hasMore: lower > 1, limit });
    }
    case '/api/v1/chats/turn-receipt': {
      if (mode === 'receipt-errors') {
        const turn = url.searchParams.get('turnId');
        return Response.json({ error: 'Synthetic busy' }, { status: 503,
          headers: { 'Retry-After': turn === 'retry-cap' ? '31536000' : '3' } });
      }
      if (mode === 'wait-missing' || mode === 'wait-restarted' || mode === 'gateway-restarted') return Response.json({ error: 'Synthetic missing receipt', errorCode: 'TURN_RECEIPT_NOT_FOUND' }, { status: 404 });
      if (mode === 'wait-expired') return Response.json({ error: 'Synthetic expired receipt', errorCode: 'TURN_RESULT_EXPIRED' }, { status: 410 });
      const base = { chatId: submission?.chatId ?? chatId, turnId, clientRequestId: submission?.clientRequestId ?? 'request-1',
        acceptedAt: startedAt, updatedAt: startedAt };
      const read = targetRequests.filter((entry) => (entry as { path: string }).path === url.pathname).length;
      if (mode === 'wait-retry' && read === 1) return Response.json({ error: 'Synthetic timeout' }, { status: 425, headers: { 'Retry-After': '0.3' } });
      if ((mode === 'wait-pending' || mode === 'wait-changed') && read === 1) return Response.json({ ...base, state: 'pending' });
      if (mode === 'wait-failed' || mode === 'consult-failed') return Response.json({ ...base, state: 'failed', settledAt: startedAt, error: 'Synthetic failure',
        errorCode: 'INTERNAL_ERROR', output: { availability: 'unavailable', reason: 'no-final-response' } });
      if (mode === 'consult-retention-pressure') return Response.json({ ...base, state: 'completed', settledAt: startedAt,
        output: { availability: 'unavailable', reason: 'retention-pressure' } });
      return Response.json({ ...base, clientRequestId: mode === 'wait-changed' ? 'request-2' : base.clientRequestId,
        state: 'completed', settledAt: startedAt, output: { availability: 'available', completeness: 'complete', text: 'Synthetic done' } });
    }
    case '/api/v1/chats/export':
      if (mode === 'export-file-race') await writeFile(documentTarget, 'Other writer', { mode: 0o600 });
      if (mode === 'export-validation') return Response.json({ error: 'Invalid filter', errorCode: 'VALIDATION_FAILED' }, { status: 400 });
      return Response.json({ success: true, chatId: mode === 'export-uncorrelated' ? '1785337200123457' : chatId,
        format: 'markdown', transcriptViewId: 'synthetic-view', lastOrdinal: 3, generatedAt: startedAt, entryCount: 1,
        totalEntryCount: 2, exclusions: mode === 'export-wrong-filters' ? ['reasoning'] : ['tool-calls'],
        omitted: [{ category: mode === 'export-wrong-filters' ? 'reasoning' : 'tool-calls', count: 1 }],
        document: mode === 'export-invalid' ? 'Synthetic missing newline' : document });
    case '/api/v1/chats/handoff-artifact':
      if (mode === 'handoff-file-race') await writeFile(documentTarget, 'Other writer', { mode: 0o600 });
      if (mode === 'handoff-validation') return Response.json({ error: 'Invalid context window', errorCode: 'VALIDATION_FAILED' }, { status: 400 });
      return Response.json({ success: true, chatId: mode === 'handoff-wrong-chat' ? '1785337200123457' : chatId,
        transcriptViewId: 'synthetic-view', lastOrdinal: 8, generatedAt: startedAt,
        contextWindowTokens: mode === 'handoff-wrong-window' ? 200_000 : 131_072,
        usableTokenBudget: mode === 'handoff-wrong-window' ? 150_000 : 98_304, estimatedTokens: 20, fold: 'handoff-v1', gapUnit: 'eligible-entry',
        sourceEntryCount: 8, eligibleEntryCount: 5, excludedEntryCounts: [{ category: 'diagnostics', count: 3 }], includedEntryCount: 2,
        budgetOmittedEntryCount: 3, abridgedEntryCount: 1, gapCount: 2, projectionTruncated: true,
        documentCodeUnits: mode === 'handoff-invalid' ? document.trimEnd().length : document.length,
        document: mode === 'handoff-invalid' ? document.trimEnd() : document });
    default:
      return new Response(null, { status: 404 });
  }
}
const brokenBody = createServer((request, response) => {
  descriptorListenerRequests++;
  if (mode === 'executor-transport-reset') {
    const url = new URL(request.url ?? '', 'http://127.0.0.1');
    if (url.pathname === '/api/v1/runtime') {
      const proof = createHmac('sha256', capability).update(runtimeProofPayload(instanceId, url.searchParams.get('challenge') ?? '')).digest('base64url');
      response.setHeader('Content-Type', 'application/json');
      response.end(JSON.stringify({ schemaVersion: 1, instanceId, proof }));
      return;
    }
    if (url.pathname === '/api/v1/cli/context') {
      response.setHeader('Content-Type', 'application/json');
      response.end(JSON.stringify({ serverInstanceId: instanceId, defaultExecutorId: 'local', workspaceName: 'synthetic' }));
      return;
    }
    if (url.pathname === '/api/v1/executors') {
      brokenMutations.push(request.method ?? '');
      if (brokenMutations.length === 1) response.socket?.destroy();
      else {
        response.setHeader('Content-Type', 'application/json');
        response.end(JSON.stringify({ executors: [executor] }));
      }
      return;
    }
  }
  if (request.url?.startsWith('/api/v1/runtime')) {
    response.socket?.destroy();
    return;
  }
  if (request.url?.startsWith('/api/v1/chats/turn-receipt')) {
    response.writeHead(200, { 'Content-Type': 'application/json', 'Content-Length': '100', Connection: 'close' });
    response.write('{"success":true', () => response.socket?.destroy());
    return;
  }
  if (request.url?.startsWith('/api/v1/chats/tags') || request.url === '/api/v1/chats/search/rebuild') {
    brokenMutations.push(`${request.method} ${request.url.split('?')[0]}`);
    if (request.method === 'GET') {
      response.socket?.destroy();
    } else {
      response.writeHead(200, { 'Content-Type': 'application/json', 'Content-Length': '100', Connection: 'close' });
      response.write('{"success":true', () => response.socket?.destroy());
    }
    return;
  }
  response.writeHead(404).end();
});
await new Promise<void>((resolve) => brokenBody.listen(0, '127.0.0.1', resolve));
const brokenAddress = brokenBody.address();
if (!brokenAddress || typeof brokenAddress === 'string') throw new Error('Truncated response fixture did not listen');
const brokenUrl = `http://127.0.0.1:${brokenAddress.port}`;

async function startNative(config: string, role: 'controller' | 'executor') {
  if (!rustHarness) throw new Error('The native policy oracle requires its IPC test harness');
  await mkdir(config, { recursive: true });
  const fixture = await startPolicyIpc(rustHarness, config, role, async (request, role, generation, wire) => {
    const url = new URL(request.url);
    const path = url.pathname;
    const fence = request.headers.get('x-garcon-server-instance');
    if (request.headers.has('authorization') || path === '/api/v1/runtime') {
      throw new Error('The native CLI attempted descriptor-era transport authentication');
    }
    if (path === '/api/v1/cli/context' && (wire.method !== 'GET' || wire.target !== path || wire.body.length !== 0)) {
      throw new Error('The native CLI did not send a plain GET to discovery');
    }
    if (path !== '/api/v1/cli/context' && fence !== instanceId) {
      throw new Error(`Missing or wrong controller fence on native ${request.method} ${path}`);
    }
    if (path !== '/api/v1/cli/context' && servingControllerId !== instanceId) {
      refusedFences.push({ wire, expected: fence, serving: servingControllerId });
      return { response: Response.json({
        success: false, error: 'Garcon restarted; start a new CLI invocation',
        errorCode: 'CLI_CONTROLLER_CHANGED', retryable: false,
      }, { status: 409 }) };
    }
    if (path === '/api/v1/cli/context' && role === 'executor') {
      if (mode === 'selection-executor-reset') return { close: true };
      if (mode === 'selection-executor-timeout') {
        if (!request.signal.aborted) {
          await new Promise<void>(resolve => request.signal.addEventListener('abort', () => resolve(), { once: true }));
        }
        return { close: true };
      }
    }
    if (mode === 'executor-transport-reset' && path === '/api/v1/executors') {
      brokenMutations.push(request.method);
      return brokenMutations.length === 1 ? { close: true } : { response: Response.json({ executors: [executor] }) };
    }
    if (mode === 'receipt-errors' && url.searchParams.get('turnId') === 'interrupted-body') {
      return { response: new Response('{"success":true', { headers: { 'Content-Type': 'application/json' } }), truncated: true };
    }
    if (mode === 'receipt-errors' && (path === '/api/v1/chats/tags' || path === '/api/v1/chats/search/rebuild')) {
      brokenMutations.push(`${request.method} ${path}`);
      return request.method === 'GET' ? { close: true }
        : { response: new Response('{"success":true', { headers: { 'Content-Type': 'application/json' } }), truncated: true };
    }
    const target = restartTargets[mode];
    const restart = target?.path === path && target.method === wire.method;
    if (restart) admittedFences.push({ wire, expected: fence, serving: servingControllerId });
    const response = await handlePolicyRequest(request, { role, generation });
    if (restart) {
      servingControllerId = replacementInstance;
      if (target.method === 'GET') return { close: true };
    }
    return { response };
  });
  nativeEndpoints.push(fixture);
  return fixture;
}

async function startBusyExecutor(config: string) {
  if (!rustHarness) throw new Error('The native policy oracle requires its IPC test harness');
  if (process.platform === 'win32') {
    return startPolicyIpc(rustHarness, config, 'executor', async () => {
      throw new Error('The occupied pipe unexpectedly dispatched HTTP');
    }, { occupyPipe: true });
  }
  const directory = join(config, 'executor', '.ipc');
  await mkdir(directory, { recursive: true, mode: 0o700 });
  const path = join(directory, 'cli.sock');
  const counts = { streams: 0, contexts: 0, applications: 0 };
  const sockets = new Set<Socket>();
  const server = createLocalServer(socket => {
    counts.streams++;
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
    socket.on('data', () => { counts.applications++; });
  });
  await new Promise<void>((resolve, reject) => {
    server.once('error', reject);
    server.listen(path, resolve);
  });
  await chmod(path, 0o600);
  return {
    counts,
    stop: () => new Promise<void>((resolve, reject) => {
      for (const socket of sockets) socket.destroy();
      server.close(error => error ? reject(error) : resolve());
    }),
  };
}

async function checkNativeSelection(config: string, args: string[], expected: Awaited<ReturnType<typeof run>>) {
  if (!rustBinary) return;
  const timestampCases = ['selection-controller-tie', 'selection-controller-newer', 'selection-executor-newer'];
  const portablyRetired = ['selection-executor-proof', 'selection-invalid-schema', 'selection-invalid-json',
    'selection-invalid-started', 'selection-invalid-kind'];
  if (portablyRetired.includes(mode)) return;
  const positive = ['selection-controller-sole', 'selection-executor-sole', 'selection-controller-explicit', 'selection-executor-explicit'];
  const setupDirectory = join(config, 'executor', '.ipc');
  const socket = join(setupDirectory, 'cli.sock');
  const fixtures: { stop(): Promise<void> }[] = [];
  const hold = async <T extends { stop(): Promise<void> }>(fixture: Promise<T>) => {
    const started = await fixture;
    fixtures.push(started);
    return started;
  };
  const invoke = (runtime: string) => run([rustBinary, '--config-dir', config, '--runtime', runtime, 'list', 'agents', '--json']);
  try {
    const controller = ['selection-none', 'selection-executor-sole'].includes(mode)
      ? undefined : await hold(startNative(config, 'controller'));
    let worker: Awaited<ReturnType<typeof startPolicyIpc>> | undefined;
    if (mode === 'selection-executor-busy') worker = await hold(startBusyExecutor(config));
    else if (['selection-invalid-mode', 'selection-invalid-symlink'].includes(mode)) {
      if (mode === 'selection-invalid-mode') {
        await mkdir(setupDirectory, { recursive: true, mode: 0o777 });
        await chmod(setupDirectory, 0o777);
      } else {
        await symlink(join(config, '.ipc'), setupDirectory, 'dir');
      }
    } else if (!['selection-none', 'selection-controller-sole', 'selection-executor-explicit-missing'].includes(mode)) {
      worker = await hold(startNative(config, 'executor'));
    }
    if (mode === 'selection-executor-refused' && worker) {
      if (process.platform !== 'win32') await rename(socket, socket + '.held');
      await worker.stop();
      if (process.platform !== 'win32') await rename(socket + '.held', socket);
    }
    if (timestampCases.includes(mode) || mode === 'selection-assertion') {
      const actual = await run([rustBinary, ...args]);
      const removedFlag = mode === 'selection-assertion';
      if (actual.status !== (removedFlag ? 2 : 3) || actual.targetRequests.length !== 0
        || (controller?.counts.streams ?? 0) + (worker?.counts.streams ?? 0) !== 0
        || !(removedFlag ? /unknown option.*--server/i : /both controller and executor endpoints are present/).test(actual.stderr)) {
        throw new Error(`Unexpected native selection in ${mode}: ${JSON.stringify(actual)}`);
      }
      return;
    }
    if (positive.includes(mode)) {
      const actual = await run([rustBinary, ...args]);
      if (!sameApplication(actual, expected)) throw new Error(`Native role selection changed the application result: ${JSON.stringify({ expected, actual })}`);
      return;
    }
    if (controller) {
      const positiveControl = await invoke('controller');
      if (positiveControl.status !== 0 || controller.counts.contexts !== 1 || controller.counts.applications !== 1) {
        throw new Error(`The sibling controller was not usable: ${JSON.stringify(positiveControl)}`);
      }
    }
    const before = JSON.stringify(controller?.counts);
    if (mode === 'selection-executor-busy' || (mode === 'selection-executor-refused' && process.platform !== 'win32')) {
      const ambiguous = await invoke('auto');
      if (ambiguous.status !== 3 || ambiguous.targetRequests.length || !ambiguous.stderr.includes('both controller and executor endpoints are present')) {
        throw new Error(`An occupied worker was mistaken for an absent role: ${JSON.stringify(ambiguous)}`);
      }
    }
    const actual = await invoke(mode === 'selection-none' ? 'auto' : 'executor');
    const diagnostic: Record<string, RegExp> = {
      'selection-none': /no controller or executor CLI endpoint/,
      'selection-executor-explicit-missing': /CLI endpoint is absent/,
      'selection-executor-busy': /CLI endpoint is busy/,
      'selection-executor-context': /CLI context unavailable \(HTTP 503\)/,
      'selection-executor-refused': process.platform === 'win32' ? /CLI endpoint is absent/ : /CLI socket is stale/,
      'selection-executor-reset': /CLI context.*(closed|ended|incomplete|connection)|connection.*(closed|ended|incomplete)/i,
      'selection-executor-timeout': /CLI context timed out/,
      'selection-invalid-mode': /access to the CLI endpoint was denied/,
      'selection-invalid-symlink': /CLI IPC directory must be a real directory, not a symlink/,
    };
    const reachesContext = ['selection-executor-context', 'selection-executor-reset', 'selection-executor-timeout'].includes(mode);
    const streams = reachesContext || mode === 'selection-executor-busy' && process.platform !== 'win32' ? 1 : 0;
    if (actual.status !== 3 || actual.stdout !== '' || !diagnostic[mode]?.test(actual.stderr)
      || JSON.stringify(controller?.counts) !== before || (worker?.counts.applications ?? 0) !== 0
      || (worker?.counts.contexts ?? 0) !== Number(reachesContext) || (worker?.counts.streams ?? 0) !== streams) {
      throw new Error(`Unexpected native failure boundary in ${mode}: ${JSON.stringify({ actual, controller: controller?.counts, worker: worker?.counts })}`);
    }
  } finally {
    await Promise.all(fixtures.map(fixture => fixture.stop()));
    if (mode === 'selection-executor-refused') await rm(socket, { force: true });
    if (['selection-invalid-mode', 'selection-invalid-symlink'].includes(mode)) {
      await rm(setupDirectory, { force: true, recursive: true });
    }
  }
}

try {
  const descriptor = {
    schemaVersion: 1, instanceId, workspaceDir: root, startedAt,
    pid: process.pid, baseUrl: endpoint.url.origin, localCapability: capability,
  };
  await writeFile(descriptorPath, JSON.stringify(descriptor), { mode: 0o600 });
  await mkdir(join(gatewayRoot, 'executor'), { recursive: true });
  const { workspaceDir: _controllerWorkspace, ...gatewayDescriptor } = descriptor;
  await writeFile(cliRuntimeFile(gatewayRoot, 'executor'), JSON.stringify({
    ...gatewayDescriptor, kind: 'executor-cli', instanceId: gatewayInstanceId,
  }), { mode: 0o600 });
  if (rustBinary) {
    await startNative(root, 'controller');
    await startNative(gatewayRoot, 'executor');
  }
  const output = [];
  const rust = rustBinary ? [rustBinary, '--config-dir', root, '--runtime', 'controller'] : undefined;
  for (mode of ['argv-help', 'argv-version', 'argv-empty', 'argv-invalid-runtime', 'argv-duplicate', 'argv-unknown-option',
    'argv-rejected-option', 'argv-remote-cwd', 'argv-local-file-cwd', 'argv-invalid-answer', 'argv-malformed-answer',
    'argv-bad-categories', 'argv-row-invalid-utf8', 'argv-resume-empty-stdin', 'argv-ticket-retired-issue']) {
    const invocation: Record<string, string[]> = {
      'argv-help': ['--help'], 'argv-version': ['--version'], 'argv-empty': [],
      'argv-invalid-runtime': ['--runtime', 'garcon', 'list', 'agents'], 'argv-duplicate': ['list', 'agents', '--agent', 'one', '--agent', 'two'],
      'argv-unknown-option': ['list', 'agents', '--not-an-option'], 'argv-rejected-option': ['wait', chatId, '--model', 'synthetic'],
      'argv-remote-cwd': ['--config-dir', root, '--runtime', 'controller', 'start', '--executor', executorId,
        '--cwd', 'relative', '--agent', 'codex', '--model', 'synthetic-model', 'Synthetic prompt'],
      'argv-local-file-cwd': ['--config-dir', root, '--runtime', 'controller', 'start',
        '--cwd', descriptorPath, '--agent', 'codex', '--model', 'synthetic-model', 'Synthetic prompt'],
      'argv-row-invalid-utf8': ['add-row', chatId, '--type', 'notice', '-'],
      'argv-resume-empty-stdin': ['resume-async', chatId, '-'],
      'argv-ticket-retired-issue': ['issue', 'list'],
      'argv-invalid-answer': ['permission-answer', chatId, 'occurrence', '--answers', '[]'],
      'argv-malformed-answer': ['permission-answer', chatId, 'occurrence', '--answers', 'not-json'],
      'argv-bad-categories': ['read', chatId, '1', '--include', 'reasoning,'],
    };
    if (fullReference) {
      const args = invocation[mode]!;
      const expected = await run([process.execPath, 'legacy/cli/main.ts', ...args]);
      if (['argv-local-file-cwd', 'argv-row-invalid-utf8', 'argv-resume-empty-stdin'].includes(mode)
        && (expected.status !== 2 || expected.targetRequests.length !== 0 || expected.stdout)) {
        throw new Error(`Invalid local input did not fail before discovery: ${JSON.stringify(expected)}`);
      }
      if (rustBinary) {
        const actual = await run([rustBinary, ...args]);
        const obsolete = "  --server <url>               Assert the selected runtime's exact URL\n";
        const originalSelection = 'auto selects the newer startedAt when both runtime files exist, with a stderr warning.\n';
        const nativeSelection = "auto selects an endpoint only when exactly one role's endpoint is present under the config root; if both are present, it fails and asks you to specify --runtime controller or --runtime executor.\n";
        const comparable = mode === 'argv-help'
          ? { ...expected, stdout: expected.stdout.replace(obsolete, '').replace(originalSelection, nativeSelection) }
          : expected;
        if (!sameApplication(actual, comparable)) {
          throw new Error(`CLI arguments mismatch: ${JSON.stringify({ expected, actual })}`);
        }
      }
    }
  }
  if (fullReference) {
    const args = ['--config-dir', root, '--runtime', 'controller', 'start', '--agent', 'codex', '--model', 'synthetic-model', '-'];
    const expected = await interruptStdin([process.execPath, 'legacy/cli/main.ts', ...args]);
    if (rustBinary) {
      const actual = await interruptStdin([rustBinary, ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(expected)) {
        throw new Error(`CLI stdin interrupt mismatch: ${JSON.stringify({ expected, actual })}`);
      }
    }
  }
  for (mode of ['proxy', 'no-proxy', 'stale-proof', 'redirect', 'redirect-without-location', 'controller-changed', 'outcome-unknown', 'unsupported-schema']) {
    if (mode === 'unsupported-schema') await writeFile(descriptorPath, JSON.stringify({ ...descriptor, schemaVersion: 2 }));
    const original = [process.execPath, 'legacy/cli/main.ts', '--config-dir', root, '--runtime', 'controller', 'list', 'agents', '--json'];
    const expected = await run(original);
    // A loopback controller is reached directly whatever the proxy variables say.
    if (mode === 'proxy' && (expected.proxyRequests !== 0 || expected.status !== 0)) {
      throw new Error(`A loopback CLI request used the proxy: ${JSON.stringify(expected)}`);
    }
    output.push(expected);
    if (rust && mode !== 'stale-proof' && mode !== 'unsupported-schema') {
      const actual = await run([...rust, 'list', 'agents', '--json']);
      if (!sameApplication(actual, expected)) {
        throw new Error(`HTTP policy mismatch: ${JSON.stringify({ expected, actual })}`);
      }
    }
  }
  await writeFile(descriptorPath, JSON.stringify(descriptor));
  const base = [process.execPath, 'legacy/cli/main.ts', '--config-dir', root, '--runtime', 'controller'];
  for (mode of ['gateway-list', 'gateway-proxy', 'gateway-lookup', 'gateway-ticket-default', 'gateway-denied']) {
    const args = ['--config-dir', gatewayRoot, '--runtime', 'executor',
      ...(mode === 'gateway-lookup' ? ['lookup-native-session', 'synthetic-native']
        : mode === 'gateway-ticket-default' ? ['ticket', 'create', '--title', 'Synthetic task', '--cwd', root, '--json']
        : ['list', 'agents', '--json'])];
    const expected = await run([process.execPath, 'legacy/cli/main.ts', ...args]);
    output.push(expected);
    // The executor's loopback gateway is reached directly whatever the proxy variables say.
    if (mode === 'gateway-proxy' && expected.proxyRequests !== 0) {
      throw new Error(`A loopback gateway request used the proxy: ${JSON.stringify(expected)}`);
    }
    if (mode !== 'gateway-denied') {
      const path = mode === 'gateway-list' || mode === 'gateway-proxy' ? '/api/v1/models' : mode === 'gateway-lookup' ? '/api/v1/chats/lookup-native-session' : '/api/v1/tickets/project-default';
      const target = expected.targetRequests.find((entry) => entry.path === path);
      const selected = target?.body ? JSON.parse(target.body).executorId : new URLSearchParams(target?.query).get('executorId');
      if (expected.status !== 0 || selected !== executorId || target?.instance !== instanceId) {
        throw new Error(`Executor context did not fence the authenticated project or catalog target: ${JSON.stringify(expected)}`);
      }
    }
    if (rustBinary) {
      const actual = await run([rustBinary, ...args]);
      if (mode === 'gateway-denied') {
        checkGatewayDenial(actual);
      } else if (!sameApplication(actual, expected)) {
        throw new Error(`Executor gateway discovery mismatch: ${JSON.stringify({ expected, actual })}`);
      }
    }
  }
  const gatewayArgs = ['--config-dir', gatewayRoot, '--runtime', 'executor'];
  for (mode of ['gateway-restarted', 'gateway-admission-CLI_SERVICE_BUSY', 'gateway-admission-CLI_CONTROLLER_UNAVAILABLE',
    'gateway-admission-CLI_CONTROLLER_CHANGED', 'gateway-admission-CLI_ACCESS_DENIED']) {
    const args = mode === 'gateway-restarted' ? ['wait', chatId, '--turn', turnId]
      : ['resume-async', chatId, '--allow-steer', 'Synthetic prompt'];
    const original = await run([process.execPath, 'legacy/cli/main.ts', ...gatewayArgs, ...args]);
    output.push(original);
    if (mode === 'gateway-restarted') {
      if (!original.stderr.includes('restarted')) throw new Error(`Fixture did not reach the replacement controller: ${JSON.stringify(original)}`);
    } else if (original.targetRequests.filter((entry) => (entry as { method: string }).method === 'POST').length !== 1) {
      throw new Error(`Expected one rejected admission: ${JSON.stringify(original)}`);
    }
    if (rustBinary) {
      const actual = await run([rustBinary, ...gatewayArgs, ...args]);
      if (mode === 'gateway-restarted') {
        checkRestartApplication(actual, original);
      } else if (!sameApplication(actual, original)) {
        throw new Error(`Executor gateway context mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  const autoRoot = join(root, 'selection');
  const autoController = cliRuntimeFile(autoRoot, 'controller');
  const autoExecutor = cliRuntimeFile(autoRoot, 'executor');
  const autoDescriptor = { ...gatewayDescriptor, kind: 'executor-cli', instanceId: gatewayInstanceId };
  await mkdir(join(autoRoot, 'executor'), { recursive: true });
  mode = 'selection-replaced-during-proof';
  const observeReplacement = async (argv: string[]) => {
    await writeFile(descriptorPath, JSON.stringify(descriptor));
    const result = await run([...argv, 'list', 'agents', '--json']);
    if (!result.stderr.includes('does not match') || result.targetRequests.length !== 1 || result.targetRequests[0]?.bearer !== null) {
      throw new Error(`Discovery followed a replaced descriptor or sent credentials: ${JSON.stringify(result)}`);
    }
    return result;
  };
  await observeReplacement(base);
  await writeFile(descriptorPath, JSON.stringify(descriptor));
  if (process.platform !== 'win32') {
    mode = 'selection-config-alias';
    const alias = join(root, 'controller-alias');
    await symlink(root, alias, 'dir');
    const args = ['--config-dir', alias, 'list', 'agents', '--json'];
    const original = await run([process.execPath, 'legacy/cli/main.ts', ...args]);
    if (original.status !== 0) throw new Error(`Config alias did not discover the controller: ${JSON.stringify(original)}`);
    if (rustBinary) {
      const actual = await run([rustBinary, ...args]);
      if (!sameApplication(actual, original)) {
        throw new Error(`Descriptor alias mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  const refused = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch: () => new Response() });
  const refusedUrl = refused.url.origin;
  refused.stop(true);
  const selectionCases = [
    'selection-none', 'selection-controller-sole', 'selection-executor-sole', 'selection-controller-tie',
    'selection-controller-newer', 'selection-executor-newer', 'selection-controller-explicit',
    'selection-executor-explicit', 'selection-executor-explicit-missing', 'selection-executor-busy',
    'selection-executor-proof', 'selection-executor-context', 'selection-assertion',
    'selection-executor-refused', 'selection-executor-reset', 'selection-executor-timeout',
    'selection-invalid-schema', 'selection-invalid-mode', 'selection-invalid-json', 'selection-invalid-started',
    'selection-invalid-kind', 'selection-invalid-symlink',
  ];
  for (mode of selectionCases) {
    if (process.platform === 'win32' && ['selection-invalid-mode', 'selection-invalid-symlink'].includes(mode)) continue;
    await rm(autoController, { force: true });
    await rm(autoExecutor, { force: true });
    const explicit = mode.includes('-explicit');
    const selection = explicit ? mode.startsWith('selection-controller') ? 'controller' : 'executor' : 'auto';
    if (!['selection-none', 'selection-executor-sole'].includes(mode)) {
      const controllerStarted = mode === 'selection-controller-newer' ? '2026-03-01T00:00:00.000Z' : startedAt;
      await writeFile(autoController, mode === 'selection-executor-explicit' ? 'invalid' : JSON.stringify({ ...descriptor, startedAt: controllerStarted }), { mode: 0o600 });
    }
    if (!['selection-none', 'selection-controller-sole', 'selection-executor-explicit-missing'].includes(mode)) {
      const executorStarted = mode === 'selection-controller-tie' ? startedAt : '2026-02-01T00:00:00.000Z';
      const selected = { ...autoDescriptor, startedAt: executorStarted,
        ...(mode === 'selection-executor-refused' ? { baseUrl: refusedUrl }
          : mode === 'selection-executor-reset' ? { baseUrl: brokenUrl } : {}),
        ...(mode === 'selection-invalid-schema' ? { schemaVersion: 2 } : {}),
        ...(mode === 'selection-invalid-started' ? { startedAt: 'invalid' } : {}),
        ...(mode === 'selection-invalid-kind' ? { kind: undefined, workspaceDir: '/synthetic' } : {}) };
      await writeFile(autoExecutor, ['selection-invalid-json', 'selection-controller-explicit'].includes(mode)
        ? `{"${capability}` : JSON.stringify(selected), { mode: 0o600 });
      if (mode === 'selection-invalid-mode') await chmod(autoExecutor, 0o644);
      if (mode === 'selection-invalid-symlink') {
        await rm(autoExecutor);
        await symlink(cliRuntimeFile(gatewayRoot, 'executor'), autoExecutor);
      }
      if (mode === 'selection-executor-newer') await utimes(autoExecutor, new Date(0), new Date(0));
    }
    const assertion = mode === 'selection-assertion' ? ['--server', proxy.url.origin] : [];
    const args = ['--config-dir', autoRoot, '--runtime', selection, ...assertion, 'list', 'agents', '--json'];
    const expected = await run([process.execPath, 'legacy/cli/main.ts', ...args]);
    if (['selection-executor-refused', 'selection-executor-reset', 'selection-executor-timeout'].includes(mode)
      && (expected.status !== 3 || !expected.stderr.includes('No fallback was attempted')
        || expected.targetRequests.some(({ path }) => path === '/api/v1/cli/context'))) {
      throw new Error(`Failed executor discovery fell back or leaked credentials: ${JSON.stringify(expected)}`);
    }
    if (expected.stderr.includes(capability) || expected.targetRequests.some((request) =>
      (request as { path: string; bearer: string | null }).path === '/api/v1/runtime'
      && (request as { bearer: string | null }).bearer !== null)) {
      throw new Error(`Runtime selection leaked a capability in ${mode}`);
    }
    output.push(expected);
    await checkNativeSelection(autoRoot, args, expected);
  }
  const definition = JSON.stringify(scheduleDefinition);
  const scheduleCases = [
    ['schedule-list', 'list'], ['schedule-list-json', 'list', '--json'],
    ['schedule-show', 'show', scheduleId], ['schedule-history', 'history'],
    ['schedule-history-json', 'history', '--json'],
    ['schedule-create', 'create', '--definition', definition],
    ['schedule-update', 'update', scheduleId, '--expected-revision', '1', '--definition', definition],
    ['schedule-enable', 'enable', scheduleId, '--expected-revision', '1'],
    ['schedule-disable', 'disable', scheduleId, '--expected-revision', '1'],
    ['schedule-delete', 'delete', scheduleId, '--expected-revision', '1'],
    ['schedule-conflict', 'delete', scheduleId, '--expected-revision', '1'],
    ['schedule-executor-unavailable', 'delete', scheduleId, '--expected-revision', '1'],
    ['schedule-invalid-confirmation', 'delete', scheduleId, '--expected-revision', '1'],
    ['schedule-create-conflict', 'create', '--definition', definition, '--expected-revision', '0'],
    ['schedule-create-stdin', 'create', '--definition', '-', '--json'],
    ['schedule-create-stdin-invalid', 'create', '--definition', '-', '--json'],
    ['schedule-create-stdin-oversize', 'create', '--definition', '-', '--json'],
    ['schedule-update-executor-unavailable', 'update', scheduleId, '--expected-revision', '0', '--definition', JSON.stringify(newChatDefinition)],
    ['schedule-create-executor-unavailable', 'create', '--expected-revision', '0', '--definition', JSON.stringify(newChatDefinition)],
    ['schedule-enable-no-state', 'enable', scheduleId, '--expected-revision', '1'],
    ['schedule-disable-unconfirmed', 'disable', scheduleId, '--expected-revision', '1'],
    ['schedule-delete-retained', 'delete', scheduleId, '--expected-revision', '1'],
    ['schedule-list-unsafe', 'list'], ['schedule-read-failure', 'list'],
    ['schedule-history-deleted', 'history', scheduleId, '--limit', '2', '--json'],
    ['schedule-show-deleted', 'show', scheduleId],
    ...Array.from({ length: 8 }, (_, index) => [`schedule-create-malformed-${index}`, 'create', '--definition', definition, '--expected-revision', '1']),
    ...[400, 409, 500, 503].map((status) => [`schedule-delete-http-${status}`, 'delete', scheduleId, '--expected-revision', '1']),
    ...[400, 404, 422].map((status) => [`schedule-create-domain-${status}`, 'create', '--definition', definition, '--expected-revision', '0']),
  ];
  for (const [which, ...args] of scheduleCases) {
    mode = which!;
    const original = await run([...base, 'schedule', ...args]);
    const calls = original.targetRequests.filter(({ path }) => path.startsWith('/api/v1/scheduled-prompts'));
    const mutations = calls.filter(({ method }) => method !== 'GET');
    if (mode.includes('-stdin-') && (original.status !== 2 || original.targetRequests.length !== 0)) {
      throw new Error(`Invalid schedule stdin reached discovery: ${JSON.stringify(original)}`);
    }
    if (args.includes('--expected-revision') && (calls.length !== 1 || mutations.length !== 1)) {
      throw new Error(`Explicit schedule revision fetched a baseline or retried: ${JSON.stringify(original)}`);
    }
    if ((mode.includes('-malformed-') || ['schedule-enable-no-state', 'schedule-disable-unconfirmed', 'schedule-delete-retained'].includes(mode))
      && (original.status !== 3 || original.stdout || !original.stderr.includes('outcome is unknown'))) {
      throw new Error(`Schedule accepted an unconfirmed mutation: ${JSON.stringify(original)}`);
    }
    if (mode === 'schedule-history-deleted') {
      const result = JSON.parse(original.stdout);
      if (result.retention !== 'controller-process' || result.capacity !== 200
        || result.runLog.map(({ at }: { at: string }) => at).join(',') !== '2026-01-03T00:00:00.000Z,2026-01-02T00:00:00.000Z') {
        throw new Error(`Schedule retained the wrong history: ${JSON.stringify(original)}`);
      }
    }
    output.push(original);
    if (rust) {
      const actual = await run([...rust, 'schedule', ...args]);
      if (!sameApplication(actual, original)) {
        throw new Error(`Schedule command mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  const executorCases = [
    ['executor-list', 'list'], ['executor-list-json', 'list', '--json'], ['executor-show', 'show', executorId],
    ['executor-providers', 'providers'], ['executor-wait', 'wait', executorId, '--ready'],
    ['executor-connection', 'connection', executorId, '--json'],
    ['executor-create', 'create', '--direction', 'executor-connects', '--label', 'Synthetic', '--allow-controller-cli', 'true'],
    ['executor-update', 'update', executorId, '--label', 'Renamed', '--allow-executor-management', 'true'],
    ['executor-enable', 'enable', executorId], ['executor-disable', 'disable', executorId],
    ['executor-delete', 'delete', executorId], ['executor-conflict', 'delete', executorId], ['executor-unknown', 'delete', executorId],
    ['executor-assign', 'assign-provider', executorId, '--provider', 'synthetic'],
    ['executor-unassign', 'unassign-provider', executorId, '--provider', 'synthetic'],
    ['executor-list-malformed', 'list'], ['executor-list-bulk-offline', 'list'],
    ['executor-providers-malformed', 'providers'], ['executor-providers-duplicate', 'providers'],
    ['executor-providers-invalid-assignment', 'providers'],
    ['executor-wait-disabled', 'wait', executorId, '--ready'], ['executor-wait-missing', 'wait', executorId, '--ready'],
    ['executor-wait-timeout', 'wait', executorId, '--ready', '--timeout', '1'],
    ['executor-wait-transient', 'wait', executorId, '--ready'],
    ['executor-wait-denied', 'wait', executorId, '--ready'], ['executor-wait-replaced', 'wait', executorId, '--ready'],
    ['executor-wait-malformed', 'wait', executorId, '--ready'],
    ['executor-create-stdin', 'create', '--direction', 'controller-connects', '--label', 'Synthetic', '--connection-url', '-'],
  ];
  for (const [which, ...args] of executorCases) {
    mode = which!;
    const original = await run([...base, 'executor', ...args]);
    if (mode === 'executor-create-stdin') {
      const created = original.targetRequests.find(({ path, method }) => path === '/api/v1/executors' && method === 'POST');
      const request = JSON.parse(created?.body ?? '{}');
      if (original.status !== 0 || request.connectionUrl !== connection.connectionUrl || original.stdout.includes('secret=')) {
        throw new Error(`Executor credential escaped its connection field: ${JSON.stringify(original)}`);
      }
    }
    if (['executor-wait-transient', 'executor-wait-denied', 'executor-wait-replaced', 'executor-wait-malformed'].includes(mode)) {
      const reads = original.targetRequests.filter(({ path }) => path === '/api/v1/executors').length;
      if (mode === 'executor-wait-transient' ? reads !== 3 || original.status !== 0 : reads !== 1 || original.status === 0) {
        throw new Error(`Executor wait used the wrong recovery path: ${JSON.stringify(original)}`);
      }
    }
    output.push(original);
    if (rust) {
      const actual = await run([...rust, 'executor', ...args]);
      if (!sameApplication(actual, original)) {
        throw new Error(`Executor command mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  if (fullReference) {
    mode = 'executor-transport-reset';
    const args = ['executor', 'wait', executorId, '--ready', '--json'];
    const observe = async (argv: string[]) => {
      brokenMutations = [];
      const result = await run([...argv, ...args]);
      return { ...result, reads: brokenMutations.slice() };
    };
    await writeFile(descriptorPath, JSON.stringify({ ...descriptor, baseUrl: brokenUrl }));
    try {
      const original = await observe(base);
      if (original.status !== 0 || original.reads.join(',') !== 'GET,GET') {
        throw new Error(`Original executor wait did not recover after a transport reset: ${JSON.stringify(original)}`);
      }
      if (rust) {
        const actual = await observe(rust);
        if (!sameApplication(actual, original)) {
          throw new Error(`Executor wait did not recover after a transport reset: ${JSON.stringify({ expected: original, actual })}`);
        }
      }
    } finally {
      await writeFile(descriptorPath, JSON.stringify(descriptor));
    }
  }
  mode = 'executor-reserved-id';
  const expected = await run([process.execPath, join(import.meta.dir, 'executor-reserved-id.ts'), root, reservedExecutorId]);
  output.push(expected);
  if (rustHarness) {
    const actual = await run([rustHarness, 'probe-reserved-executor-id', root, reservedExecutorId]);
    if (!sameApplication(actual, expected)) {
      throw new Error(`Executor path mismatch: ${JSON.stringify({ expected, actual })}`);
    }
  }
  const target = documentTarget;
  const documentCases = [
    ['export-stdout', ['export', chatId, '--exclude', 'tool-calls']],
    ['export-file', ['export', chatId, '--exclude', 'tool-calls', '--output', target]],
    ['export-file-race', ['export', chatId, '--exclude', 'tool-calls', '--output', target]],
    ['export-refuse-existing', ['export', chatId, '--exclude', 'tool-calls', '--output', target]],
    ['export-file-force', ['export', chatId, '--exclude', 'tool-calls', '--output', target, '--force']],
    ['export-uncorrelated', ['export', chatId, '--exclude', 'tool-calls']],
    ...['export-validation', 'export-wrong-filters', 'export-invalid'].map((mode) => [mode, ['export', chatId, '--exclude', 'tool-calls']] as const),
    ['handoff-stdout', ['handoff', chatId, '--context-window-size', '131072']],
    ['handoff-file', ['handoff', chatId, '--output', target, '--context-window-size', '131072']],
    ['handoff-file-race', ['handoff', chatId, '--output', target, '--context-window-size', '131072']],
    ['handoff-refuse-existing', ['handoff', chatId, '--output', target, '--context-window-size', '131072']],
    ['handoff-file-force', ['handoff', chatId, '--output', target, '--context-window-size', '131072', '--force']],
    ...['handoff-validation', 'handoff-wrong-chat', 'handoff-wrong-window', 'handoff-invalid'].map((mode) =>
      [mode, ['handoff', chatId, '--context-window-size', '131072']] as const),
    ['read-json', ['read', chatId, '1', '--json']], ['read-human', ['read', chatId, '1']],
    ['read-paginated', ['read', chatId, '201', '--json']],
    ['read-sparse', ['read', chatId, '1', '-B', '0', '-A', '1', '--json']],
    ['read-tool-calls', ['read', chatId, '4', '--include', 'tool-calls', '--json']],
    ['read-tool-results', ['read', chatId, '5', '--include', 'tool-results', '--json']],
    ['read-filtered-anchor', ['read', chatId, '2']], ['read-retained-anchor', ['read', chatId, '2', '--include', 'reasoning']],
    ['read-stale', ['read', chatId, '1', '--transcript-view-id', 'old']], ['read-degraded', ['read', chatId, '1']],
    ['read-wrong-view', ['read', chatId, '1', '--transcript-view-id', 'synthetic-view']],
  ] as const;
  for (const [which, args] of documentCases) {
    mode = which;
    const withFile = args.some((argument) => argument === target);
    const observe = async (argv: string[]) => {
      if (withFile) {
        await rm(target, { force: true });
        if (mode.endsWith('-refuse-existing') || mode.endsWith('-force')) await writeFile(target, 'Existing bytes', { mode: 0o600 });
      }
      const result = await run(argv);
      if (!withFile) return result;
      return { ...result, file: (await readFile(target)).toString('base64'), permissions: (await stat(target)).mode & 0o777,
        temporaryFiles: (await readdir(root)).filter((entry) => entry.startsWith('.artifact.txt.')) };
    };
    const original = await observe([...base, ...args]);
    if (['export-validation', 'export-wrong-filters', 'export-invalid', 'handoff-validation', 'handoff-wrong-chat',
      'handoff-wrong-window', 'handoff-invalid', 'read-wrong-view'].includes(mode)
      && (original.stdout || original.status !== (mode.endsWith('-validation') ? 2 : 3))) {
      throw new Error(`Invalid or uncorrelated document unexpectedly succeeded: ${JSON.stringify(original)}`);
    }
    if (mode.endsWith('-refuse-existing')) {
      if (original.status !== 2 || original.targetRequests.some(({ path }) => path.endsWith('/export') || path.endsWith('/handoff-artifact'))
        || !('file' in original) || original.file !== btoa('Existing bytes')) {
        throw new Error(`Document preflight contacted the server or replaced the file: ${JSON.stringify(original)}`);
      }
    }
    if (mode.endsWith('-file-race') && (original.status !== 2 || !('file' in original)
      || original.file !== btoa('Other writer') || original.temporaryFiles.length)) {
      throw new Error(`Document race overwrote the winner or leaked a temporary file: ${JSON.stringify(original)}`);
    }
    if (mode === 'read-sparse' && (original.status !== 0
      || JSON.parse(original.stdout).messages.map(({ ordinal }: { ordinal: number }) => ordinal).join() !== '1,350')) {
      throw new Error(`Sparse history fixture did not cross the empty interval: ${JSON.stringify(original)}`);
    }
    if (mode.startsWith('read-tool-')) {
      if (original.status !== 0) throw new Error(`Read fixture did not reach formatting: ${JSON.stringify(original)}`);
      const kinds = JSON.parse(original.stdout).messages.map(({ message }: { message: { type: string } }) => message.type);
      const expected = mode === 'read-tool-results' ? 'tool-result' : 'bash-tool-use';
      if (!kinds.includes(expected) || kinds.includes(expected === 'tool-result' ? 'bash-tool-use' : 'tool-result')) {
        throw new Error(`Read fixture did not isolate tool calls and results: ${JSON.stringify(original)}`);
      }
    }
    output.push(original);
    if (rust) {
      const actual = await observe([...rust, ...args]);
      if (!sameApplication(actual, original)) {
        throw new Error(`Read or document mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  for (mode of ['executor-connection-file', 'executor-connection-existing', 'executor-connection-race']) {
    const args = ['executor', 'connection', executorId, '--output', credentialTarget];
    const observe = async (argv: string[]) => {
      await rm(credentialTarget, { force: true });
      if (mode === 'executor-connection-existing') await writeFile(credentialTarget, 'Other writer', { mode: 0o600 });
      const result = await run(argv);
      return { ...result, file: await readFile(credentialTarget, 'utf8'), permissions: (await stat(credentialTarget)).mode & 0o777,
        temporaryFiles: (await readdir(root)).filter((entry) => entry.startsWith('.connection.txt.')) };
    };
    const original = await observe([...base, ...args]);
    const success = mode === 'executor-connection-file';
    if (original.file !== (success ? `${connection.connectionUrl}\n` : 'Other writer')
      || original.stdout || original.stderr.includes('secret=') || original.temporaryFiles.length
      || original.status !== (success ? 0 : 2)
      || (!success && (!original.stderr.includes('choose a new output path') || original.stderr.includes('--force')))) {
      throw new Error(`Unexpected credential file publication: ${JSON.stringify(original)}`);
    }
    output.push(original);
    if (rust) {
      const actual = await observe([...rust, ...args]);
      if (!sameApplication(actual, original)) {
        throw new Error(`Credential file mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  for (mode of ['wait-complete', 'wait-pending', 'wait-missing', 'wait-restarted', 'wait-expired', 'wait-failed', 'wait-changed', 'wait-retry']) {
    const args = ['wait', chatId, '--turn', turnId, ...(mode === 'wait-failed' || mode === 'wait-pending' ? ['--json'] : [])];
    const original = await run([...base, ...args]);
    output.push(original);
    if (rust) {
      const actual = await run([...rust, ...args]);
      if (mode === 'wait-restarted') {
        checkRestartApplication(actual, original);
      } else if (!sameApplication(actual, original)) {
        throw new Error(`Wait command mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  if (fullReference) {
    mode = 'receipt-errors';
    const client = new GarconClient({ baseUrl: endpoint.url.origin, instanceId, endpointInstanceId: instanceId,
      defaultExecutorId: 'local', localCapability: capability, workspaceName: null, workspaceDir: null });
    for (const [turn, expected] of [['retry-seconds', 3000], ['retry-cap', 5000]] as const) {
      const error = await client.getTurnReceipt(chatId, turn).catch((error: unknown) => error);
      if (!(error instanceof GarconHttpError) || error.status !== 503 || error.retryAfterMs !== expected) {
        throw new Error(`Unexpected original receipt error: ${error}`);
      }
    }
    const brokenClient = new GarconClient({ baseUrl: brokenUrl, instanceId, endpointInstanceId: instanceId,
      defaultExecutorId: 'local', localCapability: capability, workspaceName: null, workspaceDir: null });
    const error = await brokenClient.getTurnReceipt(chatId, 'interrupted-body').catch((error: unknown) => error);
    if (!(error instanceof GarconTransportError)) throw new Error(`Original did not classify a broken body as transport: ${error}`);
    if (rustHarness) {
      const result = await run([rustHarness, 'probe-receipt-errors', root]);
      if (result.status !== 0) throw new Error(`Rust receipt error classification failed: ${JSON.stringify(result)}`);
    }
    brokenMutations = [];
    const tagsError = await brokenClient.setChatTags({ chatId, tags: [] }).catch((error: unknown) => error);
    if (!(tagsError instanceof GarconTransportError) || !tagsError.message.includes('no confirmed response')) {
      throw new Error(`Tag preflight hid its transport failure: ${tagsError}`);
    }
    const signal = AbortSignal.abort(new Error('Synthetic preflight cancellation'));
    const cancelled = await brokenClient.rebuildTranscriptSearch(signal).catch((error: unknown) => error);
    if (cancelled !== signal.reason) throw new Error(`Pre-cancelled maintenance was treated as submitted: ${cancelled}`);
    const mutation = await brokenClient.rebuildTranscriptSearch().catch((error: unknown) => error);
    if (!(mutation instanceof Error) || !mutation.message.includes('mutation outcome is unknown')) {
      throw new Error(`Broken mutation body was not classified as uncertain: ${mutation}`);
    }
    const expected = brokenMutations.join(',');
    if (expected !== 'GET /api/v1/chats/tags,POST /api/v1/chats/search/rebuild') {
      throw new Error(`Unexpected original preflight or mutation dispatch: ${expected}`);
    }
    if (rustHarness) {
      brokenMutations = [];
      const probe = await run([rustHarness, 'probe-mutations', root]);
      if (probe.status !== 0 || brokenMutations.join(',') !== expected) {
        throw new Error(`Rust preflight or mutation dispatch mismatch: ${JSON.stringify({ probe, brokenMutations })}`);
      }
    }
  }
  const consultCases = [
    ['consult-start', 'start'], ['consult-async', 'start-async'], ['consult-collision', 'start'],
    ['consult-start-json', 'start'], ['consult-async-json', 'start-async'], ['consult-resume-json', 'resume'],
    ['consult-resume', 'resume'], ['consult-handoff', 'resume'], ['consult-degraded', 'resume'], ['consult-retry', 'resume'], ['consult-fenced', 'resume'],
    ['consult-restarted', 'resume'], ['consult-uncertain', 'resume'], ['consult-title-rejected', 'resume'],
    ['consult-async-title-rejected', 'start-async'], ['consult-minimal', 'resume'], ['consult-same-agent', 'resume'],
    ['consult-held-catalog', 'resume'], ['consult-invalid-body', 'resume'],
    ['consult-failed', 'resume'], ['consult-retention-pressure', 'resume'],
    ['consult-tags-applied', 'resume'], ['consult-tags-not-applied', 'resume'], ['consult-tags-unknown', 'resume'],
  ] as const;
  for (const [which, verb] of consultCases) {
    mode = which;
    const args = verb === 'resume'
      ? [verb, chatId, ...(mode === 'consult-minimal' || mode.startsWith('consult-tags-')
        ? ['--tag', 'follow-up', '--message-style', 'error']
        : ['--model', 'synthetic-model', '--tag', 'cli', '--tag', 'review']),
        '--title', 'Synthetic title',
        ...(mode === 'consult-handoff' ? ['--agent', 'synthetic-agent'] : mode === 'consult-same-agent' ? ['--agent', 'codex'] : []),
        'Synthetic prompt']
      : [verb, '--cwd', root, '--agent', 'codex', '--model', 'synthetic-model', '--tag', 'review', '--title', 'Synthetic title', 'Synthetic prompt'];
    if (mode.endsWith('-json')) args.push('--json');
    const original = await run([...base, ...args]);
    if (mode === 'consult-held-catalog' && original.status !== 0) {
      throw new Error(`Consultation lost the owning executor or epoch: ${JSON.stringify(original)}`);
    }
    if (mode === 'consult-invalid-body' && (original.status !== 0
      || original.targetRequests.filter(({ path }) => path === '/api/v1/chats/run').length !== 2)) {
      throw new Error(`Consultation did not recover a truncated response body: ${JSON.stringify(original)}`);
    }
    const runRequest = original.targetRequests.find(({ path }) => path === '/api/v1/chats/run');
    if (mode === 'consult-minimal' || mode === 'consult-same-agent' || mode.startsWith('consult-tags-')) {
      const submitted = JSON.parse(runRequest?.body ?? '{}');
      if (mode === 'consult-same-agent' ? submitted.expectedAgentId !== 'codex' || !!submitted.handoff
        : submitted.permissionFallbackPolicy !== 'require-explicit-bypass' || !!submitted.model || !!submitted.expectedAgentId
          || submitted.tagsToAdd?.join() !== 'follow-up' || submitted.userMessagePresentation?.style !== 'error') {
        throw new Error(`Unexpected resume admission: ${JSON.stringify(original)}`);
      }
    }
    if (verb === 'start-async' && original.targetRequests.some(({ path }) => path === '/api/v1/chats/turn-receipt')) {
      throw new Error(`Asynchronous start read a receipt: ${JSON.stringify(original)}`);
    }
    if (mode === 'consult-failed' && (original.status !== 1 || original.stdout.includes('Synthetic done'))) {
      throw new Error(`Consultation exposed failed output: ${JSON.stringify(original)}`);
    }
    if (mode === 'consult-retention-pressure' && !original.stderr.includes('server retention pressure')) {
      throw new Error(`Consultation obscured retention pressure: ${JSON.stringify(original)}`);
    }
    output.push(original);
    if (rust) {
      const actual = await run([...rust, ...args]);
      if (mode === 'consult-restarted') {
        checkRestartApplication(actual, original,
          `transport recovery: the command for chat ${chatId} may have been accepted; recovery stopped: Garcon restarted; start a new CLI invocation (HTTP 409, CLI_CONTROLLER_CHANGED)\n`);
      } else if (!sameApplication(actual, original)) {
        throw new Error(`Consultation mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  for (const cwd of ['/synthetic-only/../project', 'C:\\Remote\\project', '\\\\server\\share\\project']) {
    mode = 'consult-cross-executor-path';
    const args = ['start-async', '--agent', 'codex', '--model', 'synthetic-model', '--executor', executorId, '--cwd', cwd, 'Synthetic prompt'];
    const original = await run([...base, ...args]);
    const submitted = JSON.parse(original.targetRequests.find(({ path }) => path === '/api/v1/chats/start')?.body ?? '{}');
    if (original.status !== 0 || submitted.projectPath !== cwd || submitted.executorId !== executorId) {
      throw new Error(`Cross-executor launch rewrote the remote path: ${JSON.stringify(original)}`);
    }
    if (rust) {
      const actual = await run([...rust, ...args]);
      if (!sameApplication(actual, original)) {
        throw new Error(`Remote path mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  for (mode of ['fork-plain', 'fork-collision', 'fork-conflict', 'fork-unknown', 'fork-wrong-source',
    'fork-run', 'fork-async', 'fork-run-recover', 'fork-run-collision', 'fork-run-wrong-lineage', 'fork-empty']) {
    const args = [mode === 'fork-async' ? 'fork-async' : 'fork', chatId,
      ...(mode.startsWith('fork-run') || mode === 'fork-async' ? ['Synthetic fork prompt'] : []),
      ...(['fork-plain', 'fork-collision', 'fork-run-collision'].includes(mode) ? ['--allow-handoff-fork'] : []),
      ...(mode === 'fork-empty' ? ['-'] : [])];
    const original = await run([...base, ...args]);
    const requests = original.targetRequests.filter((entry) => entry.path === '/api/v1/chats/fork' || entry.path === '/api/v1/chats/fork-run');
    if (mode.endsWith('-collision')) {
      if (original.status !== 0 || requests.length !== 2) throw new Error(`Expected a successful fork after a collision: ${JSON.stringify(original)}`);
      const [first, second] = requests.map((entry) => JSON.parse(entry.body));
      if (!first.allowHandoffFork || !second.allowHandoffFork || first.sourceChatId !== chatId
        || second.sourceChatId !== chatId || first.chatId === second.chatId
        || (mode === 'fork-run-collision' && (first.clientRequestId === second.clientRequestId || first.clientMessageId === second.clientMessageId))) {
        throw new Error(`Fork did not preserve consent and allocate fresh identities: ${JSON.stringify(original)}`);
      }
    }
    if ((mode === 'fork-conflict' && (requests.length !== 1 || original.status === 0))
      || (mode === 'fork-empty' && (original.targetRequests.length || original.status !== 2))) {
      throw new Error(`Fork fixture did not reach the intended rejection: ${JSON.stringify(original)}`);
    }
    if (mode === 'fork-run-wrong-lineage' && (requests.length !== 3 || original.status !== 3 || original.stdout
      || requests.some(({ body }) => body !== requests[0]?.body))) {
      throw new Error(`Fork run accepted conflicting lineage or changed identity: ${JSON.stringify(original)}`);
    }
    output.push(original);
    if (rust) {
      const actual = await run([...rust, ...args]);
      if (!sameApplication(actual, original)) {
        throw new Error(`Fork command mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  const steerRejections = ['STEER_NOT_DELIVERED', 'STEER_TURN_NOT_STEERABLE', 'STEER_PROVIDER_REJECTED',
    'SERVER_SHUTTING_DOWN', 'STEER_CAPACITY_EXHAUSTED', 'VALIDATION_FAILED', 'INVALID_AUTH', 'SESSION_NOT_FOUND',
    'STEER_TURN_UNAVAILABLE'];
  for (mode of ['control-run', 'control-run-no-steer', 'control-busy', 'control-busy-500', 'control-agent-mismatch',
    'control-steer', 'control-steer-definite', 'control-steer-ambiguous', 'control-flip', 'control-exhausted',
    ...steerRejections.map((code) => `control-steer-rejected-${code}`),
    'control-stop', 'control-stop-idle', 'control-stop-failed', 'control-stop-recover',
    'control-stop-malformed-outcome', 'control-stop-malformed-control', 'control-stop-replaced',
    'control-steer-uncertain', 'control-permission', 'control-permission-unknown', 'control-permission-recover', 'control-permission-stale',
    'control-permission-invalid', 'control-permission-not-delivered', 'control-permission-answer',
    'control-permission-answer-text', 'control-permission-answer-invalid']) {
    const args = mode.startsWith('control-permission')
      ? [...(mode.startsWith('control-permission-answer')
          ? ['permission-answer', chatId, 'permission-1', '--answers', '[{"questionId":"q","selectedOptionIds":[],"text":"Synthetic answer"}]']
          : ['permission-decision', chatId, 'permission-1', mode === 'control-permission-invalid' ? 'allow' : 'deny']),
        '--run', 'run-1', '--server-instance', instanceId, ...(mode.endsWith('-text') ? [] : ['--json'])]
      : mode.startsWith('control-stop') ? ['stop', chatId, '--json'] : ['resume-async', chatId, 'Synthetic follow-up',
        ...(!['control-busy', 'control-run-no-steer'].includes(mode) ? ['--allow-steer', '--json'] : []),
        ...(mode === 'control-flip' ? ['--message-style', 'info', '--message-title', 'Synthetic context'] : [])];
    const original = await run([...base, ...args]);
    const checkTransitionDelay = () => {
      if (mode === 'control-exhausted' && (controlRouteTimes.length !== 3
        || controlRouteTimes.some((time, index) => index > 0 && time - controlRouteTimes[index - 1]! < 49))) {
        throw new Error(`Expected a 50 ms wait before each safe route switch: ${JSON.stringify(controlRouteTimes)}`);
      }
    };
    checkTransitionDelay();
    if (mode === 'control-permission-recover' || mode === 'control-permission-stale') {
      const requests = original.targetRequests.filter(({ path }) => path === '/api/v1/chats/permissions/decision');
      const retry = mode === 'control-permission-recover';
      if (original.status !== (retry ? 0 : 3) || requests.length !== (retry ? 2 : 1)
        || (retry && (requests[0]?.body !== requests[1]?.body || JSON.parse(original.stdout).status !== 'duplicate'))) {
        throw new Error(`Permission recovery did not retain its exact identity: ${JSON.stringify(original)}`);
      }
    }
    if (mode.startsWith('control-stop-malformed-') || mode === 'control-stop-recover') {
      const malformed = mode.startsWith('control-stop-malformed-');
      const sent = original.targetRequests.filter(({ path }) => path === '/api/v1/chats/stop');
      if (sent.length !== (malformed ? 3 : 2) || original.status !== (malformed ? 3 : 0)
        || sent.some(({ body }) => body !== sent[0]?.body)) {
        throw new Error(`Stop did not recover with the original identity: ${JSON.stringify(original)}`);
      }
    }
    if (mode === 'control-stop-replaced' && (original.status !== 3 || !original.stderr.includes('may have been accepted')
      || original.targetRequests.filter(({ path }) => path === '/api/v1/chats/stop').length !== 1)) {
      throw new Error(`Stop replayed against a replacement runtime: ${JSON.stringify(original)}`);
    }
    const routes = original.targetRequests.filter((entry) => ['/api/v1/chats/run', '/api/v1/chats/steer'].includes(entry.path));
    const delivered = routes.map(({ path }) => path.split('/').at(-1)).join(',');
    const expected = mode === 'control-flip' || mode === 'control-exhausted' ? 'run,steer,run'
      : mode === 'control-steer-uncertain' ? 'run,steer,steer'
      : mode === 'control-steer-ambiguous' ? 'run,steer,steer,steer'
      : mode.startsWith('control-steer') ? 'run,steer' : mode.startsWith('control-stop') || mode.startsWith('control-permission') ? ''
      : mode === 'control-busy-500' ? 'run,run,run' : 'run';
    if (delivered !== expected) throw new Error(`Expected ${expected}, exercised ${delivered}: ${JSON.stringify(original)}`);
    if (mode === 'control-flip') {
      const [run, steer, retried] = routes.map((request) => request.body);
      if (!run || !steer || run !== retried
        || JSON.parse(run).clientRequestId === JSON.parse(steer).clientRequestId
        || JSON.parse(run).clientMessageId === JSON.parse(steer).clientMessageId
        || JSON.stringify(JSON.parse(run).userMessagePresentation) !== JSON.stringify(JSON.parse(steer).userMessagePresentation)
        || JSON.parse(steer).userMessagePresentation?.title !== 'Synthetic context') {
        throw new Error(`Route switch did not preserve request identity and presentation: ${JSON.stringify(original)}`);
      }
    }
    output.push(original);
    if (rust) {
      const actual = await run([...rust, ...args]);
      checkTransitionDelay();
      if (mode === 'control-stop-replaced') {
        checkRestartApplication(actual, original,
          `transport recovery: the stop command for chat ${chatId} may have been accepted; recovery stopped: Garcon restarted; start a new CLI invocation (HTTP 409, CLI_CONTROLLER_CHANGED)\n`);
      } else if (!sameApplication(actual, original)) {
        throw new Error(`Control command mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  const questionShapes = ['options', 'text', 'text-options', 'notes', 'all', 'empty', 'mixed-options', 'mixed-text'];
  for (mode of ['status-missing', 'gateway-status-missing', 'status-json', 'status-degraded', 'status-invalid', 'status-wrong-instance', 'status-permission',
    'gateway-status-permission', 'status-question', 'status-render-messages', 'status-render-queue',
    ...questionShapes.flatMap((shape) => [`controller-status-question-${shape}`, `gateway-status-question-${shape}`])]) {
    const executor = mode.startsWith('gateway-');
    const templates = mode.includes('-status-question-');
    const args = ['status', chatId, ...(mode === 'status-json' ? ['--json'] : []),
      ...(mode === 'status-render-messages' ? ['--messages', '11']
        : mode.endsWith('status-permission') || mode === 'status-question' || templates ? ['--messages', '0'] : [])];
    const connection = ['--config-dir', executor ? gatewayRoot : root, '--runtime', executor ? 'executor' : 'controller'];
    const original = await run([process.execPath, 'legacy/cli/main.ts', ...connection, ...args]);
    const snapshotReads = original.targetRequests.filter(({ path }) => path === '/api/v1/chats/snapshot');
    const status = mode.endsWith('status-missing') ? 2 : ['status-invalid', 'status-wrong-instance'].includes(mode) ? 3 : 0;
    if (snapshotReads.length !== 1 || !snapshotReads[0]?.query.includes(`chatId=${chatId}`)
      || original.status !== status
      || (templates && (!original.stdout.includes('command template:') || original.stdout.includes('allow command:')))) {
      throw new Error(`Status fixture did not exercise the expected snapshot: ${JSON.stringify(original)}`);
    }
    output.push(original);
    if (rustBinary) {
      const actual = await run([rustBinary, ...connection, ...args]);
      if (!sameApplication(actual, original)) {
        throw new Error(`Status command mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  const ticketRetry = ['--request-id', ticketRequest, '--expected-store-id', ticketStore];
  const ticketEdit = ['G-1', '--expected-revision', '1', ...ticketRetry];
  const ticketComment = ['--comment-id', '33333333-3333-4333-8333-333333333333'];
  const ticketLink = ['--target-id', 'G-2', '--target-revision', '1', '--link-kind', 'related'];
  const ticketCases = [
    ['ticket-list', 'list', '--assignee', 'user:name:team', '--query', '%_&', '--before-number', '9', '--expected-collection-revision', '1', '--json'],
    ...['unassigned', 'user:\u00e9:team', `chat:${chatId}`].map((assignee) =>
      ['ticket-assignee', 'list', '--assignee', assignee, '--json']),
    ['ticket-read', 'read', 'G-1', '--include-description', 'false', '--comment-limit', '1', '--before-comment-sequence', '2', '--expected-collection-revision', '1'],
    ['ticket-history', 'history', 'G-1', '--before-sequence', '2'],
    ['ticket-create', 'create', '--title', 'Synthetic task', '--cwd', root, '--description', 'Synthetic body', '--json'],
    ['ticket-stdin', 'create', '--title', 'Synthetic task', '--cwd', root, '--stdin', '--json'],
    ['ticket-retry', 'create', '--title', 'Synthetic task', '--project', 'Release', '--description', 'Synthetic body', ...ticketRetry, '--json'],
    ['ticket-update', 'update', ...ticketEdit, '--patch', '{"title":"Synthetic renamed task"}'],
    ['ticket-claim', 'claim', ...ticketEdit], ['ticket-release', 'release', ...ticketEdit],
    ['ticket-close', 'close', ...ticketEdit, '--resolution', 'done', '--comment', 'Synthetic closure'],
    ['ticket-reopen', 'reopen', ...ticketEdit],
    ['ticket-comment', 'comment', 'G-1', ...ticketRetry, '--body', 'Synthetic comment'],
    ['ticket-comment-edit', 'comment-edit', ...ticketEdit, ...ticketComment, '--body', 'Synthetic edited comment'],
    ['ticket-comment-delete', 'comment-delete', ...ticketEdit, ...ticketComment],
    ['ticket-link', 'link', ...ticketEdit, ...ticketLink], ['ticket-unlink', 'unlink', ...ticketEdit, ...ticketLink],
    ['ticket-unknown', 'claim', ...ticketEdit], ['ticket-conflict', 'claim', ...ticketEdit],
    ['ticket-wrong-store', 'claim', ...ticketEdit], ['ticket-wrong-target', 'claim', ...ticketEdit],
    ['ticket-bad-stdin', 'comment', 'G-1', '--stdin', ...ticketRetry],
    ['ticket-encoded-limit', 'comment', 'G-1', '--stdin', ...ticketRetry],
    ...[408, 425, 429, 500, 502, 503, 504].map((status) => [`ticket-ambiguous-${status}`, 'comment', 'G-1',
      '--body', 'Synthetic comment', ...ticketRetry]),
  ] as const;
  for (const [which, ...args] of ticketCases) {
    mode = which;
    const original = await run([...base, 'ticket', ...args]);
    if (mode === 'ticket-assignee' && (original.status !== 0 || new URLSearchParams(original.targetRequests
      .find(({ path }) => path === '/api/v1/tickets')?.query).get('assignee') !== args[2])) {
      throw new Error(`Ticket assignee did not round trip: ${JSON.stringify(original)}`);
    }
    if (mode.startsWith('ticket-ambiguous-') || mode === 'ticket-wrong-target' || mode === 'ticket-wrong-store') {
      if (original.status !== 3 || original.stdout || !original.stderr.includes('Save not confirmed')
        || original.targetRequests.filter(({ method }) => method === 'POST').length !== 1) {
        throw new Error(`Ticket uncertainty lost its retry identity or was retried: ${JSON.stringify(original)}`);
      }
    }
    if (['ticket-bad-stdin', 'ticket-encoded-limit'].includes(mode)
      && (original.status !== 2 || original.stdout || original.targetRequests.some(({ method }) => method === 'POST'))) {
      throw new Error(`Invalid ticket body reached submission: ${JSON.stringify(original)}`);
    }
    if (['ticket-create', 'ticket-stdin', 'ticket-retry'].includes(mode)) {
      const domainCalls = original.targetRequests.filter(({ path }) => path.startsWith('/api/v1/tickets/'));
      const expected = mode === 'ticket-retry' ? 'mutate' : 'bootstrap,project-default,mutate';
      if (domainCalls.map(({ path }) => path.split('/').at(-1)).join(',') !== expected) {
        throw new Error(`Ticket project and identity were not frozen before submission: ${JSON.stringify(original)}`);
      }
    }
    output.push(original);
    if (rust) {
      const actual = await run([...rust, 'ticket', ...args]);
      if (!sameApplication(actual, original)) {
        throw new Error(`Ticket command mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  const chatCases = [
    ['list-agents', 'list', 'agents'], ['list-providers', 'list', 'providers', '--json'],
    ['list-endpoints', 'list', 'endpoints', '--provider', 'synthetic'],
    ['list-models', 'list', 'models', '--agent', 'codex', '--json'],
    ['list-permissions', 'list', 'permissions', '--agent', 'codex'],
    ['list-reasoning', 'list', 'reasoning-efforts', '--agent', 'codex', '--json'],
    ['list-preambles', 'list', 'preambles', '--json'],
    ['list-preambles', 'list', 'preambles'],
    ['list-preambles-malformed', 'list', 'preambles', '--json'],
    ...['agents', 'models'].map((resource) => [`list-no-execution-policy-${resource}`, 'list', resource, '--agent', 'codex']),
    ['list-selection-label', 'list', 'models', '--agent', 'codex'],
    ['list-selection-label-json', 'list', 'models', '--agent', 'codex', '--json'],
    ...['providers', 'endpoints', 'models'].flatMap((resource) => ['synthetic', 'Synthetic'].map((provider) =>
      [`list-provider-${provider}-${resource}`, 'list', resource, '--provider', provider, '--agent', 'codex', '--json'])),
    ...['providers', 'endpoints', 'models'].map((resource) =>
      [`list-duplicate-provider-${resource}`, 'list', resource, '--provider', 'Synthetic', '--agent', 'codex']),
    ...['Synthetic', 'missing', 'synthetic'].map((provider) =>
      [`list-provider-order-${provider}`, 'list', 'models', '--provider', provider, '--agent', 'codex']),
    ...['providers', 'endpoints'].map((resource) =>
      [`list-provider-incompatible-${resource}`, 'list', resource, '--provider', 'incompatible', '--agent', 'codex']),
    ['chats-human', 'chats'], ['chats-json', 'chats', '--filter', `id:${chatId}`, '--json'],
    ['chats-malformed', 'chats', '--json'],
    ['search-human', 'search', 'synthetic', '--snippets', '1'], ['search-json', 'search', 'synthetic', '--json'],
    ['search-filter', 'search', 'synthetic', '--filter', `id:${chatId}`],
    ['search-parent-dates', 'search', 'synthetic', '--filter', 'parent:1785337200123457 created-before:2026-09-02 updated-after:2026-09-02'],
    ['search-candidate-limit', 'search', 'synthetic', '--filter', 'project:/garcon'],
    ['search-literal', 'search', '#731'], ['search-unsafe', 'search', '"synthetic phrase"'],
    ['search-unsafe-json', 'search', '"synthetic phrase"', '--json'],
    ['search-empty', 'search', 'synthetic'], ['search-empty-positive', 'search', 'synthetic'],
    ['search-coverage', 'search', '#731'], ['search-stale', 'search', 'synthetic'], ['search-unavailable', 'search', 'synthetic'],
    ['search-offset', 'search', 'synthetic', '--offset', '2'], ['search-timeout', 'search', 'synthetic'],
    ['search-disabled', 'search', 'synthetic'], ['search-status', 'transcript-search', 'status'],
    ['search-wrong-offset', 'search', 'synthetic', '--json'], ['search-wrong-query', 'search', 'synthetic', '--json'],
    ['search-validation', 'search', 'synthetic'],
    ['search-bad-status', 'transcript-search', 'status'], ['search-bad-rebuild', 'transcript-search', 'rebuild'],
    ['search-bad-enable', 'transcript-search', 'enable'],
    ['search-status-json', 'transcript-search', 'status', '--json'],
    ['search-rebuild', 'transcript-search', 'rebuild'], ['search-rebuild-json', 'transcript-search', 'rebuild', '--json'],
    ['search-enable', 'transcript-search', 'enable'],
    ['search-disable', 'transcript-search', 'disable', '--json'],
    ['lookup-found', 'lookup-native-session', 'synthetic-native-id', '--agent', 'codex'],
    ['lookup-missing', 'lookup-native-session', 'synthetic-native-id'],
    ...['lookup-ambiguous', 'lookup-unsupported', 'lookup-auth', 'lookup-invalid-missing', 'lookup-invalid-short',
      'lookup-invalid-type'].map((mode) => [mode, 'lookup-native-session', 'synthetic-native-id']),
    ['metadata-pin', 'pin', chatId], ['metadata-unpin', 'unpin', chatId, '--json'],
    ['metadata-pin-unchanged', 'pin', chatId, '--json'],
    ['metadata-archive', 'archive', chatId], ['metadata-unarchive', 'unarchive', chatId, '--json'],
    ['metadata-parent', 'set-parent', chatId, '1785337200123457'], ['metadata-clear-parent', 'set-parent', chatId, '--clear'],
    ['metadata-rename', 'rename', chatId, 'Synthetic title', '--json'],
    ['metadata-rename-unsafe', 'rename', chatId, unsafeTitle],
    ['metadata-rename-unsafe-json', 'rename', chatId, unsafeTitle, '--json'],
    ['metadata-tags', 'set-tags', chatId, '--tag', 'cli', '--tag', 'review'], ['metadata-wrong-tags', 'set-tags', chatId, '--clear'],
    ['metadata-row', 'add-row', chatId, '--type', 'info', '--markdown', '--collapsible', '--title', 'Synthetic title', 'Synthetic row'],
    ['metadata-row-empty', 'add-row', chatId, '--type', 'info', '-'],
    ['metadata-row-custom', 'add-row', chatId, '--color', '7c3aed,c4b5fd', '--markdown', '--json', '**Synthetic row**'],
    ['metadata-row-stale', 'add-row', chatId, '--type', 'notice', 'Synthetic row'],
    ['metadata-row-recover', 'add-row', chatId, '--type', 'notice', '--json', 'Synthetic row'],
  ] as const;
  for (const [which, ...args] of chatCases) {
    mode = which;
    const original = await run([...base, ...args]);
    const searchRequest = original.targetRequests.find(({ path }) => path === '/api/v1/chats/search');
    if (mode === 'list-preambles' && (original.status !== 0 || original.targetRequests.some(({ path }) => path === '/api/v1/models')
      || !original.stdout.includes('3502b645-222b-49d2-ac39-1c91f9fb1174'))) {
      throw new Error(`Preamble listing used the model catalog or lost the ID: ${JSON.stringify(original)}`);
    }
    if (['list-models', 'list-permissions', 'list-reasoning'].includes(mode)) {
      const catalogQuery = original.targetRequests.find(({ path }) => path === '/api/v1/models')?.query;
      if (original.status !== 0 || new URLSearchParams(catalogQuery).get('agent') !== (mode === 'list-models' ? 'codex' : null)) {
        throw new Error(`Wrong catalog scope: ${JSON.stringify(original)}`);
      }
    }
    if (mode.startsWith('list-provider-order-')) {
      const diagnostic = mode.endsWith('-Synthetic') ? 'ambiguous'
        : mode.endsWith('-missing') ? 'unknown API provider' : 'does not accept API provider endpoints';
      if (original.status !== 2 || !original.stderr.includes(diagnostic)) {
        throw new Error(`Catalog resolved a provider in the wrong order: ${JSON.stringify(original)}`);
      }
    }
    if (['list-preambles-malformed', 'chats-malformed', 'search-wrong-offset', 'search-wrong-query', 'search-bad-status',
      'search-bad-rebuild', 'search-bad-enable', 'lookup-auth', 'lookup-invalid-missing', 'lookup-invalid-short', 'lookup-invalid-type'].includes(mode)
      && (original.status !== 3 || original.stdout)) {
      throw new Error(`Invalid CLI reply was not rejected: ${JSON.stringify(original)}`);
    }
    if (mode === 'metadata-row' && (original.status !== 0 || original.stdout.includes('Synthetic row')
      || original.stdout.includes('Synthetic title') || !original.stdout.includes('disclosure: collapsed'))) {
      throw new Error(`Unexpected row acknowledgement: ${JSON.stringify(original)}`);
    }
    if (mode === 'metadata-row-empty' && (original.status !== 2 || original.targetRequests.length !== 0)) {
      throw new Error(`Empty row reached discovery: ${JSON.stringify(original)}`);
    }
    if (mode === 'metadata-row-stale') {
      const calls = original.targetRequests.filter(({ path }) => path === '/api/v1/chats/rows').map(({ method }) => method);
      if (original.status === 0 || calls.join(',') !== 'GET,POST') {
        throw new Error(`Rejected row refreshed its target or retried: ${JSON.stringify(original)}`);
      }
    }
    if (mode === 'search-candidate-limit' && (searchRequest || original.status !== 2 || !original.stderr.includes('10000 or fewer'))) {
      throw new Error(`Search exceeded its candidate bound: ${JSON.stringify(original)}`);
    }
    if (mode === 'search-parent-dates' || mode === 'search-human') {
      const candidates = JSON.parse(searchRequest?.body ?? '{}').chatIds;
      if (JSON.stringify(candidates) !== JSON.stringify(mode === 'search-parent-dates' ? [chatId] : undefined)) {
        throw new Error(`Unexpected search candidates: ${JSON.stringify(original)}`);
      }
    }
    if (['search-literal', 'search-unsafe', 'search-unsafe-json', 'search-empty', 'search-empty-positive',
      'search-coverage', 'search-stale'].includes(mode) && original.status !== 0) {
      throw new Error(`Search fixture did not reach formatting: ${JSON.stringify(original)}`);
    }
    output.push(original);
    if (rust) {
      const actual = await run([...rust, ...args]);
      if (!sameApplication(actual, original)) {
        throw new Error(`Chat operation mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  if (rust) {
    const row = [...rust, 'add-row', chatId, '--type', 'notice', 'Synthetic row'];
    for (const [name, posts, refusal, uncertain] of [
      ['metadata-row-busy-first', 1, 'TRANSCRIPT_WORK_BUSY', false],
      ['metadata-row-busy-during-recovery', 2, 'TRANSCRIPT_WORK_BUSY', true],
      ['metadata-row-busy-wrong-status', 2, null, false],
      ['metadata-row-shutdown-first', 1, 'SERVER_SHUTTING_DOWN', false],
      ['metadata-row-shutdown-during-recovery', 2, 'SERVER_SHUTTING_DOWN', true],
    ] as const) {
      mode = name;
      const result = await run(row);
      const sent = result.targetRequests.filter(({ path, method }) => path === '/api/v1/chats/rows' && method === 'POST');
      if (sent.length !== posts || (result.status === 0) !== (refusal === null)
        || (refusal && !result.stderr.includes(`HTTP 503, ${refusal}`))
        || result.stderr.includes('may have been accepted; recovery stopped') !== uncertain) {
        throw new Error(`Wrong add-row capacity disposition: ${JSON.stringify(result)}`);
      }
    }
    mode = 'search-rebuild-row-busy-code';
    const result = await run([...rust, 'transcript-search', 'rebuild']);
    if (result.status === 0 || !result.stderr.includes('mutation outcome is unknown')) {
      throw new Error(`Add-row refusal changed unrelated mutation recovery: ${JSON.stringify(result)}`);
    }
  }
  for (const [role, categories] of [['user', ''], ['assistant', 'reasoning'], ['tool', 'tools,permissions'], ['system', 'handoffs']]) {
    mode = `search-role-${role}`;
    const executor = role === 'tool';
    const connection = ['--config-dir', executor ? gatewayRoot : root, '--runtime', executor ? 'executor' : 'controller'];
    const args = [...connection, 'search', 'synthetic'];
    const original = await run([process.execPath, 'legacy/cli/main.ts', ...args]);
    const hint = original.stdout.split('\n').find((line) => line.startsWith('  read: '));
    const expectedRoot = executor ? '<root>/gateway' : '<root>';
    const expectedHint = `  read: garcon-cli --config-dir '${expectedRoot}' --runtime '${executor ? 'executor' : 'controller'}' read '${chatId}' '${executor ? '4' : '2'}' --transcript-view-id 'synthetic-view'`
      + (categories ? ` --include '${categories}'` : '');
    if (original.status !== 0 || hint !== expectedHint) throw new Error(`Unexpected search read hint: ${JSON.stringify(original)}`);
    output.push(original);
    if (rustBinary) {
      const actual = await run([rustBinary, ...args]);
      if (!sameApplication(actual, original)) {
        throw new Error(`Search read hint mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
    if (role === 'assistant' || role === 'tool') {
      const readArgs = [...connection, 'read', chatId, executor ? '4' : '2', '--transcript-view-id', 'synthetic-view',
        '--include', categories, '--json'];
      const original = await run([process.execPath, 'legacy/cli/main.ts', ...readArgs]);
      if (original.status !== 0 || JSON.parse(original.stdout).anchorOrdinal !== (executor ? 4 : 2)) {
        throw new Error(`Search hint could not read the hidden anchor: ${JSON.stringify(original)}`);
      }
      output.push(original);
      if (rustBinary) {
        const actual = await run([rustBinary, ...readArgs]);
        if (!sameApplication(actual, original)) {
          throw new Error(`Search anchor mismatch: ${JSON.stringify({ expected: original, actual })}`);
        }
      }
    }
  }
  if (fullReference) {
    if (rustBinary && !rustHarness) throw new Error('The native maintenance check requires its IPC test harness');
    const [left, right] = await Promise.allSettled([
      observeMaintenanceDeadline(base.slice(0, 2)),
      rustBinary ? observeMaintenanceDeadline([rustBinary], rustHarness) : undefined,
    ]);
    if (left.status === 'rejected') throw left.reason;
    if (right.status === 'rejected') throw right.reason;
    const [original, actual] = [left.value, right.value];
    if (original.status !== 0 || (actual && JSON.stringify(original) !== JSON.stringify(actual))) {
      throw new Error(`Search maintenance acquired an ordinary request deadline: ${JSON.stringify({ expected: original, actual })}`);
    }
  }
  const mutations = [
    ['rename', chatId, 'Synthetic title'], ['pin', chatId], ['archive', chatId], ['set-tags', chatId, '--tag', 'review'],
    ['set-parent', chatId, '--clear'], ['transcript-search', 'enable'], ['transcript-search', 'rebuild'],
  ];
  const mutationReplies = [
    'invalid-json', 'invalid-result', 'proxy-failure', 'internal-error', 'validation', 'denied', 'changed', 'busy', 'unavailable',
  ];
  for (const args of mutations) {
    for (const response of mutationReplies) {
      mode = `one-shot-${args[0]}-${response}`;
      const original = await run([...base, ...args]);
      output.push(original);
      const unknown = mutationReplies.indexOf(response) < 4;
      if (original.status === 0 || original.stdout !== ''
        || original.stderr.includes('mutation outcome is unknown') !== unknown
        || original.targetRequests.filter((request) => (request as { method: string }).method !== 'GET').length !== 1) {
        throw new Error(`One-shot mutation fixture did not reach the requested behavior: ${JSON.stringify(original)}`);
      }
      if (rust) {
        const actual = await run([...rust, ...args]);
        if (!sameApplication(actual, original)) {
          throw new Error(`One-shot mutation mismatch: ${JSON.stringify({ expected: original, actual })}`);
        }
      }
    }
  }
  if (fullReference && process.platform !== 'win32') {
    const interruptCases = [
      { name: 'fork', args: ['fork', chatId], path: '/api/v1/chats/fork', method: 'POST', diagnosis: 'may have reached Garcon as chat <target>' },
      { name: 'row', args: ['add-row', chatId, '--type', 'notice', 'Synthetic row'], path: '/api/v1/chats/rows', method: 'POST',
        diagnosis: 'add-row command may have reached Garcon' },
      { name: 'handoff', args: ['handoff', chatId, '--output', documentTarget, '--context-window-size', '131072'],
        path: '/api/v1/chats/handoff-artifact', method: 'GET', diagnosis: 'no handoff artifact was written' },
      { name: 'schedule-before', args: ['schedule', 'create', '--definition', definition], path: '/api/v1/scheduled-prompts', method: 'GET',
        diagnosis: 'no schedule mutation was submitted' },
      { name: 'schedule-after', args: ['schedule', 'delete', scheduleId, '--expected-revision', '1'], path: '/api/v1/scheduled-prompts', method: 'DELETE',
        diagnosis: 'schedule mutation may have committed' },
      { name: 'ticket-before', args: ['ticket', 'list'], path: '/api/v1/tickets', method: 'GET', diagnosis: 'no ticket mutation was submitted' },
      { name: 'ticket-after', args: ['ticket', 'comment', 'G-1', '--body', 'Synthetic comment', ...ticketRetry],
        path: '/api/v1/tickets/mutate', method: 'POST', diagnosis: 'the ticket save is not confirmed' },
      { name: 'executor-before', args: ['executor', 'wait', executorId, '--ready'], path: '/api/v1/executors', method: 'GET',
        diagnosis: 'no executor mutation was submitted' },
      { name: 'discovery', args: ['list', 'agents'], path: '/api/v1/runtime', method: 'GET',
        diagnosis: 'terminal interrupted' },
      { name: 'stop', args: ['stop', chatId], path: '/api/v1/chats/stop', method: 'POST',
        diagnosis: 'command may have reached Garcon' },
      { name: 'set-parent', args: ['set-parent', chatId, '--clear'], path: '/api/v1/chats/parent', method: 'PUT',
        diagnosis: 'command may have reached Garcon' },
      { name: 'search-rebuild', args: ['transcript-search', 'rebuild'], path: '/api/v1/chats/search/rebuild', method: 'POST',
        diagnosis: 'inspect transcript-search status' },
      { name: 'start-after-acceptance', args: ['start', '--cwd', root, '--agent', 'codex', '--model', 'synthetic-model', 'Synthetic prompt'],
        path: '/api/v1/chats/turn-receipt', method: 'GET', diagnosis: 'no Stop was sent' },
      { name: 'resume-after-acceptance', args: ['resume', chatId, 'Synthetic prompt'],
        path: '/api/v1/chats/turn-receipt', method: 'GET', diagnosis: 'no Stop was sent' },
    ];
    for (const test of interruptCases) {
      mode = test.name === 'start-after-acceptance' ? 'consult-interrupt-start' : `interrupt-${test.name}`;
      const observe = async (argv: string[]) => {
        if (test.name === 'handoff') await rm(documentTarget, { force: true });
        const ipc = argv[0] === rustBinary;
        const expectedPath = ipc && test.name === 'discovery' ? '/api/v1/cli/context' : test.path;
        const result = await interruptAtRequest(argv, expectedPath, test.method);
        const request = targetRequests.find(({ path, method }) => path === expectedPath && method === test.method);
        if (ipc && test.name === 'discovery' && targetRequests.length !== 1) {
          throw new Error('Native discovery interruption contacted another endpoint or dispatched a command');
        }
        let stderr = result.stderr.replaceAll(root, '<root>');
        let stdout = result.stdout.replaceAll(root, '<root>');
        let body = request?.body.replaceAll(root, '<root>');
        if (test.name === 'start-after-acceptance') {
          const acceptedChat = JSON.parse(targetRequests.find(({ path }) => path === '/api/v1/chats/start')?.body ?? '{}').chatId;
          if (typeof acceptedChat !== 'string' || acceptedChat === chatId || !stdout.includes(acceptedChat)) {
            throw new Error('Interrupted start did not publish its accepted chat');
          }
          stdout = stdout.replaceAll(acceptedChat, '<target>');
          stderr = stderr.replaceAll(acceptedChat, '<target>');
        }
        if (['fork', 'row', 'stop'].includes(test.name)) {
          const parsed = JSON.parse(body ?? '{}');
          for (const field of ['chatId', 'clientRequestId', 'clientMessageId']) {
            const id = parsed[field];
            if (typeof id === 'string' && id !== chatId) {
              const replacement = field === 'chatId' ? '<target>' : `<${field}>`;
              stderr = stderr.replaceAll(id, replacement);
              parsed[field] = replacement;
            }
          }
          body = JSON.stringify(parsed, Object.keys(parsed).sort());
        }
        if (test.name === 'handoff' && (await readdir(root)).some((entry) => entry === 'artifact.txt' || entry.startsWith('.artifact.txt.'))) {
          throw new Error('Interrupted handoff published an artifact or left temporary files');
        }
        let requests = targetRequests.map(({ method, path }) => `${method} ${path}`);
        if (test.name === 'start-after-acceptance') {
          const parallelReads = requests.filter((request) => request === 'GET /api/v1/models' || request === 'GET /api/v1/app/settings');
          requests = [...requests.filter((request) => !parallelReads.includes(request)), ...parallelReads.sort()];
        }
        return { ...result, stdout, stderr, body, requests };
      };
      const original = await observe([...base, ...test.args]);
      const accepted = test.name.endsWith('-after-acceptance');
      if (original.status !== 130 || (accepted ? !original.stdout.startsWith('chat id: ') : !!original.stdout)
        || !original.stderr.includes(test.diagnosis)
        || (accepted && original.requests.some((request) => request.endsWith('/stop')))) {
        throw new Error(`Expected an interrupted ${test.name}: ${JSON.stringify(original)}`);
      }
      if (rust) {
        const actual = await observe([...rust, ...test.args]);
        const commands = (observation: typeof original) => ({
          ...observation, requests: observation.requests.filter(request =>
            request !== 'GET /api/v1/runtime' && request !== 'GET /api/v1/cli/context'),
        });
        if (JSON.stringify(commands(actual)) !== JSON.stringify(commands(original))) {
          throw new Error(`Interruption mismatch: ${JSON.stringify({ expected: original, actual })}`);
        }
      }
    }
  }
  console.log(JSON.stringify(output));
} finally {
  try {
    await Promise.all(nativeEndpoints.map(fixture => fixture.stop()));
  } finally {
    endpoint.stop(true);
    proxy.stop(true);
    brokenBody.close();
    await rm(root, { recursive: true, force: true });
  }
}

async function observeMaintenanceDeadline(command: string[], harness?: string) {
  const workspace = await mkdtemp(join(root, 'maintenance-'));
  const requests: { wire: PolicyWireRequest; bearer: string | null; instance: string | null }[] = [];
  async function handle(request: Request, wire: PolicyWireRequest, generation?: string) {
    const url = new URL(request.url);
    requests.push({ wire, bearer: request.headers.get('authorization'), instance: request.headers.get('x-garcon-server-instance') });
    switch (`${wire.method} ${url.pathname}`) {
      case 'GET /api/v1/runtime': {
        const challenge = url.searchParams.get('challenge') ?? '';
        const proof = createHmac('sha256', capability)
          .update(runtimeProofPayload(instanceId, challenge)).digest('base64url');
        return Response.json({ schemaVersion: 1, instanceId, proof });
      }
      case 'GET /api/v1/cli/context':
        return Response.json({ serverInstanceId: instanceId, defaultExecutorId: 'local', workspaceName: 'synthetic',
          ...(generation ? { role: 'controller', endpointGeneration: generation } : {}) });
      case 'PUT /api/v1/app/settings': {
        const { features } = JSON.parse(await request.text());
        // The response must outlast the ordinary 30-second request deadline.
        await Bun.sleep(31_000);
        return Response.json({ success: true, settings: { ...settings, features } });
      }
      default:
        return new Response(null, { status: 404 });
    }
  }
  let stop: (() => Promise<void>) | undefined;
  try {
    if (harness) {
      const fixture = await startPolicyIpc(harness, workspace, 'controller', async (request, _role, generation, wire) =>
        ({ response: await handle(request, wire, generation) }));
      stop = fixture.stop;
    } else {
      const server = Bun.serve({
        hostname: '127.0.0.1', port: 0, idleTimeout: 40,
        async fetch(request) {
          const url = new URL(request.url);
          const body = [...new Uint8Array(await request.clone().arrayBuffer())];
          return handle(request, { method: request.method, target: url.pathname + url.search, body });
        },
      });
      stop = () => server.stop(true);
      await writeFile(cliRuntimeFile(workspace, 'controller'), JSON.stringify({
        schemaVersion: 1, instanceId, workspaceDir: workspace, startedAt,
        pid: process.pid, baseUrl: server.url.origin, localCapability: capability,
      }), { mode: 0o600 });
    }
    const child = Bun.spawn([
      ...command, '--config-dir', workspace, '--runtime', 'controller', 'transcript-search', 'enable', '--json',
    ], { stdout: 'pipe', stderr: 'pipe', stdin: 'ignore' });
    const [stdout, stderr, status] = await Promise.all([
      new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited,
    ]);
    const [context, put] = requests.slice(harness ? 0 : 1);
    const proof = harness ? undefined : requests[0];
    const prefix = '/api/v1/runtime?challenge=';
    if ((!harness && (!proof || proof.wire.method !== 'GET' || !proof.wire.target.startsWith(prefix)
          || proof.wire.target.length === prefix.length || proof.wire.body.length !== 0
          || proof.bearer !== null || proof.instance !== null))
      || requests.length !== (harness ? 2 : 3) || !context || !put
      || context.wire.method !== 'GET' || context.wire.target !== '/api/v1/cli/context' || context.wire.body.length !== 0
      || context.bearer !== (harness ? null : `Bearer ${capability}`) || context.instance !== null
      || put.wire.method !== 'PUT' || put.wire.target !== '/api/v1/app/settings'
      || put.bearer !== context.bearer || put.instance !== instanceId) {
      throw new Error(`Unexpected search maintenance traffic: ${JSON.stringify({ status, stderr, requests })}`);
    }
    return { stdout, stderr: stderr.replaceAll(workspace, '<root>'), status, request: put.wire };
  } finally {
    await stop?.();
  }
}

async function run(args: string[]) {
  targetRequests = [];
  redirected = 0;
  proxyRequests = 0;
  descriptorListenerRequests = 0;
  servingControllerId = instanceId;
  admittedFences = [];
  refusedFences = [];
  submission = undefined;
  submittedBody = undefined;
  submissionCount = 0;
  controlRouteTimes = [];
  const native = args[0] === rustBinary || args[0] === rustHarness;
  const streamsBefore = nativeStreamCount();
  const poisonProxy = mode === 'proxy' || mode === 'no-proxy' || mode === 'gateway-proxy' || native && mode === 'gateway-denied';
  const proxyUrl = poisonProxy ? proxy.url.origin : '';
  const noProxy = mode === 'no-proxy' ? '127.0.0.1' : '';
  const env = { ...process.env, HTTP_PROXY: proxyUrl, http_proxy: proxyUrl,
    HTTPS_PROXY: proxyUrl, https_proxy: proxyUrl, ALL_PROXY: proxyUrl, all_proxy: proxyUrl, NO_PROXY: noProxy, no_proxy: noProxy };
  const child = Bun.spawn(args, {
    env, stdout: 'pipe', stderr: 'pipe', stdin: mode === 'ticket-stdin' ? new Blob(['Synthetic stdin'])
      : mode === 'fork-empty' || mode === 'metadata-row-empty' ? new Blob([' \n '])
      : mode === 'schedule-create-stdin' ? new Blob([JSON.stringify(scheduleDefinition)])
      : mode === 'schedule-create-stdin-invalid' ? new Blob(['{}'])
      : mode === 'schedule-create-stdin-oversize' ? new Blob([' '.repeat(256 * 1024 + 1)])
      : mode === 'executor-create-stdin' ? new Blob([`${connection.connectionUrl}\n`])
      : mode === 'ticket-bad-stdin' || mode === 'argv-row-invalid-utf8' ? new Blob([new Uint8Array([0xff])])
      : mode === 'argv-resume-empty-stdin' ? new Blob([' \n '])
      : mode === 'ticket-encoded-limit' ? new Blob(['\0'.repeat(12000)]) : 'ignore',
  });
  const [stdout, stderr, status] = await Promise.all([
    new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited,
  ]);
  if (native) {
    const streams = nativeStreamCount() - streamsBefore;
    if (mode.startsWith('argv-') && mode !== 'argv-remote-cwd' && (streams !== 0 || targetRequests.length !== 0)) {
      throw new Error(`Native argument handling contacted discovery in ${mode}: ${JSON.stringify({ streams, targetRequests, status, stdout, stderr })}`);
    }
    checkNativeBootstrap();
    if ((mode === 'argv-remote-cwd' || mode === 'gateway-denied') && (streams !== 1 || targetRequests.length !== 1)) {
      throw new Error(`Expected one private context and no application dispatch in ${mode}: ${JSON.stringify({ streams, targetRequests })}`);
    }
  }
  const restartFence = native && restartTargets[mode] ? checkRestartFence() : undefined;
  let clean = (text: string) => text.replaceAll(root, '<root>').replaceAll(proxy.url.origin, '<other-runtime-url>');
  if (mode.startsWith('ticket-') || mode === 'gateway-ticket-default') {
    for (const entry of targetRequests as { path: string; body: string }[]) {
      if (entry.path === '/api/v1/tickets/mutate') {
        const { requestId } = JSON.parse(entry.body);
        if (requestId !== ticketRequest) {
          clean = (text) => text.replaceAll(root, '<root>').replaceAll(requestId, '<request-id>');
        }
      }
      entry.body = clean(entry.body);
    }
  }
  if (/^(consult|fork|control|metadata|search|list|gateway-admission)-/.test(mode)) {
    const generatedIds = new Map<string, string>();
    for (const entry of targetRequests as { path: string; body: string }[]) {
      if (!entry.body || !['/api/v1/chats/start', '/api/v1/chats/run', '/api/v1/chats/fork', '/api/v1/chats/fork-run', '/api/v1/chats/steer', '/api/v1/chats/stop', '/api/v1/chats/rows'].includes(entry.path)) continue;
      const { chatId: submittedId, clientRequestId, clientMessageId } = JSON.parse(entry.body);
      for (const value of [submittedId, clientRequestId, clientMessageId]) {
        if (typeof value === 'string' && value !== chatId && !generatedIds.has(value)) generatedIds.set(value, `<id-${generatedIds.size + 1}>`);
      }
    }
    clean = (text: string) => {
      for (const [value, label] of generatedIds) text = text.replaceAll(value, label);
      return text.replaceAll(root, '<root>');
    };
    const sortedBody = (_: string, value: unknown) => value && typeof value === 'object' && !Array.isArray(value)
      ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => a < b ? -1 : a === b ? 0 : 1))
      : value;
    for (const entry of targetRequests as { body: string; query: string }[]) {
      entry.query = clean(entry.query);
      if (entry.body) entry.body = clean(JSON.stringify(JSON.parse(entry.body), sortedBody));
    }
    // Start and handoff load settings and models concurrently.
    const paths = targetRequests.map((entry) => (entry as { path: string }).path);
    const models = paths.indexOf('/api/v1/models');
    const settings = paths.indexOf('/api/v1/app/settings');
    if (models > settings && settings >= 0 && models === settings + 1) {
      [targetRequests[models], targetRequests[settings]] = [targetRequests[settings], targetRequests[models]];
    }
  }
  return { mode, stdout: clean(stdout), stderr: clean(stderr), status, targetRequests, redirected, proxyRequests,
    ...(restartFence && { restartFence }) };
}

function nativeStreamCount() {
  return nativeEndpoints.reduce((count, fixture) => count + fixture.counts.streams, 0);
}

function checkNativeBootstrap() {
  if (descriptorListenerRequests !== 0) throw new Error(`Native CLI contacted a descriptor listener in ${mode}: ${descriptorListenerRequests}`);
  if (targetRequests.length === 0) return;
  const context = targetRequests.filter(({ path }) => path === '/api/v1/cli/context');
  if (context.length !== 1 || targetRequests[0] !== context[0]) {
    throw new Error(`Native CLI did not bootstrap once before application traffic in ${mode}: ${JSON.stringify(targetRequests)}`);
  }
}

function checkGatewayDenial(actual: Awaited<ReturnType<typeof run>>) {
  const locator = process.platform === 'win32' ? 'local executor CLI pipe' : '<config-root>/executor/.ipc/cli.sock';
  const expected = `discovery: executor runtime at ${locator}: CLI context unavailable (HTTP 403): Synthetic access denied. No fallback was attempted.\n`;
  const [context] = actual.targetRequests;
  if (actual.status !== 3 || actual.stdout !== '' || actual.stderr !== expected || actual.redirected !== 0 || actual.proxyRequests !== 0
    || actual.targetRequests.length !== 1 || context?.method !== 'GET' || context.path !== '/api/v1/cli/context'
    || context.query !== '' || context.body !== '' || context.bearer !== null || context.instance !== null) {
    throw new Error(`Native gateway denial mismatch: ${JSON.stringify({ expected, actual })}`);
  }
}

function checkRestartFence() {
  const [admitted] = admittedFences;
  const [refused] = refusedFences;
  if (admittedFences.length !== 1 || refusedFences.length !== 1 || !admitted || !refused
    || admitted.expected !== instanceId || admitted.serving !== instanceId
    || refused.expected !== instanceId || refused.serving !== replacementInstance
    || admitted.wire.method !== refused.wire.method || admitted.wire.target !== refused.wire.target
    || admitted.wire.body.length !== refused.wire.body.length
    || !admitted.wire.body.every((byte, index) => byte === refused.wire.body[index])) {
    throw new Error(`Native restart fence mismatch in ${mode}: ${JSON.stringify({ admittedFences, refusedFences })}`);
  }
  return { admittedFences, refusedFences };
}

function checkRestartApplication(
  actual: Awaited<ReturnType<typeof run>>,
  expected: Awaited<ReturnType<typeof run>>,
  diagnostic = expected.stderr,
) {
  const { restartFence, ...dispatched } = actual;
  const target = restartTargets[expected.mode];
  const oneDispatch = (observation: typeof expected) =>
    observation.targetRequests.filter(request => request.path === target?.path && request.method === target.method).length === 1;
  if (!restartFence || !oneDispatch(dispatched) || !oneDispatch(expected)
    || !sameApplication(dispatched, { ...expected, stderr: diagnostic })) {
    throw new Error(`Native restart application mismatch: ${JSON.stringify({ expected, actual, diagnostic })}`);
  }
}

function sameApplication(
  actual: { targetRequests: typeof targetRequests },
  expected: { targetRequests: typeof targetRequests },
): boolean {
  const observe = (result: { targetRequests: typeof targetRequests }) => ({
    ...result,
    targetRequests: result.targetRequests
      .filter(({ method, path }) => method !== 'GET' || (path !== '/api/v1/runtime' && path !== '/api/v1/cli/context'))
      .map(({ bearer: _legacyCredential, ...request }) => request),
  });
  return JSON.stringify(observe(actual)) === JSON.stringify(observe(expected));
}

async function interruptAtRequest(argv: string[], path: string, method: string) {
  targetRequests = [];
  descriptorListenerRequests = 0;
  submission = undefined;
  submittedBody = undefined;
  submissionCount = 0;
  const entered = Promise.withResolvers<void>();
  const release = Promise.withResolvers<void>();
  hold = { path, method, entered: entered.resolve, wait: release.promise };
  const child = Bun.spawn(argv, { stdout: 'pipe', stderr: 'pipe', stdin: 'ignore' });
  const completed = Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited]);
  const deadline = Promise.withResolvers<never>();
  const timer = setTimeout(() => deadline.reject(new Error(`Timed out interrupting ${method} ${path}`)), 5_000);
  try {
    await Promise.race([entered.promise, deadline.promise, completed.then(([stdout, stderr, status]) => {
      throw new Error(`CLI exited before ${method} ${path}: ${JSON.stringify({ stdout, stderr, status })}`);
    })]);
    child.kill('SIGINT');
    const [stdout, stderr, status] = await Promise.race([completed, deadline.promise]);
    if (argv[0] === rustBinary) checkNativeBootstrap();
    return { stdout, stderr, status };
  } finally {
    clearTimeout(timer);
    hold = undefined;
    release.resolve();
    if (child.exitCode === null) child.kill();
    await child.exited;
  }
}

async function interruptStdin(args: string[]) {
  const child = Bun.spawn(args, { stdout: 'pipe', stderr: 'pipe', stdin: 'pipe' });
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    child.stdin.write('Unfinished synthetic prompt');
    await Bun.sleep(200);
    child.kill('SIGINT');
    const [stdout, stderr, status] = await Promise.race([
      Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited]),
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(new Error('CLI did not exit while stdin was still open')), 5_000);
      }),
    ]);
    return { stdout, stderr, status };
  } finally {
    clearTimeout(timer);
    child.stdin.end();
    if (child.exitCode === null) child.kill();
    await child.exited;
  }
}

import { createHmac } from 'node:crypto';
import { chmod, mkdir, mkdtemp, readFile, rm, stat, symlink, utimes, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { cliRuntimeFile } from '../../../../common/cli-runtime-paths.ts';
import { runtimeProofPayload } from '../../../../common/server-runtime.ts';
import { scheduleDefinition, scheduleId, schedulePrompt, scheduleSnapshot } from '../../../../cli/__tests__/schedule-fixtures.ts';
import catalog from '../fixtures/catalog-query.json';
import chatCatalog from '../fixtures/chat-catalog.json';
import { searchCatalog, searchFixture } from './search-fixtures.ts';
import { statusFixture } from './status-fixtures.ts';

const rustBinary = process.argv[2];
const rustHarness = process.argv[3];
const work = join(homedir(), 'tmp', 'agent-codex');
await mkdir(work, { recursive: true });
const root = await mkdtemp(join(work, 'cli-http-policy-'));
const instanceId = 'synthetic-controller';
const capability = `garcon_local_${'a'.repeat(43)}`;
const startedAt = '2026-01-01T00:00:00.000Z';
const descriptorPath = cliRuntimeFile(root, 'controller');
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
let targetRequests: {
  path: string; query: string; bearer: string | null; instance: string | null; method: string; body: string;
}[] = [];
let redirected = 0;
let proxyRequests = 0;
let submission: { chatId: string; clientRequestId: string } | undefined;
let submittedBody: string | undefined;
let submissionCount = 0;
const proxy = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch() {
  proxyRequests++;
  return new Response('Synthetic proxy', { status: 502 });
} });
const endpoint = Bun.serve({ hostname: '127.0.0.1', port: 0, async fetch(request) {
  const url = new URL(request.url);
  const body = await request.text();
  targetRequests.push({ path: url.pathname, query: url.pathname.endsWith('/runtime') ? '' : url.search,
    bearer: request.headers.get('authorization'), instance: request.headers.get('x-garcon-server-instance'),
    method: request.method, body });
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
        || (mode === 'consult-restarted' && submissionCount > 0);
      const executorGateway = mode.startsWith('gateway-') || mode.startsWith('selection-executor') || mode === 'search-role-tool';
      const endpointId = executorGateway ? gatewayInstanceId : instanceId;
      if (mode === 'selection-executor-busy') return new Response('', { status: 503 });
      return Response.json({ schemaVersion: 1, instanceId: endpointId, proof: createHmac('sha256', capability)
        .update(runtimeProofPayload(endpointId, mode === 'stale-proof' || mode === 'selection-executor-proof' || replaced ? 'stale' : challenge)).digest('base64url') });
    }
    case '/api/v1/cli/context':
      if (mode === 'gateway-denied') return Response.json({ error: 'Synthetic access denied' }, { status: 403 });
      if (mode === 'selection-executor-context') return new Response('', { status: 503 });
      const changed = mode === 'gateway-restarted' && targetRequests.some((entry) => (entry as { path: string }).path === '/api/v1/chats/turn-receipt');
      return Response.json({ serverInstanceId: changed ? 'synthetic-replacement' : instanceId,
        defaultExecutorId: mode.startsWith('gateway-') || mode.startsWith('selection-executor') || mode === 'search-role-tool'
          ? executorId : 'local', workspaceName: 'synthetic' });
    case '/api/v1/models':
      if (mode === 'consult-handoff') return Response.json({ catalog: { ...catalog.catalog,
        agents: [...catalog.catalog.agents, { ...catalog.catalog.agents[0], id: 'synthetic-agent',
          defaultSettings: { ownerId: 'synthetic-agent', schemaVersion: 1, values: {} } }] } });
      if (mode.startsWith('consult-')) return Response.json(catalog);
      if (mode === 'redirect') return new Response(null, { status: 302, headers: { Location: '/unexpected' } });
      if (mode === 'redirect-without-location') return new Response(null, { status: 302 });
      if (mode === 'controller-changed') return Response.json({ error: 'Synthetic controller changed', errorCode: 'CLI_CONTROLLER_CHANGED' }, { status: 409 });
      if (mode === 'outcome-unknown') return Response.json({ error: 'Synthetic outcome is unknown', errorCode: 'CLI_OUTCOME_UNKNOWN' }, { status: 503 });
      if (mode.startsWith('list-')) return Response.json(catalog);
      return Response.json({ catalog: { agents: [], apiProviders: [] } });
    case '/api/v1/preambles':
      return Response.json({ revision: 1, preambles: [] });
    case '/api/v1/app/settings':
      if (request.method === 'PUT') {
        const { features } = JSON.parse(body);
        return Response.json({ success: true, settings: { ...settings, features } });
      }
      return Response.json(settings);
    case '/api/v1/chats':
      return Response.json(searchCatalog(mode, chatCatalog));
    case '/api/v1/chats/search': {
      if (mode === 'search-disabled') return Response.json({ error: 'Synthetic disabled', errorCode: 'TRANSCRIPT_SEARCH_DISABLED' }, { status: 409 });
      if (mode === 'search-timeout') return Response.json({ error: 'Synthetic timeout', errorCode: 'SEARCH_TIMEOUT' }, { status: 503 });
      if (mode === 'search-unavailable') return Response.json({ error: 'Synthetic unavailable', errorCode: 'SEARCH_INDEX_UNAVAILABLE', retryable: true }, { status: 503 });
      const { query, offset, limit, snippetLimit } = JSON.parse(body);
      const outOfRange = mode === 'search-offset';
      return Response.json(searchFixture(mode, { query, mode: 'page', snippetLimit, results: outOfRange ? [] : [{
        chatId, transcriptViewId: 'synthetic-view', score: 1, matchedMessageCount: 1,
        snippets: [{ ordinal: 2, role: 'assistant', timestamp: startedAt, text: 'Synthetic\n search result' }],
      }], page: { offset, limit, total: 1, hasMore: false, nextOffset: null },
        index: { indexedChatCount: 1, pendingChatCount: outOfRange ? 0 : 1, failedChatCount: 0, unindexedChatCount: 0,
          unsupportedChatCount: 0, resultsTruncated: false, failedChats: [], failedChatsOmittedCount: 0 },
        removedStaleResultCount: 0 }));
    }
    case '/api/v1/chats/search/status':
      return Response.json(searchStatus);
    case '/api/v1/chats/search/rebuild':
      return Response.json({ success: true, status: { ...searchStatus, phase: 'rebuilding' } });
    case '/api/v1/chats/lookup-native-session':
      return mode === 'lookup-missing' ? Response.json({ error: 'Synthetic missing', errorCode: 'NATIVE_SESSION_NOT_FOUND' }, { status: 404 })
        : Response.json({ chatId });
    case '/api/v1/chats/pin':
    case '/api/v1/chats/archive': {
      const supplied = JSON.parse(body);
      const isPinned = supplied.isPinned ?? false;
      const isArchived = supplied.isArchived ?? false;
      return Response.json({ success: true, chatId, orderGroup: isPinned ? 'pinned' : isArchived ? 'archived' : 'normal',
        isPinned, isArchived, changed: true });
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
      if (mode === 'metadata-row-recover' && submissionCount === 1) submittedBody = body;
      if (submittedBody !== undefined && submittedBody !== body) throw new Error('Row retry changed its wire body');
      return Response.json({ success: true, commandType: 'chat-row-add', chatId, clientRequestId: submitted.clientRequestId,
        clientMessageId: mode === 'metadata-row-recover' && submissionCount === 1 ? 'other-message' : submitted.clientMessageId,
        transcriptViewId: 'view-1', ordinal: 4, presentation: submitted.presentation, format: submitted.format,
        disclosure: submitted.disclosure, status: 'appended', timestamp: startedAt });
    }
    case '/api/v1/chats/snapshot': {
      if (mode.endsWith('status-missing')) return Response.json({ error: 'Synthetic missing chat', errorCode: 'SESSION_NOT_FOUND' }, { status: 404 });
      const limit = Number(url.searchParams.get('limit'));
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
        chat: { id: chatId, executorId, title: mode === 'status-permission' ? '\u001b[31mSynthetic' : 'Synthetic', agentId: 'codex', agentOwnershipEpoch: 'epoch-1',
          carryOverRevision: 'carry-v1:0', model: 'synthetic-model', apiProviderId: null, modelEndpointId: null, modelProtocol: null,
          permissionMode: 'default', thinkingMode: 'none', projectPath: '/synthetic', tags: [], activityStatus: null,
          canReloadFromNativeHistory: false, activity: { createdAt: null, lastActivityAt: null } },
        processingPhase: mode === 'status-question' ? 'stopping' : null,
        control: { serverInstanceId: instanceId, queue: { entries: [], steeringEntryId: null, recentlyDispatched: [], pause: null, reorderRevision: 0 }, version: 0, updatedAt: null },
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
      const chat = { ...chatCatalog.sessions[0], id: parsed.chatId, lineage };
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
      if (['consult-retry', 'consult-fenced', 'consult-restarted', 'consult-uncertain'].includes(mode) && submissionCount === 1) {
        submittedBody = body;
        if (mode !== 'consult-fenced') return Response.json({ error: 'Synthetic loss' }, { status: 503 });
      }
      if (submittedBody !== undefined && submittedBody !== body) throw new Error('Submission retry changed its wire body');
      if (mode === 'consult-uncertain' && submissionCount === 2) return Response.json({ error: 'Synthetic busy', errorCode: 'SESSION_BUSY' }, { status: 409 });
      const accepted = { success: true, commandType: start ? 'chat-start' : 'agent-run',
        chatId: parsed.chatId, clientRequestId: mode === 'consult-fenced' && submissionCount === 1 ? 'wrong-request' : parsed.clientRequestId,
        turnId, status: 'accepted', acceptedAt: startedAt, parentChatId: null, lineage: null };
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
      return Response.json({ success: true, commandType: 'agent-stop', chatId, clientRequestId: parsed.clientRequestId,
        status: 'accepted', acceptedAt: startedAt, outcome: mode === 'control-stop-failed' ? 'failed'
          : mode === 'control-stop-idle' ? 'already-idle' : 'interrupt-requested',
        parentChatId: null, lineage: null,
        control: { serverInstanceId: instanceId, queue: { entries: [], steeringEntryId: null, recentlyDispatched: [], pause: null, reorderRevision: 0 }, version: 0, updatedAt: null } });
    }
    case '/api/v1/chats/permissions/decision': {
      const parsed = JSON.parse(body);
      if (mode === 'control-permission-unknown') return Response.json({ error: 'Synthetic delivery unknown', errorCode: 'PERMISSION_DECISION_OUTCOME_UNKNOWN' }, { status: 503 });
      if (mode === 'control-permission-invalid' || mode === 'control-permission-answer-invalid') {
        return Response.json({ error: 'Synthetic invalid decision', errorCode: 'VALIDATION_FAILED' }, { status: 400 });
      }
      return Response.json({ success: true, commandType: 'permission-decision', chatId, clientRequestId: parsed.clientRequestId,
        status: mode === 'control-permission-answer-text' ? 'duplicate' : 'accepted', acceptedAt: startedAt });
    }
    case '/api/v1/app/session-name': {
      if (mode === 'consult-title-rejected') return Response.json({ error: 'Synthetic title rejection', errorCode: 'VALIDATION_FAILED' }, { status: 400 });
      const { chatId, title } = JSON.parse(body);
      return Response.json({ success: true, chatId, title, changed: true });
    }
    case '/unexpected':
      redirected++;
      return Response.json({ catalog: { agents: [], apiProviders: [] } });
    case '/api/v1/scheduled-prompts':
    case '/api/v1/scheduled-prompts/enabled': {
      if (request.method === 'GET') return Response.json(scheduleSnapshot);
      if (mode === 'schedule-conflict') return Response.json({ error: 'Synthetic conflict', errorCode: 'SCHEDULED_PROMPT_REVISION_CONFLICT' }, { status: 409 });
      if (mode === 'schedule-executor-unavailable') return Response.json({ error: 'Synthetic executor unavailable', errorCode: 'EXECUTOR_UNAVAILABLE' }, { status: 503 });
      if (mode === 'schedule-invalid-confirmation') return Response.json({ success: true, snapshot: scheduleSnapshot });
      const submitted = JSON.parse(body);
      const updated = { ...schedulePrompt, enabled: submitted.enabled ?? schedulePrompt.enabled };
      const snapshot = { ...scheduleSnapshot, revision: submitted.expectedRevision + 1,
        prompts: request.method === 'DELETE' ? [] : [updated] };
      if (request.method === 'POST') return Response.json({ success: true, scheduledPrompt: updated, snapshot });
      return Response.json({ success: true, snapshot });
    }
    case '/api/v1/executors':
      if (request.method === 'POST') return Response.json({ id: executorId, ...connection });
      return Response.json({ executors: [executor] });
    case `/api/v1/executors/${executorId}/connection`:
    case `/api/v1/executors/${encodeURIComponent(reservedExecutorId)}/connection`:
      return Response.json(connection);
    case `/api/v1/executors/${executorId}`:
    case `/api/v1/executors/${encodeURIComponent(reservedExecutorId)}`:
      if (mode === 'executor-conflict') return Response.json({ error: 'Synthetic conflict', errorCode: 'VALIDATION_FAILED' }, { status: 400 });
      if (mode === 'executor-unknown') return Response.json({ error: 'Synthetic uncertainty', errorCode: 'CLI_OUTCOME_UNKNOWN' }, { status: 503 });
      if (request.method === 'DELETE') return Response.json({ executors: [] });
      return Response.json({ executors: [{ ...executor, ...JSON.parse(body) }] });
    case '/api/v1/api-provider-assignments':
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
      if (mode === 'ticket-conflict') return Response.json({ error: 'Synthetic conflict', errorCode: 'TICKET_REVISION_CONFLICT' }, { status: 409 });
      return Response.json({ success: true, ...ticketVersion, storeId: mode === 'ticket-wrong-store' ? ticketRequest : ticketStore, ticket });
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
      return Response.json({ historyState: { kind: 'complete' }, chatId, messages: page, resendCandidates: [], transcriptViewId: 'synthetic-view',
        lastOrdinal, pageOldestOrdinal: oldest, pageNewestOrdinal: before - 1,
        nextBeforeOrdinal: lower > 1 ? lower : null, hasMore: lower > 1, limit });
    }
    case '/api/v1/chats/turn-receipt': {
      if (mode === 'wait-missing' || mode === 'wait-restarted' || mode === 'gateway-restarted') return Response.json({ error: 'Synthetic missing receipt', errorCode: 'TURN_RECEIPT_NOT_FOUND' }, { status: 404 });
      if (mode === 'wait-expired') return Response.json({ error: 'Synthetic expired receipt', errorCode: 'TURN_RESULT_EXPIRED' }, { status: 410 });
      const base = { chatId: submission?.chatId ?? chatId, turnId, clientRequestId: submission?.clientRequestId ?? 'request-1',
        acceptedAt: startedAt, updatedAt: startedAt };
      const read = targetRequests.filter((entry) => (entry as { path: string }).path === url.pathname).length;
      if (mode === 'wait-retry' && read === 1) return Response.json({ error: 'Synthetic timeout' }, { status: 425, headers: { 'Retry-After': '0.3' } });
      if ((mode === 'wait-pending' || mode === 'wait-changed') && read === 1) return Response.json({ ...base, state: 'pending' });
      if (mode === 'wait-failed') return Response.json({ ...base, state: 'failed', settledAt: startedAt, error: 'Synthetic failure',
        errorCode: 'INTERNAL_ERROR', output: { availability: 'unavailable', reason: 'no-final-response' } });
      return Response.json({ ...base, clientRequestId: mode === 'wait-changed' ? 'request-2' : base.clientRequestId,
        state: 'completed', settledAt: startedAt, output: { availability: 'available', completeness: 'complete', text: 'Synthetic done' } });
    }
    case '/api/v1/chats/export':
      return Response.json({ success: true, chatId: mode === 'export-uncorrelated' ? '1785337200123457' : chatId,
        format: 'markdown', transcriptViewId: 'synthetic-view', lastOrdinal: 3, generatedAt: startedAt, entryCount: 1,
        totalEntryCount: 2, exclusions: ['tool-calls'], omitted: [{ category: 'tool-calls', count: 1 }], document });
    case '/api/v1/chats/handoff-artifact':
      return Response.json({ success: true, chatId, transcriptViewId: 'synthetic-view', lastOrdinal: 8, generatedAt: startedAt,
        contextWindowTokens: 131_072, usableTokenBudget: 98_304, estimatedTokens: 20, fold: 'handoff-v1', gapUnit: 'eligible-entry',
        sourceEntryCount: 8, eligibleEntryCount: 5, excludedEntryCounts: [{ category: 'diagnostics', count: 3 }], includedEntryCount: 2,
        budgetOmittedEntryCount: 3, abridgedEntryCount: 1, gapCount: 2, projectionTruncated: true, documentCodeUnits: document.length, document });
    default:
      return new Response(null, { status: 404 });
  }
} });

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
  const output = [];
  const rust = rustBinary ? [rustBinary, '--config-dir', root, '--runtime', 'controller'] : undefined;
  for (mode of ['argv-help', 'argv-version', 'argv-empty', 'argv-invalid-runtime', 'argv-duplicate', 'argv-unknown-option',
    'argv-rejected-option', 'argv-remote-cwd', 'argv-invalid-answer', 'argv-malformed-answer', 'argv-bad-categories']) {
    const invocation: Record<string, string[]> = {
      'argv-help': ['--help'], 'argv-version': ['--version'], 'argv-empty': [],
      'argv-invalid-runtime': ['--runtime', 'garcon', 'list', 'agents'], 'argv-duplicate': ['list', 'agents', '--agent', 'one', '--agent', 'two'],
      'argv-unknown-option': ['list', 'agents', '--not-an-option'], 'argv-rejected-option': ['wait', chatId, '--model', 'synthetic'],
      'argv-remote-cwd': ['--config-dir', root, '--runtime', 'controller', 'start', '--executor', executorId,
        '--cwd', 'relative', '--agent', 'codex', '--model', 'synthetic-model', 'Synthetic prompt'],
      'argv-invalid-answer': ['permission-answer', chatId, 'occurrence', '--answers', '[]'],
      'argv-malformed-answer': ['permission-answer', chatId, 'occurrence', '--answers', 'not-json'],
      'argv-bad-categories': ['read', chatId, '1', '--include', 'reasoning,'],
    };
    if (rustBinary) {
      const args = invocation[mode]!;
      const expected = await run([process.execPath, 'cli/main.ts', ...args]);
      const actual = await run([rustBinary, ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(expected)) {
        throw new Error(`CLI arguments mismatch: ${JSON.stringify({ expected, actual })}`);
      }
    }
  }
  if (rustBinary) {
    const args = ['--config-dir', root, '--runtime', 'controller', 'start', '--agent', 'codex', '--model', 'synthetic-model', '-'];
    const expected = await interruptStdin([process.execPath, 'cli/main.ts', ...args]);
    const actual = await interruptStdin([rustBinary, ...args]);
    if (JSON.stringify(actual) !== JSON.stringify(expected)) {
      throw new Error(`CLI stdin interrupt mismatch: ${JSON.stringify({ expected, actual })}`);
    }
  }
  for (mode of ['proxy', 'no-proxy', 'stale-proof', 'redirect', 'redirect-without-location', 'controller-changed', 'outcome-unknown', 'unsupported-schema']) {
    if (mode === 'unsupported-schema') await writeFile(descriptorPath, JSON.stringify({ ...descriptor, schemaVersion: 2 }));
    const original = [process.execPath, 'cli/main.ts', '--config-dir', root, '--runtime', 'controller', 'list', 'agents', '--json'];
    const expected = await run(original);
    output.push(expected);
    if (rust) {
      const actual = await run([...rust, 'list', 'agents', '--json']);
      if (JSON.stringify(actual) !== JSON.stringify(expected)) {
        throw new Error(`HTTP policy mismatch: ${JSON.stringify({ expected, actual })}`);
      }
    }
  }
  await writeFile(descriptorPath, JSON.stringify(descriptor));
  const base = [process.execPath, 'cli/main.ts', '--config-dir', root, '--runtime', 'controller'];
  for (mode of ['gateway-list', 'gateway-lookup', 'gateway-denied']) {
    const args = ['--config-dir', gatewayRoot, '--runtime', 'executor',
      ...(mode === 'gateway-lookup' ? ['lookup-native-session', 'synthetic-native'] : ['list', 'agents', '--json'])];
    const expected = await run([process.execPath, 'cli/main.ts', ...args]);
    output.push(expected);
    if (rustBinary) {
      const actual = await run([rustBinary, ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(expected)) {
        throw new Error(`Executor gateway discovery mismatch: ${JSON.stringify({ expected, actual })}`);
      }
    }
  }
  const gatewayArgs = ['--config-dir', gatewayRoot, '--runtime', 'executor'];
  for (mode of ['gateway-restarted', 'gateway-admission-CLI_SERVICE_BUSY', 'gateway-admission-CLI_CONTROLLER_UNAVAILABLE',
    'gateway-admission-CLI_CONTROLLER_CHANGED', 'gateway-admission-CLI_ACCESS_DENIED']) {
    const args = mode === 'gateway-restarted' ? ['wait', chatId, '--turn', turnId]
      : ['resume-async', chatId, '--allow-steer', 'Synthetic prompt'];
    const original = await run([process.execPath, 'cli/main.ts', ...gatewayArgs, ...args]);
    output.push(original);
    if (mode === 'gateway-restarted') {
      if (!original.stderr.includes('restarted')) throw new Error(`Fixture did not reach the replacement controller: ${JSON.stringify(original)}`);
    } else if (original.targetRequests.filter((entry) => (entry as { method: string }).method === 'POST').length !== 1) {
      throw new Error(`Expected one rejected admission: ${JSON.stringify(original)}`);
    }
    if (rustBinary) {
      const actual = await run([rustBinary, ...gatewayArgs, ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(original)) {
        throw new Error(`Executor gateway context mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  const autoRoot = join(root, 'selection');
  const autoController = cliRuntimeFile(autoRoot, 'controller');
  const autoExecutor = cliRuntimeFile(autoRoot, 'executor');
  const autoDescriptor = { ...gatewayDescriptor, kind: 'executor-cli', instanceId: gatewayInstanceId };
  await mkdir(join(autoRoot, 'executor'), { recursive: true });
  const selectionCases = [
    'selection-none', 'selection-controller-sole', 'selection-executor-sole', 'selection-controller-tie',
    'selection-controller-newer', 'selection-executor-newer', 'selection-controller-explicit',
    'selection-executor-explicit', 'selection-executor-explicit-missing', 'selection-executor-busy',
    'selection-executor-proof', 'selection-executor-context', 'selection-assertion',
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
    const expected = await run([process.execPath, 'cli/main.ts', ...args]);
    if (expected.stderr.includes(capability) || expected.targetRequests.some((request) =>
      (request as { path: string; bearer: string | null }).path === '/api/v1/runtime'
      && (request as { bearer: string | null }).bearer !== null)) {
      throw new Error(`Runtime selection leaked a capability in ${mode}`);
    }
    output.push(expected);
    if (rustBinary) {
      const actual = await run([rustBinary, ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(expected)) {
        throw new Error(`Runtime selection mismatch: ${JSON.stringify({ expected, actual })}`);
      }
    }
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
  ];
  for (const [which, ...args] of scheduleCases) {
    mode = which!;
    const original = await run([...base, 'schedule', ...args]);
    output.push(original);
    if (rust) {
      const actual = await run([...rust, 'schedule', ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(original)) {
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
  ];
  for (const [which, ...args] of executorCases) {
    mode = which!;
    const original = await run([...base, 'executor', ...args]);
    output.push(original);
    if (rust) {
      const actual = await run([...rust, 'executor', ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(original)) {
        throw new Error(`Executor command mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  mode = 'executor-reserved-id';
  const expected = await run([process.execPath, join(import.meta.dir, 'executor-reserved-id.ts'), root, reservedExecutorId]);
  output.push(expected);
  if (rustHarness) {
    const actual = await run([rustHarness, 'probe-reserved-executor-id', root, reservedExecutorId]);
    if (JSON.stringify(actual) !== JSON.stringify(expected)) {
      throw new Error(`Executor path mismatch: ${JSON.stringify({ expected, actual })}`);
    }
  }
  const target = join(root, 'artifact.txt');
  const documentCases = [
    ['export-stdout', ['export', chatId, '--exclude', 'tool-calls']],
    ['export-file', ['export', chatId, '--exclude', 'tool-calls', '--output', target]],
    ['export-uncorrelated', ['export', chatId, '--exclude', 'tool-calls']],
    ['handoff-stdout', ['handoff', chatId, '--context-window-size', '131072']],
    ['handoff-file', ['handoff', chatId, '--output', target, '--context-window-size', '131072']],
    ['handoff-refuse-existing', ['handoff', chatId, '--output', target, '--context-window-size', '131072']],
    ['read-json', ['read', chatId, '1', '--json']], ['read-human', ['read', chatId, '1']],
    ['read-paginated', ['read', chatId, '201', '--json']],
    ['read-sparse', ['read', chatId, '1', '-B', '0', '-A', '1', '--json']],
    ['read-tool-calls', ['read', chatId, '4', '--include', 'tool-calls', '--json']],
    ['read-tool-results', ['read', chatId, '5', '--include', 'tool-results', '--json']],
    ['read-filtered-anchor', ['read', chatId, '2']], ['read-retained-anchor', ['read', chatId, '2', '--include', 'reasoning']],
    ['read-stale', ['read', chatId, '1', '--transcript-view-id', 'old']], ['read-degraded', ['read', chatId, '1']],
  ] as const;
  for (const [which, args] of documentCases) {
    mode = which;
    const withFile = args.some((argument) => argument === target);
    const observe = async (argv: string[]) => {
      if (withFile) {
        await rm(target, { force: true });
        if (mode === 'handoff-refuse-existing') await writeFile(target, 'Existing bytes', { mode: 0o600 });
      }
      const result = await run(argv);
      if (!withFile) return result;
      return { ...result, file: (await readFile(target)).toString('base64'), permissions: (await stat(target)).mode & 0o777 };
    };
    const original = await observe([...base, ...args]);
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
      if (JSON.stringify(actual) !== JSON.stringify(original)) {
        throw new Error(`Read or document mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  for (mode of ['wait-complete', 'wait-pending', 'wait-missing', 'wait-restarted', 'wait-expired', 'wait-failed', 'wait-changed', 'wait-retry']) {
    const args = ['wait', chatId, '--turn', turnId, ...(mode === 'wait-failed' || mode === 'wait-pending' ? ['--json'] : [])];
    const original = await run([...base, ...args]);
    output.push(original);
    if (rust) {
      const actual = await run([...rust, ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(original)) {
        throw new Error(`Wait command mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  const consultCases = [
    ['consult-start', 'start'], ['consult-async', 'start-async'], ['consult-collision', 'start'],
    ['consult-start-json', 'start'], ['consult-async-json', 'start-async'], ['consult-resume-json', 'resume'],
    ['consult-resume', 'resume'], ['consult-handoff', 'resume'], ['consult-degraded', 'resume'], ['consult-retry', 'resume'], ['consult-fenced', 'resume'],
    ['consult-restarted', 'resume'], ['consult-uncertain', 'resume'], ['consult-title-rejected', 'resume'],
  ] as const;
  for (const [which, verb] of consultCases) {
    mode = which;
    const args = verb === 'resume'
      ? [verb, chatId, '--model', 'synthetic-model', '--tag', 'cli', '--tag', 'review', '--title', 'Synthetic title',
        ...(mode === 'consult-handoff' ? ['--agent', 'synthetic-agent'] : []), 'Synthetic prompt']
      : [verb, '--cwd', root, '--agent', 'codex', '--model', 'synthetic-model', '--tag', 'review', '--title', 'Synthetic title', 'Synthetic prompt'];
    if (mode.endsWith('-json')) args.push('--json');
    const original = await run([...base, ...args]);
    output.push(original);
    if (rust) {
      const actual = await run([...rust, ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(original)) {
        throw new Error(`Consultation mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  for (mode of ['fork-plain', 'fork-collision', 'fork-conflict', 'fork-unknown', 'fork-wrong-source',
    'fork-run', 'fork-async', 'fork-run-recover', 'fork-run-collision', 'fork-empty']) {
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
    output.push(original);
    if (rust) {
      const actual = await run([...rust, ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(original)) {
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
    'control-stop', 'control-stop-idle', 'control-stop-failed',
    'control-steer-uncertain', 'control-permission', 'control-permission-unknown', 'control-permission-invalid', 'control-permission-answer',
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
      if (JSON.stringify(actual) !== JSON.stringify(original)) {
        throw new Error(`Control command mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  const questionShapes = ['options', 'text', 'text-options', 'notes', 'all', 'empty', 'mixed-options', 'mixed-text'];
  for (mode of ['status-missing', 'gateway-status-missing', 'status-json', 'status-degraded', 'status-permission',
    'gateway-status-permission', 'status-question', 'status-render-messages', 'status-render-queue',
    ...questionShapes.flatMap((shape) => [`controller-status-question-${shape}`, `gateway-status-question-${shape}`])]) {
    const executor = mode.startsWith('gateway-');
    const templates = mode.includes('-status-question-');
    const args = ['status', chatId, ...(mode === 'status-json' ? ['--json'] : []),
      ...(mode === 'status-render-messages' ? ['--messages', '11']
        : mode.endsWith('status-permission') || mode === 'status-question' || templates ? ['--messages', '0'] : [])];
    const connection = ['--config-dir', executor ? gatewayRoot : root, '--runtime', executor ? 'executor' : 'controller'];
    const original = await run([process.execPath, 'cli/main.ts', ...connection, ...args]);
    const snapshotReads = original.targetRequests.filter(({ path }) => path === '/api/v1/chats/snapshot');
    if (snapshotReads.length !== 1 || !snapshotReads[0]?.query.includes(`chatId=${chatId}`)
      || (mode.endsWith('status-missing') ? original.status !== 2 : original.status !== 0)
      || (templates && (!original.stdout.includes('command template:') || original.stdout.includes('allow command:')))) {
      throw new Error(`Status fixture did not exercise the expected snapshot: ${JSON.stringify(original)}`);
    }
    output.push(original);
    if (rustBinary) {
      const actual = await run([rustBinary, ...connection, ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(original)) {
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
    ['ticket-wrong-store', 'claim', ...ticketEdit],
  ] as const;
  for (const [which, ...args] of ticketCases) {
    mode = which;
    const original = await run([...base, 'ticket', ...args]);
    output.push(original);
    if (rust) {
      const actual = await run([...rust, 'ticket', ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(original)) {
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
    ['chats-human', 'chats'], ['chats-json', 'chats', '--filter', `id:${chatId}`, '--json'],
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
    ['search-status-json', 'transcript-search', 'status', '--json'],
    ['search-rebuild', 'transcript-search', 'rebuild'], ['search-rebuild-json', 'transcript-search', 'rebuild', '--json'],
    ['search-enable', 'transcript-search', 'enable'],
    ['search-disable', 'transcript-search', 'disable', '--json'],
    ['lookup-found', 'lookup-native-session', 'synthetic-native-id', '--agent', 'codex'],
    ['lookup-missing', 'lookup-native-session', 'synthetic-native-id'],
    ['metadata-pin', 'pin', chatId], ['metadata-unpin', 'unpin', chatId, '--json'],
    ['metadata-archive', 'archive', chatId], ['metadata-unarchive', 'unarchive', chatId, '--json'],
    ['metadata-parent', 'set-parent', chatId, '1785337200123457'], ['metadata-clear-parent', 'set-parent', chatId, '--clear'],
    ['metadata-rename', 'rename', chatId, 'Synthetic title', '--json'],
    ['metadata-tags', 'set-tags', chatId, '--tag', 'ready'], ['metadata-wrong-tags', 'set-tags', chatId, '--clear'],
    ['metadata-row', 'add-row', chatId, '--type', 'notice', 'Synthetic row'],
    ['metadata-row-recover', 'add-row', chatId, '--type', 'notice', '--json', 'Synthetic row'],
  ] as const;
  for (const [which, ...args] of chatCases) {
    mode = which;
    const original = await run([...base, ...args]);
    const searchRequest = original.targetRequests.find(({ path }) => path === '/api/v1/chats/search');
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
      if (JSON.stringify(actual) !== JSON.stringify(original)) {
        throw new Error(`Chat operation mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
  }
  for (const [role, categories] of [['user', ''], ['assistant', 'reasoning'], ['tool', 'tools,permissions'], ['system', 'handoffs']]) {
    mode = `search-role-${role}`;
    const executor = role === 'tool';
    const connection = ['--config-dir', executor ? gatewayRoot : root, '--runtime', executor ? 'executor' : 'controller'];
    const args = [...connection, 'search', 'synthetic'];
    const original = await run([process.execPath, 'cli/main.ts', ...args]);
    const hint = original.stdout.split('\n').find((line) => line.startsWith('  read: '));
    const expectedRoot = executor ? '<root>/gateway' : '<root>';
    const expectedHint = `  read: garcon-cli --config-dir '${expectedRoot}' --runtime '${executor ? 'executor' : 'controller'}' read '${chatId}' '${executor ? '4' : '2'}' --transcript-view-id 'synthetic-view'`
      + (categories ? ` --include '${categories}'` : '');
    if (original.status !== 0 || hint !== expectedHint) throw new Error(`Unexpected search read hint: ${JSON.stringify(original)}`);
    output.push(original);
    if (rustBinary) {
      const actual = await run([rustBinary, ...args]);
      if (JSON.stringify(actual) !== JSON.stringify(original)) {
        throw new Error(`Search read hint mismatch: ${JSON.stringify({ expected: original, actual })}`);
      }
    }
    if (role === 'assistant' || role === 'tool') {
      const readArgs = [...connection, 'read', chatId, executor ? '4' : '2', '--transcript-view-id', 'synthetic-view',
        '--include', categories, '--json'];
      const original = await run([process.execPath, 'cli/main.ts', ...readArgs]);
      if (original.status !== 0 || JSON.parse(original.stdout).anchorOrdinal !== (executor ? 4 : 2)) {
        throw new Error(`Search hint could not read the hidden anchor: ${JSON.stringify(original)}`);
      }
      output.push(original);
      if (rustBinary) {
        const actual = await run([rustBinary, ...readArgs]);
        if (JSON.stringify(actual) !== JSON.stringify(original)) {
          throw new Error(`Search anchor mismatch: ${JSON.stringify({ expected: original, actual })}`);
        }
      }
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
        if (JSON.stringify(actual) !== JSON.stringify(original)) {
          throw new Error(`One-shot mutation mismatch: ${JSON.stringify({ expected: original, actual })}`);
        }
      }
    }
  }
  console.log(JSON.stringify(output));
} finally {
  endpoint.stop(true);
  proxy.stop(true);
  await rm(root, { recursive: true, force: true });
}

async function run(args: string[]) {
  targetRequests = [];
  redirected = 0;
  proxyRequests = 0;
  submission = undefined;
  submittedBody = undefined;
  submissionCount = 0;
  const proxyUrl = mode === 'proxy' || mode === 'no-proxy' ? proxy.url.origin : '';
  const noProxy = mode === 'no-proxy' ? '127.0.0.1' : '';
  const env = { ...process.env, HTTP_PROXY: proxyUrl, http_proxy: proxyUrl,
    HTTPS_PROXY: proxyUrl, https_proxy: proxyUrl, ALL_PROXY: proxyUrl, all_proxy: proxyUrl, NO_PROXY: noProxy, no_proxy: noProxy };
  const child = Bun.spawn(args, {
    env, stdout: 'pipe', stderr: 'pipe', stdin: mode === 'ticket-stdin' ? new Blob(['Synthetic stdin'])
      : mode === 'fork-empty' ? new Blob([' \n ']) : 'ignore',
  });
  const [stdout, stderr, status] = await Promise.all([
    new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited,
  ]);
  let clean = (text: string) => text.replaceAll(root, '<root>').replaceAll(proxy.url.origin, '<other-runtime-url>');
  if (mode.startsWith('ticket-')) {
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
  return { mode, stdout: clean(stdout), stderr: clean(stderr), status, targetRequests, redirected, proxyRequests };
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

import { effectiveExecutorId } from '../../contract/executors.js';
import { webSocketProtocolsForAuth } from '../../contract/ws-auth.js';
import {
  type AgentCatalog,
  type AgentId,
} from '../../contract/agents.js';
import type { AgentSettingsEnvelope } from '../../contract/agent-integration.js';
import { isRecord } from '../../contract/json.js';
import { isErrorCode, type ErrorCode } from '../../contract/error-codes.js';
import type { BrowserStreamClientMessage } from '../../contract/browser.js';
import type { TerminalStreamClientMessage } from '../../contract/terminal.js';
import { type BrowserPreviewReply, type BrowserPreviewRequest, parsePrimaryWsServerMessage as parseServerWsMessage, type PrimaryWsServerMessage as ServerWsMessage } from '../../contract/ws-protocol.js';
import type { ApiProtocol, ApiProviderCatalogEntry } from '../../contract/api-providers.js';
import { parsePermissionReview, type PermissionConfirmation } from '../../contract/permission-review.js';
import type {
  AgentInterruptAndSendCommandRequest,
  AgentInterruptAndSendResponse,
  AgentRunCommandRequest,
  AgentStopCommandRequest,
  AgentStopResponse,
	AgentTurnCommandResponse,
  CommandAcceptedResponse,
  ForkChatCommandRequest,
  ForkChatResponse,
  ForkRunCommandRequest,
  ForkSourceExpectation,
  ForkRunCommandResponse,
  PermissionDecisionCommandRequest,
  QueueEntryCommandResponse,
  QueueEntryCreateCommandRequest,
  QueueEntryDeleteCommandRequest,
  QueueEntryDeleteResponse,
  QueueEntryMoveCommandRequest,
  QueueEntryReplaceCommandRequest,
  QueueEntrySteerCommandRequest,
  QueueEntrySteerCommandResponse,
  QueuedQueueEntrySteerCommandResponse,
  QueuedSteerCommandResponse,
  QueueMutationResponse,
  SteerCommandRequest,
  SteerCommandResponse,
  ProjectPathPatchRequest,
  ProjectPathPatchResponse,
  StartChatCommandRequest,
  StartChatCommandResponse,
} from '../../contract/chat-command-contracts.js';
import type {
  ChatListResponse,
  MarkChatsReadEntry,
  MarkChatsReadRequest,
  MarkChatsReadResponse,
} from '../../contract/chat-list.js';
import type {
  ChatSearchRequest,
  ChatSearchResponse,
  TranscriptSearchPhase,
  TranscriptSearchStatusResponse,
} from '../../contract/chat-search.js';
import {
  parseChatSnapshotResponse,
  type ChatSnapshotResponse,
} from '../../contract/chat-snapshot.js';
import type { TransientFeedRow } from '../../contract/chat-transient-feed.js';
import {
  parseReorderChatResponse,
  parseSortChatOrderResponse,
  type ReorderChatRequest,
  type ReorderChatResponse,
  type SortChatOrderRequest,
  type SortChatOrderResponse,
} from '../../contract/chat-order-contracts.js';
import type {
  GenerateChatTitleRequest,
  GenerateChatTitleResponse,
} from '../../contract/chat-title-contracts.js';
import type {
  RefinePromptRequest,
  RefinePromptResponse,
} from '../../contract/prompt-refinement.js';
import {
  normalizeScheduledPromptsSnapshot,
  normalizeCreateScheduledPromptResponse,
  type CreateScheduledPromptRequest,
  type CreateScheduledPromptResponse,
  type ScheduledPromptsSnapshot,
} from '../../contract/scheduled-prompts.js';
import {
  parseChatExecutionControlState,
	type ChatExecutionControlState,
} from '../../contract/chat-execution-control.js';
import {
  parseResendCandidates,
  parseTranscriptMessages,
  type ResendCandidate,
  type TranscriptMessage,
  type TranscriptReadPurpose,
} from '../../contract/chat-view.js';
import {
  normalizeRemoteSettingsSnapshot,
  type RemoteSettingsSnapshot,
  type UpdateRemoteSettingsInput,
} from '../../contract/settings.js';
import {
  ChatTransientFeedMutationMessage,
  type AgentRunFailedMessage,
  type AgentRunFinishedMessage,
  type ChatMessagesMessage,
  type ChatReloadedMessage,
  type ChatProcessingUpdatedMessage,
  type ChatSubscribedMessage,
  type ClientRequestErrorMessage,
  type ReconnectStateMessage,
  type WsPongMessage,
} from '../../contract/ws-events.js';
import {
  ChatReloadRequest,
  ChatSubscribeRequest,
  ReconnectStateQueryRequest,
  WsPingRequest,
  type ClientWsMessage,
} from '../../contract/ws-requests.js';
import { Deferred, withTimeout } from './deferred.js';
import { STARTUP_PREFERENCES_EXCEPTIONS, type StartupPreferencesException } from './startup-preferences-inventory.js';
import {
  matchesStartupSelection, StartupPreferencesObserver, StartupPreferencesRevisions, startupSelection, type SettingsPublication,
} from './startup-preferences-observer.js';
import { INTEGRATION_ANTHROPIC_API_KEY } from './anthropic-test-contract.js';
import { INTEGRATION_OPENAI_API_KEY } from './openai-test-contract.js';
import { WsProtocolOrderVerifier } from './ws-protocol-order-verifier.js';

export interface HttpExchange {
  method: string;
  path: string;
  status: number;
  errorCode?: ErrorCode;
  requestBody?: unknown;
  responseBody?: unknown;
}

export interface ConfiguredTestProvider {
  providerId: string;
  endpointId: string;
  model: string;
  protocol: ApiProtocol;
}

export interface ConfiguredDirectTestAgent {
  agentId: AgentId;
  agentSettings: AgentSettingsEnvelope;
  provider: ConfiguredTestProvider;
}

export interface DirectTestAgents {
  openAi: ConfiguredDirectTestAgent;
  openAiResponses: ConfiguredDirectTestAgent;
  anthropic: ConfiguredDirectTestAgent;
}

export interface DirectStartInput {
  executorId?: string | null;
  chatId: string;
  content: string;
  projectPath: string;
  agent: ConfiguredDirectTestAgent;
  clientRequestId?: string;
  clientMessageId?: string;
  orderedPreambleIds?: string[];
}

export interface DirectRunInput {
  chatId: string;
  content: string;
  agent: ConfiguredDirectTestAgent;
  clientRequestId?: string;
  clientMessageId?: string;
}

export interface DirectHandoffInput extends DirectRunInput {
  executorId?: string | null;
  projectPath?: string;
  expectedAgentOwnershipEpoch?: string;
}

export interface ChatMessagesPage {
  chatId: string;
  messages: TranscriptMessage[];
  transcriptViewId: string;
  lastOrdinal: number;
  pageOldestOrdinal: number;
  pageNewestOrdinal: number;
  nextBeforeOrdinal: number | null;
  resendCandidates: ResendCandidate[];
  hasMore: boolean;
  limit: number;
}

interface EventRecord {
  raw: unknown;
  parsed: ServerWsMessage;
  receivedAt: number;
}

interface EventWaiter {
  afterIndex: number;
  predicate: (message: ServerWsMessage) => boolean;
  resolve(message: ServerWsMessage): void;
  reject(error: unknown): void;
}

interface GarconWebSocket {
  readonly readyState: number;
  addEventListener(
    type: string,
    listener: EventListenerOrEventListenerObject | null,
    options?: boolean | AddEventListenerOptions,
  ): void;
  close(code?: number, reason?: string): void;
  send(data: string): void;
}

export interface GarconTestClientOptions {
  executorId?: string;
  authToken?: string | null;
  createWebSocket?: (url: string, protocols: string[]) => GarconWebSocket;
  beforeConnect?: (client: GarconTestClient) => Promise<void>;
  startupPreferences?: StartupPreferencesRevisions;
  redactSensitiveDiagnostics?: boolean;
  requestTimeoutMs?: number;
}

export type RequestTimeoutOptions = Pick<GarconTestClientOptions, 'requestTimeoutMs'>;
type RequestTraceOptions = { trace?: 'omit' };

export type CommittedUserInputMessage = ChatMessagesMessage;

const WEB_SOCKET_OPEN = 1;
const WEB_SOCKET_CLOSED = 3;
const REQUEST_TIMEOUT_MS = 20_000;
const BROWSER_PAGE_LOAD_TIMEOUT_MS = 45_000;
const SAFE_DIAGNOSTIC_STRING_KEYS = new Set([
  'agentid',
  'code',
  'method',
  'permissionmode',
  'requesttype',
  'status',
  'stopintent',
  'thinkingmode',
  'timestamp',
  'type',
]);

export class UnavailableChatHistoryError extends Error {
  constructor(
    readonly chatId: string,
    readonly historyState: {
      kind: 'deferred' | 'degraded';
      errorCode?: string;
      retryable?: boolean;
      message?: string;
    },
  ) {
    super(`Chat ${chatId} history is ${historyState.kind}`);
    this.name = 'UnavailableChatHistoryError';
  }
}

export class GarconApiError extends Error {
  constructor(
    readonly status: number,
    readonly body: unknown,
    readonly method: string,
    readonly path: string,
  ) {
    super(`${method} ${path} returned ${status}: ${JSON.stringify(body)}`);
    this.name = 'GarconApiError';
  }
}

export function httpFailureIdentity(status: number, body: unknown): {
  status: number;
  errorCode?: ErrorCode;
} | undefined {
  if (!Number.isInteger(status) || status < 300 || status > 599) return;
  const code = isRecord(body) && body.success === false && body.errorCode;
  return isErrorCode(code) ? { status, errorCode: code } : { status };
}

export function isDefiniteStartRefusal(error: unknown): boolean {
  return error instanceof GarconApiError && error.path === '/api/v1/chats/start'
    && [400, 401, 403, 404, 409, 413, 422, 429].includes(error.status);
}

export async function acceptPermissionReview<T>(
  send: (permissionConfirmation: PermissionConfirmation | undefined) => Promise<T>,
): Promise<T> {
  try {
    return await send(undefined);
  } catch (error) {
    const review = error instanceof GarconApiError && error.status === 409 && isRecord(error.body)
      && error.body.errorCode === 'PERMISSION_REVIEW_REQUIRED'
      ? parsePermissionReview(error.body.permissionReview)
      : null;
    if (!review) throw error;
    return send(review.confirmation);
  }
}

export class GarconWsRequestError extends Error {
  constructor(readonly response: ClientRequestErrorMessage) {
    super(`${response.requestType} failed with ${response.code}: ${response.message}`);
    this.name = 'GarconWsRequestError';
  }
}

function redact(
  value: unknown,
  redactSensitiveDiagnostics = false,
  parentKey?: string,
): unknown {
  if (Array.isArray(value)) {
    return value.map((item) => redact(item, redactSensitiveDiagnostics, parentKey));
  }
  if (redactSensitiveDiagnostics && typeof value === 'string') {
    const normalized = parentKey?.toLowerCase() ?? '';
    return SAFE_DIAGNOSTIC_STRING_KEYS.has(normalized) || normalized.endsWith('id')
      ? value
      : '[REDACTED]';
  }
  if (!isRecord(value)) return value;
  return Object.fromEntries(Object.entries(value).map(([key, item]) => {
    const normalized = key.toLowerCase();
    if (
      normalized === 'apikey'
      || normalized === 'api_key'
      || normalized === 'authorization'
      || normalized === 'secret'
      || normalized === 'connectionurl'
      || normalized.endsWith('token')
    ) {
      return [key, '[REDACTED]'];
    }
    return [key, redact(item, redactSensitiveDiagnostics, key)];
  }));
}

function requiredString(value: unknown, field: string): string {
  if (typeof value !== 'string' || !value.trim()) throw new Error(`Invalid response field: ${field}`);
  return value;
}

function nonNegativeInteger(value: unknown, field: string): number {
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 0) {
    throw new Error(`Invalid response field: ${field}`);
  }
  return value;
}

function positiveInteger(value: unknown, field: string): number {
  const parsed = nonNegativeInteger(value, field);
  if (parsed === 0) throw new Error(`Invalid response field: ${field}`);
  return parsed;
}

async function responseBody(response: Response): Promise<unknown> {
  const text = await response.text();
  if (!text) return null;
  try {
    return JSON.parse(text) as unknown;
  } catch {
    throw new Error(`${response.status} response was not JSON: ${text}`);
  }
}

type PreviewTicketReply = Exclude<BrowserPreviewReply, { type: 'browser-preview-retired' }>;

export class GarconTestClient {
  readonly executorId: string;
  readonly #baseUrl: string;
  readonly #authToken: string | null;
  readonly #createWebSocket: (url: string, protocols: string[]) => GarconWebSocket;
  readonly #redactSensitiveDiagnostics: boolean;
  readonly #requestTimeoutMs: number | undefined;
  readonly #startupRevisions: StartupPreferencesRevisions | undefined;
  readonly #exchanges: HttpExchange[] = [];
  readonly #eventRecords: EventRecord[] = [];
  readonly #waiters = new Set<EventWaiter>();
  #receiveTail = Promise.resolve();
  #socket: GarconWebSocket | null = null;
  #closingSocket: GarconWebSocket | null = null;
  #socketGeneration = 0;
  #startupPreferences: StartupPreferencesObserver | undefined;
  readonly #tickets = new Map<string, Deferred<PreviewTicketReply>>();
  #protocolError: Error | null = null;

  private constructor(baseUrl: string, options: GarconTestClientOptions) {
    this.executorId = options.executorId ?? 'local';
    this.#baseUrl = baseUrl.replace(/\/$/, '');
    this.#authToken = options.authToken ?? null;
    this.#createWebSocket = options.createWebSocket ?? ((url, protocols) => new WebSocket(url, protocols));
    this.#redactSensitiveDiagnostics = options.redactSensitiveDiagnostics === true;
    this.#requestTimeoutMs = options.requestTimeoutMs;
    this.#startupRevisions = options.startupPreferences;
  }

  static async connect(baseUrl: string, options: GarconTestClientOptions = {}): Promise<GarconTestClient> {
    const client = new GarconTestClient(baseUrl, options);
    await client.#connectSocket(options.beforeConnect);
    return client;
  }

  get baseUrl(): string {
    return this.#baseUrl;
  }

  fetch(path: string, init: RequestInit = {}, options: RequestTimeoutOptions = {}): Promise<Response> {
    if (!path.startsWith('/') || path.startsWith('//')) throw new Error('Fixture requests require an app-relative path');
    const base = new URL(this.#baseUrl);
    const url = new URL(this.#baseUrl + path);
    if (url.origin !== base.origin) throw new Error('Fixture requests must stay on the controller origin');
    const headers = new Headers(init.headers);
    if (this.#authToken && !headers.has('Authorization')) headers.set('Authorization', `Bearer ${this.#authToken}`);
    const basePath = base.pathname.replace(/\/$/, '');
    const method = (init.method ?? 'GET').toUpperCase();
    const pageLoad = method === 'POST'
      && (url.pathname === `${basePath}/api/v1/browser/tabs` || url.pathname === `${basePath}/api/v1/browser/tabs/navigate`);
    const timeoutMs = options.requestTimeoutMs ?? this.#requestTimeoutMs
      ?? (pageLoad ? BROWSER_PAGE_LOAD_TIMEOUT_MS : REQUEST_TIMEOUT_MS);
    const timeout = AbortSignal.timeout(timeoutMs);
    const signal = init.signal ? AbortSignal.any([init.signal, timeout]) : timeout;
    return fetch(url, { ...init, method, headers, signal }).catch((error: unknown) => {
      if (!timeout.aborted || init.signal?.aborted) throw error;
      throw new Error(`${method} ${url.pathname} did not respond within ${timeoutMs} ms`, { cause: error });
    });
  }

  markEvents(): number {
    return this.#eventRecords.length;
  }

  events(): readonly ServerWsMessage[] {
    return this.#eventRecords.map((record) => record.parsed);
  }

  eventsSince(index: number): readonly ServerWsMessage[] {
    return this.#eventRecords.slice(index).map((record) => record.parsed);
  }

  rawEvents(): readonly unknown[] {
    return this.#eventRecords.map((record) => record.raw);
  }

  eventRecords(): readonly EventRecord[] {
    if (!this.#redactSensitiveDiagnostics) return this.#eventRecords.slice();
    return this.#eventRecords.map((record) => ({
      raw: redact(record.raw, true),
      parsed: redact(record.parsed, true) as ServerWsMessage,
      receivedAt: record.receivedAt,
    }));
  }

  exchanges(): readonly HttpExchange[] {
    return this.#exchanges.slice();
  }

  async reconnect(): Promise<void> {
    await this.#connectSocket();
  }

  async #connectSocket(beforeConnect?: GarconTestClientOptions['beforeConnect']): Promise<void> {
    await this.#waitForReceives();
    this.assertProtocolHealthy();
    if (this.#socket && this.#socket.readyState === WEB_SOCKET_OPEN) return;
    const startup = this.prepareSocketClose();
    if (startup) await startup;
    const wsUrl = this.#baseUrl.replace(/^http/, 'ws') + '/ws';
    if (beforeConnect) await beforeConnect(this);
    const socket = this.#createWebSocket(wsUrl, webSocketProtocolsForAuth(this.#authToken));
    const order = new WsProtocolOrderVerifier(process.env.GARCON_TEST_CONTROLLER === 'original' ? 'original' : 'rust');
    this.#socket = socket;
    this.#closingSocket = null;
    this.#socketGeneration++;
    this.#startupPreferences = undefined;
    const opened = new Deferred<void>();
    socket.addEventListener('open', () => opened.resolve());
    socket.addEventListener('error', () => opened.reject(new Error(`WebSocket failed to connect: ${wsUrl}`)));
    socket.addEventListener('message', (event) => {
      if (this.#socket !== socket) return;
      const data = (event as MessageEvent).data as string | ArrayBuffer | Blob;
      this.#receiveTail = this.#receiveTail.then(() => this.#receiveMessage(socket, order, data));
    });
    await withTimeout(opened.promise, 10_000, () => `Timed out connecting WebSocket: ${wsUrl}`);
  }

  async disconnect(): Promise<void> {
    const socket = this.#socket;
    if (!socket) return;
    try {
      const startup = this.prepareSocketClose();
      if (startup) await startup;
    } finally {
      if (socket.readyState !== WEB_SOCKET_CLOSED) {
        const closed = new Deferred<void>();
        socket.addEventListener('close', () => closed.resolve(), { once: true });
        socket.close(1000, 'integration reconnect');
        await withTimeout(closed.promise, 5_000, () => 'Timed out closing integration WebSocket');
      }
      if (this.#socket === socket) {
        this.#socket = null;
        this.#closingSocket = null;
        this.#startupPreferences = undefined;
      }
    }
  }

  prepareSocketClose(): Promise<void> | undefined {
    this.#closingSocket = this.#socket;
    return this.#startupPreferences?.prepareClose();
  }

  async waitForStartupPreferences(_boundary?: StartupPreferencesException<'early'>): Promise<void> {
    await this.#startupPreferences?.drain();
  }

  async close(): Promise<void> {
    try {
      await this.disconnect();
    } finally {
      await this.#waitForReceives();
      const error = new Error('Garcon test client closed');
      for (const waiter of this.#waiters) waiter.reject(error);
      this.#waiters.clear();
      this.assertProtocolHealthy();
    }
  }

  assertProtocolHealthy(): void {
    if (this.#protocolError) throw this.#protocolError;
  }

  async createOpenAiProvider(providerBaseUrl: string): Promise<ConfiguredTestProvider> {
    const created = await this.post<ApiProviderCatalogEntry>(`/api/v1/api-providers?executorId=${encodeURIComponent(this.executorId)}`, {
      templateId: 'custom',
      label: 'Integration Fake OpenAI',
      endpoint: {
        protocol: 'openai-compatible',
        baseUrl: `${providerBaseUrl.replace(/\/$/, '')}/v1`,
        apiKey: INTEGRATION_OPENAI_API_KEY,
        capabilities: { chatCompletions: true, responses: false },
        defaultModel: 'integration-echo',
        models: [{ value: 'integration-echo', label: 'Integration Echo' }],
        supportsImages: false,
        modelDiscovery: 'openai-models',
      },
    });
    const endpoint = created.endpoints[0];
    if (!endpoint) throw new Error('Created provider did not contain an endpoint');
    return {
      providerId: created.id,
      endpointId: endpoint.id,
      model: 'integration-echo',
      protocol: 'openai-compatible',
    };
  }

  async createOpenAiResponsesProvider(providerBaseUrl: string): Promise<ConfiguredTestProvider> {
    const model = 'integration-responses-echo';
    const created = await this.post<ApiProviderCatalogEntry>(`/api/v1/api-providers?executorId=${encodeURIComponent(this.executorId)}`, {
      templateId: 'custom',
      label: 'Integration Fake OpenAI Responses',
      endpoint: {
        protocol: 'openai-compatible',
        baseUrl: `${providerBaseUrl.replace(/\/$/, '')}/v1`,
        apiKey: INTEGRATION_OPENAI_API_KEY,
        capabilities: { chatCompletions: false, responses: true },
        defaultModel: model,
        models: [{ value: model, label: 'Integration Responses Echo' }],
        supportsImages: false,
        modelDiscovery: 'openai-models',
      },
    });
    const endpoint = created.endpoints[0];
    if (!endpoint) throw new Error('Created Responses provider did not contain an endpoint');
    return {
      providerId: created.id,
      endpointId: endpoint.id,
      model,
      protocol: 'openai-compatible',
    };
  }

  async createAnthropicProvider(
    providerBaseUrl: string,
    { supportsImages = true }: { supportsImages?: boolean } = {},
  ): Promise<ConfiguredTestProvider> {
    const model = 'integration-anthropic-echo';
    const created = await this.post<ApiProviderCatalogEntry>(`/api/v1/api-providers?executorId=${encodeURIComponent(this.executorId)}`, {
      templateId: 'custom',
      label: 'Integration Fake Anthropic',
      endpoint: {
        protocol: 'anthropic-messages',
        baseUrl: `${providerBaseUrl.replace(/\/$/, '')}/v1`,
        apiKey: INTEGRATION_ANTHROPIC_API_KEY,
        defaultModel: model,
        models: [{ value: model, label: 'Integration Anthropic Echo' }],
        supportsImages,
        modelDiscovery: 'anthropic-models',
      },
    });
    const endpoint = created.endpoints[0];
    if (!endpoint) throw new Error('Created Anthropic provider did not contain an endpoint');
    return {
      providerId: created.id,
      endpointId: endpoint.id,
      model,
      protocol: 'anthropic-messages',
    };
  }

  listAgentCatalog(): Promise<AgentCatalog> {
    return this.get<AgentCatalog>(`/api/v1/agents?executorId=${encodeURIComponent(this.executorId)}`);
  }

  listChats(): Promise<ChatListResponse> {
    return this.get<ChatListResponse>('/api/v1/chats');
  }

  async reorderChat(request: ReorderChatRequest): Promise<ReorderChatResponse> {
    const response = await this.post<unknown>('/api/v1/chats/reorder', request);
    const parsed = parseReorderChatResponse(response);
    if (!parsed) throw new Error(`Invalid chat reorder response: ${JSON.stringify(response)}`);
    return parsed;
  }

  async sortChatOrder(request: SortChatOrderRequest): Promise<SortChatOrderResponse> {
    const response = await this.post<unknown>('/api/v1/chats/sort', request);
    const parsed = parseSortChatOrderResponse(response);
    if (!parsed) {
      throw new Error(`Invalid chat order sort response: ${JSON.stringify(response)}`);
    }
    return parsed;
  }

  togglePinned(chatId: string): Promise<{ success: boolean; isPinned: boolean }> {
    return this.post('/api/v1/chats/pin', { chatId });
  }

  toggleArchive(chatId: string): Promise<{ success: boolean; isArchived: boolean }> {
    return this.post('/api/v1/chats/archive', { chatId });
  }

  generateChatTitle(request: GenerateChatTitleRequest): Promise<GenerateChatTitleResponse> {
    return this.post<GenerateChatTitleResponse>('/api/v1/chats/title/generate', request);
  }

  refinePrompt(request: RefinePromptRequest): Promise<RefinePromptResponse> {
    return this.post<RefinePromptResponse>('/api/v1/prompts/refine', request);
  }

  updateSessionName(chatId: string, title: string): Promise<{ success: boolean }> {
    return this.put('/api/v1/app/session-name', { chatId, title });
  }

  async getScheduledPrompts(): Promise<ScheduledPromptsSnapshot> {
    const response = await this.get<unknown>('/api/v1/scheduled-prompts');
    const snapshot = normalizeScheduledPromptsSnapshot(response);
    if (!snapshot) throw new Error(`Invalid scheduled prompts response: ${JSON.stringify(response)}`);
    return snapshot;
  }

  async createScheduledPrompt(
    request: CreateScheduledPromptRequest,
  ): Promise<CreateScheduledPromptResponse> {
    const response = await this.post<unknown>('/api/v1/scheduled-prompts', request);
    const result = normalizeCreateScheduledPromptResponse(response);
    if (!result) throw new Error('Invalid scheduled prompt creation response');
    return result;
  }

  updateSettings(patch: UpdateRemoteSettingsInput): Promise<{
    success: boolean;
    settings: RemoteSettingsSnapshot;
  }> {
    return this.put('/api/v1/app/settings', patch);
  }

  #sendStart(request: StartChatCommandRequest): Promise<StartChatCommandResponse> {
    return this.post('/api/v1/chats/start', {
      ...(this.executorId === 'local' ? {} : { executorId: this.executorId }), ...request,
    });
  }

  startChat(request: StartChatCommandRequest, exception?: StartupPreferencesException<'raw' | 'verified-refusal'>): Promise<StartChatCommandResponse> {
    const entry = exception ? STARTUP_PREFERENCES_EXCEPTIONS[exception] : undefined;
    if (!this.#startupRevisions || request.origin !== 'interactive' || entry?.kind === 'raw') return this.#sendStart(request);
    return this.#observeInteractiveStart(request, async () => {
      const accepted = await this.#sendStart(request);
      return { accepted, value: accepted };
    }, entry?.kind === 'verified-refusal' ? entry.status : undefined);
  }

  startDirectChat(input: DirectStartInput, exception?: StartupPreferencesException<'raw' | 'verified-refusal'>): Promise<StartChatCommandResponse> {
    return this.startChat(this.directStartRequest(input), exception);
  }

  observeInteractiveStart<T>(
    request: StartChatCommandRequest,
    send: () => Promise<{ accepted: StartChatCommandResponse | null; value: T }>,
  ): Promise<T> {
    return this.#observeInteractiveStart(request, send);
  }

  async #observeInteractiveStart<T>(
    request: StartChatCommandRequest,
    send: () => Promise<{ accepted: StartChatCommandResponse | null; value: T }>,
    expectedRefusalStatus?: number,
  ): Promise<T> {
    if (request.origin !== 'interactive' || !this.#startupRevisions) return (await send()).value;
    const observer = this.#startupObserver(this.#startupRevisions);
    const result = await observer.observe(`start request ${request.clientRequestId}`, 1, send, ({ accepted }) => {
      if (!accepted || accepted.status === 'duplicate') return null;
      const selection = startupSelection(request, this.executorId, accepted);
      return {
        count: 1,
        detail: { turnId: accepted.turnId, selection },
        matches: ([snapshot]) => matchesStartupSelection(snapshot!, selection),
      };
    }, async (error, before) => {
      if (isDefiniteStartRefusal(error)) return true;
      if (expectedRefusalStatus === undefined || !(error instanceof GarconApiError) || error.status !== expectedRefusalStatus) return false;
      const after = await withTimeout(this.#startupSettings(), 2_000, () => 'Settings refusal check timed out').catch(() => null);
      return after?.version === before.version;
    });
    return result.value;
  }

  observeStartupPreferencesBatch<T>(
    exception: StartupPreferencesException<'batch'>,
    run: (start: (request: StartChatCommandRequest) => Promise<StartChatCommandResponse>) => Promise<T>,
    publication: SettingsPublication,
  ): Promise<T> {
    const send = () => run(request => this.#sendStart(request));
    if (!this.#startupRevisions) return send();
    const observer = this.#startupObserver(this.#startupRevisions);
    return observer.observe(exception, publication.count, send, () => publication, () => false);
  }

  async #startupSettings(): Promise<RemoteSettingsSnapshot> {
    const value = await this.request<unknown>('GET', '/api/v1/app/settings');
    const snapshot = normalizeRemoteSettingsSnapshot(value);
    if (!snapshot) throw new Error('Cannot read startup preferences baseline: invalid settings snapshot');
    return snapshot;
  }

  #startupObserver(revisions: StartupPreferencesRevisions): StartupPreferencesObserver {
    const socket = this.#socket;
    if (socket?.readyState !== WEB_SOCKET_OPEN || this.#closingSocket === socket) {
      throw new Error('Interactive start requires an open observing socket');
    }
    if (this.#startupPreferences) return this.#startupPreferences;
    const observer = this.#startupPreferences = new StartupPreferencesObserver(
      this.#socketGeneration,
      () => this.#startupSettings(),
      value => JSON.stringify(redact(value, this.#redactSensitiveDiagnostics)),
      revisions,
    );
    socket.addEventListener('close', () => {
      void this.#waitForReceives().then(() => observer.closed());
    }, { once: true });
    return observer;
  }

  directStartRequest(input: DirectStartInput): StartChatCommandRequest {
    return {
      ...(input.executorId === undefined ? (this.executorId === 'local' ? {} : { executorId: this.executorId }) : { executorId: input.executorId }),
      origin: 'interactive',
      clientRequestId: input.clientRequestId ?? crypto.randomUUID(),
      clientMessageId: input.clientMessageId ?? crypto.randomUUID(),
      chatId: input.chatId,
      agentId: input.agent.agentId,
      projectPath: input.projectPath,
      model: input.agent.provider.model,
      apiProviderId: input.agent.provider.providerId,
      modelEndpointId: input.agent.provider.endpointId,
      modelProtocol: input.agent.provider.protocol,
      permissionMode: 'default',
      thinkingMode: 'none',
      agentSettings: input.agent.agentSettings,
      command: input.content,
      ...(input.orderedPreambleIds === undefined
        ? {}
        : { orderedPreambleIds: input.orderedPreambleIds }),
    };
  }

  async runChat(
    request: Omit<AgentRunCommandRequest, 'transcriptViewId'>
      & { transcriptViewId?: string },
  ): Promise<AgentTurnCommandResponse> {
    return this.post<AgentTurnCommandResponse>('/api/v1/chats/run', {
      ...request,
      transcriptViewId: request.transcriptViewId ?? await this.#currentTranscriptViewId(request.chatId),
    });
  }

  runDirectChat(input: DirectRunInput): Promise<CommandAcceptedResponse> {
    return this.runChat(this.directRunRequest(input));
  }

  async handoffDirectChat(input: DirectHandoffInput): Promise<AgentTurnCommandResponse> {
    const expectedAgentOwnershipEpoch = input.expectedAgentOwnershipEpoch
      ?? (await this.listChats()).sessions.find((chat) => chat.id === input.chatId)?.agentOwnershipEpoch;
    if (!expectedAgentOwnershipEpoch) {
      throw new Error(`Chat ${input.chatId} has no ownership epoch for an agent handoff`);
    }
    return this.runChat({
      clientRequestId: input.clientRequestId ?? crypto.randomUUID(),
      clientMessageId: input.clientMessageId ?? crypto.randomUUID(),
      chatId: input.chatId,
      command: input.content,
      handoff: this.directHandoffRequest({ ...input, expectedAgentOwnershipEpoch }),
    });
  }

  directHandoffRequest(
    input: Pick<DirectHandoffInput, 'agent' | 'executorId' | 'projectPath'> & { expectedAgentOwnershipEpoch: string },
  ): NonNullable<AgentRunCommandRequest['handoff']> {
    return {
      expectedAgentOwnershipEpoch: input.expectedAgentOwnershipEpoch,
      target: {
        ...(input.executorId === undefined ? {} : { executorId: input.executorId }),
        ...(input.projectPath === undefined ? {} : { projectPath: input.projectPath }),
        agentId: input.agent.agentId,
        model: input.agent.provider.model,
        apiProviderId: input.agent.provider.providerId,
        modelEndpointId: input.agent.provider.endpointId,
        modelProtocol: input.agent.provider.protocol,
        permissionMode: 'default',
        thinkingMode: 'none',
        agentSettings: input.agent.agentSettings,
      },
    };
  }

  directRunRequest(input: DirectRunInput): Omit<AgentRunCommandRequest, 'transcriptViewId'> {
    return {
      clientRequestId: input.clientRequestId ?? crypto.randomUUID(),
      clientMessageId: input.clientMessageId ?? crypto.randomUUID(),
      chatId: input.chatId,
      command: input.content,
      permissionMode: 'default',
      thinkingMode: 'none',
      agentSettings: input.agent.agentSettings,
      model: input.agent.provider.model,
      apiProviderId: input.agent.provider.providerId,
      modelEndpointId: input.agent.provider.endpointId,
      modelProtocol: input.agent.provider.protocol,
    };
  }

  forkChat(request: ForkChatCommandRequest): Promise<ForkChatResponse> {
    return this.post<ForkChatResponse>('/api/v1/chats/fork', request);
  }

  async captureForkSource(chatId: string): Promise<ForkSourceExpectation> {
    const { chat, transcript } = await this.getChatSnapshot(chatId);
    const executorId = effectiveExecutorId(chat.executorId);
    if (chat.id !== chatId || executorId !== this.executorId || transcript.availability !== 'available') {
      throw new Error('Fork source is unavailable on the selected executor');
    }
    let providerRevision: number | null = null;
    if (chat.apiProviderId) {
      const { apiProviders } = await this.listAgentCatalog();
      const provider = apiProviders.find(entry => entry.id === chat.apiProviderId);
      if (!provider) throw new Error('Fork source provider is unavailable');
      providerRevision = provider.revision;
    }
    return {
      agentId: chat.agentId, agentOwnershipEpoch: chat.agentOwnershipEpoch,
      transcriptViewId: transcript.transcriptViewId, executorId, projectPath: chat.projectPath,
      permissionMode: chat.permissionMode, model: chat.model ?? '', apiProviderId: chat.apiProviderId,
      modelEndpointId: chat.modelEndpointId, modelProtocol: chat.modelProtocol, providerRevision,
    };
  }

  forkRunChat(request: Pick<ForkRunCommandRequest,
    'sourceChatId' | 'chatId' | 'command' | 'clientRequestId' | 'clientMessageId' | 'images' | 'allowHandoffFork'
  > & { expectedSource: ForkSourceExpectation }): Promise<ForkRunCommandResponse> {
    return this.post<ForkRunCommandResponse>('/api/v1/chats/fork-run', request);
  }

  async sendPermissionDecision(
    request: Omit<PermissionDecisionCommandRequest, 'control'> & {
      readonly control?: PermissionDecisionCommandRequest['control'];
    },
  ): Promise<CommandAcceptedResponse> {
    const control = request.control ?? await this.#permissionControl(
      request.chatId,
      request.permissionOccurrenceId,
    );
    return this.post<CommandAcceptedResponse>(
      '/api/v1/chats/permissions/decision',
      { ...request, control },
    );
  }

  async getChatSnapshot(chatId: string, messageLimit = 1): Promise<ChatSnapshotResponse> {
    const query = new URLSearchParams({ chatId, limit: String(messageLimit) });
    return parseChatSnapshotResponse(
      await this.get<unknown>(`/api/v1/chats/snapshot?${query}`),
    );
  }

  async #permissionControl(
    chatId: string,
    permissionOccurrenceId: string,
  ): Promise<PermissionDecisionCommandRequest['control']> {
    const snapshot = await this.getChatSnapshot(chatId, 0);
    const rows = snapshot.transientFeed.rows.filter((candidate) => (
      candidate.permissionOccurrenceId === permissionOccurrenceId
      && candidate.message.type === 'permission-request'
    ));
    if (rows.length !== 1) {
      throw new Error(
        `Expected one transient permission for ${permissionOccurrenceId}, found ${rows.length}`,
      );
    }
    const row = rows[0]!;
    return {
      serverInstanceId: snapshot.transientFeed.serverInstanceId,
      chatId,
      runId: row.runId,
      permissionOccurrenceId: row.permissionOccurrenceId,
    };
  }

  async updateProjectPath(
    request: Pick<ProjectPathPatchRequest, 'chatId' | 'projectPath' | 'permissionConfirmation'>,
  ): Promise<ProjectPathPatchResponse> {
    const { chat } = await this.getChatSnapshot(request.chatId);
    return this.patch<ProjectPathPatchResponse>('/api/v1/chats/project-path', {
      ...request,
      expectedExecutorId: chat.executorId ?? 'local',
      expectedAgentOwnershipEpoch: chat.agentOwnershipEpoch,
      expectedProjectPath: chat.projectPath,
    } satisfies ProjectPathPatchRequest);
  }

  deleteChat(chatId: string): Promise<{ success: boolean }> {
    return this.delete<{ success: boolean }>('/api/v1/chats', { chatId });
  }

  searchChats(request: ChatSearchRequest): Promise<ChatSearchResponse> {
    return this.post<ChatSearchResponse>('/api/v1/chats/search', request);
  }

  async timedSearchChats(request: ChatSearchRequest): Promise<{
    status: number;
    elapsedMs: number;
    body: ChatSearchResponse & { error?: string; errorCode?: string };
  }> {
    const started = performance.now();
    const { response, parsed } = await this.requestRaw('POST', '/api/v1/chats/search', request);
    return {
      status: response.status,
      elapsedMs: performance.now() - started,
      body: parsed as ChatSearchResponse & { error?: string; errorCode?: string },
    };
  }

  async timedGet(path: string): Promise<{ status: number; elapsedMs: number }> {
    const started = performance.now();
    const { response } = await this.requestRaw('GET', path);
    return { status: response.status, elapsedMs: performance.now() - started };
  }

  async waitForSearchPhase(
    phases: readonly TranscriptSearchPhase[],
    options: { timeoutMs: number; matches?: (status: TranscriptSearchStatusResponse) => boolean } & RequestTraceOptions,
  ): Promise<TranscriptSearchStatusResponse> {
    return this.waitForSearchStatus(
      (status) => phases.includes(status.phase) && (options.matches?.(status) ?? true),
      `search phase ${JSON.stringify(phases)}`,
      options,
    );
  }

  async waitForSearchStatus(
    matches: (status: TranscriptSearchStatusResponse) => boolean,
    description: string,
    options: { timeoutMs: number } & RequestTraceOptions,
  ): Promise<TranscriptSearchStatusResponse> {
    const deadline = Date.now() + options.timeoutMs;
    let last: TranscriptSearchStatusResponse | null = null;
    while (Date.now() < deadline) {
      last = await this.request<TranscriptSearchStatusResponse>('GET', '/api/v1/chats/search/status');
      if (matches(last)) return last;
      await Bun.sleep(250);
    }
    throw new Error(
      `Timed out waiting for ${description} to match. Last: ${JSON.stringify(last)}`,
    );
  }

  async waitForChatSearch(
    request: ChatSearchRequest,
    predicate: (response: ChatSearchResponse) => boolean,
    options: { timeoutMs?: number } = {},
  ): Promise<ChatSearchResponse> {
    const deadline = Date.now() + (options.timeoutMs ?? 10_000);
    let last: ChatSearchResponse | null = null;
    while (Date.now() < deadline) {
      last = await this.searchChats(request);
      if (predicate(last)) return last;
      await new Promise<void>((resolve) => setTimeout(resolve, 25));
    }
    throw new Error(
      `Timed out waiting for chat search ${JSON.stringify(request)}. Last response: ${JSON.stringify(last)}`,
    );
  }

  markChatsRead(entries: MarkChatsReadEntry[]): Promise<MarkChatsReadResponse> {
    const request: MarkChatsReadRequest = { entries };
    return this.post<MarkChatsReadResponse>('/api/v1/chats/read', request);
  }

  async enqueue(
    request: Omit<QueueEntryCreateCommandRequest, 'transcriptViewId' | 'clientMessageId'>
      & { transcriptViewId?: string; clientMessageId?: string },
  ): Promise<QueueEntryCommandResponse> {
    return this.post<QueueEntryCommandResponse>('/api/v1/chats/queue/entries', {
      ...request,
      clientMessageId: request.clientMessageId ?? crypto.randomUUID(),
      transcriptViewId: request.transcriptViewId ?? await this.#currentTranscriptViewId(request.chatId),
    });
  }

  async steer(
    request: Omit<SteerCommandRequest, 'transcriptViewId'> & { transcriptViewId?: string },
  ): Promise<SteerCommandResponse | QueuedSteerCommandResponse> {
    return this.post<SteerCommandResponse | QueuedSteerCommandResponse>('/api/v1/chats/steer', {
      ...request,
      transcriptViewId: request.transcriptViewId ?? await this.#currentTranscriptViewId(request.chatId),
    });
  }

  async steerQueued(
    request: Omit<QueueEntrySteerCommandRequest, 'transcriptViewId'>
      & { transcriptViewId?: string; clientMessageId?: string },
  ): Promise<QueueEntrySteerCommandResponse | QueuedQueueEntrySteerCommandResponse> {
    const { clientMessageId: _legacyClientMessageId, ...command } = request;
    return this.post<QueueEntrySteerCommandResponse | QueuedQueueEntrySteerCommandResponse>('/api/v1/chats/queue/entries/steer', {
      ...command,
      transcriptViewId: request.transcriptViewId ?? await this.#currentTranscriptViewId(request.chatId),
    });
  }

  enqueueNew(chatId: string, content: string): Promise<QueueEntryCommandResponse> {
    return this.enqueue({ chatId, content, clientRequestId: crypto.randomUUID() });
  }

  async #currentTranscriptViewId(chatId: string): Promise<string> {
    return (await this.getMessages(chatId, { limit: 1 })).transcriptViewId;
  }

  replaceQueued(request: QueueEntryReplaceCommandRequest): Promise<QueueEntryCommandResponse> {
    return this.put<QueueEntryCommandResponse>('/api/v1/chats/queue/entries', request);
  }

  deleteQueued(request: QueueEntryDeleteCommandRequest): Promise<QueueEntryDeleteResponse> {
    return this.delete<QueueEntryDeleteResponse>('/api/v1/chats/queue/entries', request);
  }

  moveQueued(request: QueueEntryMoveCommandRequest): Promise<QueueEntryCommandResponse> {
    return this.put<QueueEntryCommandResponse>('/api/v1/chats/queue/entries/move', request);
  }

  pauseQueue(chatId: string): Promise<QueueMutationResponse> {
    return this.post<QueueMutationResponse>('/api/v1/chats/queue/pause', { chatId });
  }

  resumeQueue(chatId: string, pauseId: string): Promise<QueueMutationResponse> {
    return this.post<QueueMutationResponse>('/api/v1/chats/queue/resume', { chatId, pauseId });
  }

  clearQueue(chatId: string): Promise<QueueMutationResponse> {
    return this.post<QueueMutationResponse>('/api/v1/chats/queue/clear', { chatId });
  }

  stopChat(request: AgentStopCommandRequest): Promise<AgentStopResponse> {
    return this.post<AgentStopResponse>('/api/v1/chats/stop', request);
  }

  interruptAndSend(request: AgentInterruptAndSendCommandRequest): Promise<AgentInterruptAndSendResponse> {
    return this.post<AgentInterruptAndSendResponse>('/api/v1/chats/interrupt-and-send', request);
  }

  async getExecutionControl(chatId: string): Promise<ChatExecutionControlState> {
    const response = await this.get<Record<string, unknown>>(
      `/api/v1/chats/queue?chatId=${encodeURIComponent(chatId)}`,
    );
    const control = parseChatExecutionControlState(response.control);
    if (!control) throw new Error(`Invalid execution control response: ${JSON.stringify(response)}`);
    return control;
  }

  async getMessages(
    chatId: string,
    options: { limit?: number } & (
      | {
          beforeOrdinal?: undefined;
          transcriptViewId?: never;
          purpose?: TranscriptReadPurpose;
        }
      | {
          beforeOrdinal: number;
          transcriptViewId: string;
          purpose?: never;
        }
    ) = {},
  ): Promise<ChatMessagesPage> {
    const query = new URLSearchParams({
      chatId,
      limit: String(options.limit ?? 100),
    });
    if (options.beforeOrdinal !== undefined) {
      query.set('beforeOrdinal', String(options.beforeOrdinal));
      query.set('transcriptViewId', options.transcriptViewId);
    }
    if (options.purpose !== undefined) query.set('purpose', options.purpose);
    const response = await this.get<Record<string, unknown>>(`/api/v1/chats/messages?${query}`);
    const historyState = response.historyState as { kind?: unknown } | undefined;
    if (historyState && historyState.kind !== 'complete') {
      throw new UnavailableChatHistoryError(
        requiredString(response.chatId, 'chatId'),
        historyState as UnavailableChatHistoryError['historyState'],
      );
    }
    const messages = parseTranscriptMessages(response.messages);
    if (!messages) throw new Error(`Invalid messages response: ${JSON.stringify(response)}`);
    const resendCandidates = parseResendCandidates(response.resendCandidates);
    if (!resendCandidates) {
      throw new Error(`Invalid resend candidates response: ${JSON.stringify(response)}`);
    }
    if (typeof response.hasMore !== 'boolean') throw new Error('Invalid messages response: hasMore');
    const nextBeforeOrdinal = response.nextBeforeOrdinal === null
      ? null
      : positiveInteger(response.nextBeforeOrdinal, 'nextBeforeOrdinal');
    if (response.hasMore !== (nextBeforeOrdinal !== null)) {
      throw new Error('Invalid messages response: hasMore/nextBeforeOrdinal');
    }
    return {
      chatId: requiredString(response.chatId, 'chatId'),
      messages,
      transcriptViewId: requiredString(response.transcriptViewId, 'transcriptViewId'),
      lastOrdinal: nonNegativeInteger(response.lastOrdinal, 'lastOrdinal'),
      pageOldestOrdinal: nonNegativeInteger(response.pageOldestOrdinal, 'pageOldestOrdinal'),
      pageNewestOrdinal: nonNegativeInteger(response.pageNewestOrdinal, 'pageNewestOrdinal'),
      nextBeforeOrdinal,
      resendCandidates,
      hasMore: response.hasMore,
      limit: positiveInteger(response.limit, 'limit'),
    };
  }

  async ping(_options?: RequestTraceOptions): Promise<WsPongMessage> {
    const clientRequestId = crypto.randomUUID();
    const sentAt = Date.now();
    const afterIndex = this.markEvents();
    this.sendWs(new WsPingRequest(clientRequestId, sentAt));
    return await this.waitForEvent(
      (message): message is WsPongMessage =>
        message.type === 'ws-pong' && message.clientRequestId === clientRequestId,
      `ws-pong ${clientRequestId}`,
      { afterIndex },
    );
  }

  async reconnectState(controlChatIds: string[]): Promise<ReconnectStateMessage> {
    const clientRequestId = crypto.randomUUID();
    const afterIndex = this.markEvents();
    this.sendWs(new ReconnectStateQueryRequest(clientRequestId, controlChatIds));
    return await this.waitForEvent(
      (message): message is ReconnectStateMessage =>
        message.type === 'reconnect-state' && message.clientRequestId === clientRequestId,
      `reconnect-state ${clientRequestId}`,
      { afterIndex },
    );
  }

  async subscribe(
    chatId: string,
    transcriptViewId: string,
    afterOrdinal: number,
    throughOrdinal?: number,
  ): Promise<ChatSubscribedMessage> {
    const clientRequestId = crypto.randomUUID();
    const afterIndex = this.markEvents();
    const request = new ChatSubscribeRequest(
      clientRequestId,
      chatId,
      transcriptViewId,
      afterOrdinal,
      throughOrdinal,
    );
    this.sendWs(request);
    const outcome = await this.waitForEvent(
      (message): message is ChatSubscribedMessage | ClientRequestErrorMessage =>
        (message.type === 'chat-subscribed' && message.clientRequestId === clientRequestId)
        || (
          message.type === 'client-request-error'
          && message.clientRequestId === clientRequestId
          && message.requestType === 'chat-subscribe'
        ),
      `chat-subscribed ${clientRequestId}`,
      { afterIndex },
    );
    if (outcome.type === 'client-request-error') throw new GarconWsRequestError(outcome);
    return outcome;
  }

  async reloadChat(chatId: string): Promise<ChatReloadedMessage> {
    const clientRequestId = crypto.randomUUID();
    const afterIndex = this.markEvents();
    this.sendWs(new ChatReloadRequest(clientRequestId, chatId));
    const outcome = await this.waitForEvent(
      (message): message is ChatReloadedMessage | ClientRequestErrorMessage =>
        (message.type === 'chat-reloaded' && message.clientRequestId === clientRequestId)
        || (
          message.type === 'client-request-error'
          && message.clientRequestId === clientRequestId
          && message.requestType === 'chat-reload'
        ),
      `chat-reload ${clientRequestId}`,
      { afterIndex },
    );
    if (outcome.type === 'client-request-error') throw new GarconWsRequestError(outcome);
    return outcome;
  }

  async waitForProcessing(
    chatId: string,
    isProcessing: boolean,
    options: { afterIndex?: number; timeoutMs?: number } = {},
  ): Promise<ChatProcessingUpdatedMessage> {
    return await this.waitForEvent(
      (message): message is ChatProcessingUpdatedMessage =>
        message.type === 'chat-processing-updated'
        && message.chatId === chatId
        && (message.phase !== null) === isProcessing,
      `${chatId} processing=${isProcessing}`,
      options,
    );
  }

  async waitForCommittedUserInput(
    chatId: string,
    content: string,
    options: { afterIndex?: number; timeoutMs?: number } = {},
  ): Promise<CommittedUserInputMessage> {
    return await this.waitForEvent(
      (message): message is CommittedUserInputMessage =>
        message.type === 'chat-messages'
        && message.chatId === chatId
        && message.messages.some((entry) =>
          entry.message.type === 'user-message' && entry.message.content === content),
      `committed user input ${content}`,
      options,
    );
  }

  async waitForTurnTerminal(
    chatId: string,
    turnId?: string,
    options: { afterIndex?: number; timeoutMs?: number } = {},
  ): Promise<AgentRunFinishedMessage | AgentRunFailedMessage> {
    return await this.waitForEvent(
      (message): message is AgentRunFinishedMessage | AgentRunFailedMessage =>
        (message.type === 'agent-run-finished' || message.type === 'agent-run-failed')
        && message.chatId === chatId
        && (turnId === undefined || message.turnId === turnId),
      `${chatId} terminal turn ${turnId ?? '(any)'}`,
      options,
    );
  }

  async waitForSessionStopped(
    chatId: string,
    options: { afterIndex?: number; timeoutMs?: number } = {},
  ): Promise<void> {
    await this.waitForEvent(
      (message): message is ServerWsMessage => message.type === 'chat-session-stopped'
        && (message as { chatId?: string }).chatId === chatId,
      `${chatId} chat-session-stopped`,
      options,
    );
  }

  async waitForTransientPermission(
    chatId: string,
    predicate: (row: TransientFeedRow) => boolean = () => true,
    options: { afterIndex?: number; timeoutMs?: number } = {},
  ): Promise<TransientFeedRow> {
    const event = await this.waitForEvent(
      (message): message is ChatTransientFeedMutationMessage => (
        message instanceof ChatTransientFeedMutationMessage
        && message.chatId === chatId
        && message.mutation.kind === 'upsert'
        && message.mutation.row.message.type === 'permission-request'
        && predicate(message.mutation.row)
      ),
      `${chatId} transient permission`,
      options,
    );
    if (event.mutation.kind !== 'upsert') {
      throw new Error('Transient permission event lost its upsert mutation');
    }
    return event.mutation.row;
  }

  async waitForEvent<T extends ServerWsMessage>(
    predicate: (message: ServerWsMessage) => message is T,
    description: string,
    options: { afterIndex?: number; timeoutMs?: number } = {},
  ): Promise<T> {
    if (this.#protocolError) throw this.#protocolError;
    const afterIndex = options.afterIndex ?? 0;
    for (let index = afterIndex; index < this.#eventRecords.length; index += 1) {
      const event = this.#eventRecords[index].parsed;
      if (predicate(event)) return event;
    }

    const deferred = new Deferred<T>();
    const waiter: EventWaiter = {
      afterIndex,
      predicate,
      resolve(message) {
        if (predicate(message)) deferred.resolve(message);
      },
      reject(error) {
        deferred.reject(error);
      },
    };
    this.#waiters.add(waiter);
    try {
      return await withTimeout(
        deferred.promise,
        options.timeoutMs ?? 10_000,
        () => `Timed out waiting for ${description}.\n${this.describeEvents()}`,
      );
    } finally {
      this.#waiters.delete(waiter);
    }
  }

  async waitForEventCount<T extends ServerWsMessage>(
    predicate: (message: ServerWsMessage) => message is T,
    count: number,
    description: string,
    options: { afterIndex?: number; timeoutMs?: number } = {},
  ): Promise<T[]> {
    if (!Number.isSafeInteger(count) || count < 1) throw new Error('Event count must be positive.');
    const deadline = Date.now() + (options.timeoutMs ?? 10_000);
    const matches: T[] = [];
    let cursor = options.afterIndex ?? 0;

    while (matches.length < count) {
      const available = this.#eventRecords.length;
      for (; cursor < available; cursor += 1) {
        const message = this.#eventRecords[cursor].parsed;
        if (predicate(message)) matches.push(message);
      }
      if (matches.length >= count) return matches.slice(0, count);

      const remaining = deadline - Date.now();
      if (remaining <= 0) {
        throw new Error(`Timed out waiting for ${description}.\n${this.describeEvents()}`);
      }
      await this.waitForEvent(predicate, description, { afterIndex: cursor, timeoutMs: remaining });
    }

    return matches;
  }

  get<T>(path: string): Promise<T> {
    return this.request<T>('GET', path);
  }

  post<T>(path: string, body: unknown, options?: RequestTimeoutOptions): Promise<T> {
    return this.request<T>('POST', path, body, options);
  }

  put<T>(path: string, body: unknown): Promise<T> {
    return this.request<T>('PUT', path, body);
  }

  patch<T>(path: string, body: unknown): Promise<T> {
    return this.request<T>('PATCH', path, body);
  }

  delete<T>(path: string, body?: unknown): Promise<T> {
    return this.request<T>('DELETE', path, body);
  }

  describeEvents(): string {
    return JSON.stringify(redact(this.#eventRecords.map((record, index) => ({
      index,
      receivedAt: record.receivedAt,
      event: record.parsed,
    })), this.#redactSensitiveDiagnostics), null, 2);
  }

  private async request<T>(method: string, path: string, body?: unknown, options?: RequestTimeoutOptions): Promise<T> {
    const { response, parsed } = await this.requestRaw(method, path, body, options);
    if (!response.ok) throw new GarconApiError(response.status, parsed, method, path);
    return parsed as T;
  }

  private async requestRaw(
    method: string,
    path: string,
    body?: unknown,
    options?: RequestTimeoutOptions,
  ): Promise<{ response: Response; parsed: unknown }> {
    const response = await this.fetch(path, {
      method,
      headers: body === undefined ? undefined : { 'content-type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    }, options);
    const parsed = await responseBody(response);
    this.#exchanges.push({
      method,
      path,
      status: response.status,
      ...(this.#redactSensitiveDiagnostics
        ? httpFailureIdentity(response.status, parsed)
        : {
          ...(body === undefined ? {} : { requestBody: redact(body) }),
          responseBody: redact(parsed),
        }),
    });
    return { response, parsed };
  }

  async previewTicket(): Promise<string> {
    const reply = await this.requestPreviewTicket();
    if (reply.type === 'browser-preview-ticket-refused') throw new Error(`Preview ticket refused for ${reply.retryAfterMs}ms`);
    return reply.ticket;
  }

  async requestPreviewTicket(): Promise<PreviewTicketReply> {
    if (!this.#socket || this.#socket.readyState !== WEB_SOCKET_OPEN) throw new Error('Primary not connected');
    const requestId = crypto.randomUUID();
    const reply = new Deferred<PreviewTicketReply>();
    this.#tickets.set(requestId, reply);
    try {
      this.#socket.send(JSON.stringify({ type: 'browser-preview-ticket-request', requestId } satisfies BrowserPreviewRequest));
      return await withTimeout(reply.promise, 5000, () => 'Missing preview ticket');
    } finally {
      this.#tickets.delete(requestId);
    }
  }

  openBrowserPreview(ticket: string, port?: string): WebSocket {
    const url = new URL(this.#baseUrl.replace(/^http/, 'ws') + '/ws/browser-preview');
    if (port) url.port = port;
    return new WebSocket(url.href, [...webSocketProtocolsForAuth(this.#authToken), `garcon-browser-preview.${ticket}`]);
  }

  sendBrowser(message: BrowserStreamClientMessage): void {
    if (!this.#socket || this.#socket.readyState !== WEB_SOCKET_OPEN) throw new Error('Garcon WebSocket is not connected');
    this.#socket.send(JSON.stringify(message));
  }

  sendTerminal(message: TerminalStreamClientMessage): void {
    if (!this.#socket || this.#socket.readyState !== WEB_SOCKET_OPEN) throw new Error('Garcon WebSocket is not connected');
    this.#socket.send(JSON.stringify(message));
  }

  private sendWs(message: ClientWsMessage): void {
    if (!this.#socket || this.#socket.readyState !== WEB_SOCKET_OPEN) {
      throw new Error('Garcon WebSocket is not connected');
    }
    this.#socket.send(JSON.stringify(message));
  }

  async #waitForReceives(): Promise<void> {
    let tail: Promise<void>;
    do {
      tail = this.#receiveTail;
      await tail;
    } while (tail !== this.#receiveTail);
  }

  async #receiveMessage(socket: GarconWebSocket, order: WsProtocolOrderVerifier, data: string | ArrayBuffer | Blob): Promise<void> {
    try {
      const text = typeof data === 'string'
        ? data
        : data instanceof ArrayBuffer
          ? new TextDecoder().decode(data)
          : await data.text();
      const raw = JSON.parse(text) as unknown;
      if (!isRecord(raw)) throw new Error(`WebSocket payload is not an object: ${text}`);
      if (raw.type === 'browser-frame') throw new Error('Browser frame on primary');
      const parsed = parseServerWsMessage(raw);
      if (raw.type === 'browser-preview-ticket' || raw.type === 'browser-preview-ticket-refused') {
        if (parsed?.type !== raw.type) throw new Error('Malformed preview ticket');
        if (this.#socket === socket) this.#tickets.get(parsed.requestId)?.resolve(parsed);
        return;
      }
      if (!parsed) throw new Error(`Unknown or malformed WebSocket payload: ${text}`);
      if (this.#socket === socket) {
        if (parsed.type === 'settings-changed') this.#startupPreferences?.receive(parsed.settings);
      }
      const index = this.#eventRecords.length;
      this.#eventRecords.push({ raw, parsed, receivedAt: Date.now() });
      order.receive(parsed);
      for (const waiter of this.#waiters) {
        if (index >= waiter.afterIndex && waiter.predicate(parsed)) waiter.resolve(parsed);
      }
    } catch (error) {
      this.#protocolError ??= error instanceof Error ? error : new Error(String(error));
      for (const waiter of this.#waiters) waiter.reject(this.#protocolError);
    }
  }
}

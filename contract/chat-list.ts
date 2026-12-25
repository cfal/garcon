import type { ApiProtocol } from './api-providers.js';
import type { PermissionMode, ThinkingMode } from './chat-modes.js';
import { isPermissionMode, isThinkingMode } from './chat-modes.js';
import { parseAgentSettingsEnvelope, type AgentSettingsEnvelope } from './agent-integration.js';
import { CHAT_PROCESSING_PHASES, type ChatProcessingPhase } from './chat-types.js';
import { parseChatLineage, type ChatLineage } from './chat-parentage.js';
import { parseChatId } from './chat-id.js';
import { isRecord } from './json.js';
import { isExecutorId } from './executors.js';
import { isChatActivityStatus, type ChatActivityStatus } from './chat-activity.js';
import type { WorkflowSidebarRun } from './workflow-types.js';
import { parseWorkflowSidebarRun } from './workflow-sidebar-run.js';

export interface ChatListEntry {
  id: string;
  executorId?: string | null;
  parentChatId: string | null;
  lineage: ChatLineage | null;
  agentId: string;
  agentOwnershipEpoch: string;
  model: string | null;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
  permissionMode: PermissionMode;
  thinkingMode: ThinkingMode;
  agentSettings: AgentSettingsEnvelope;
  title: string;
  projectPath: string;
  orderGroup: ChatOrderGroup;
  tags: string[];
  activity: {
    createdAt: string | null;
    lastActivityAt: string | null;
    activeOrderAt?: string;
    lastReadAt: string | null;
  };
  preview: {
    lastMessage: string;
    firstMessage?: string;
  };
  isPinned: boolean;
  isArchived: boolean;
  isActive: boolean;
  isProcessing: boolean;
  processingPhase: ChatProcessingPhase | null;
  activityStatus: ChatActivityStatus | null;
  canReloadFromNativeHistory: boolean;
  isUnread: boolean;
}

export type ChatOrderGroup = 'pinned' | 'orphan' | 'normal' | 'archived';

const CHAT_ORDER_GROUPS: readonly ChatOrderGroup[] = [
  'pinned',
  'orphan',
  'normal',
  'archived',
];

const CHAT_LIST_RESPONSE_KEYS: readonly string[] = [
  'sessions',
  'total',
  'lastSelectedChatId',
  'workflowRuns',
  'sidebarOrder',
  'workflowRunsAvailable',
];

export interface ChatListResponse {
  sessions: ChatListEntry[];
  total: number;
  lastSelectedChatId: string | null;
  workflowRuns: WorkflowSidebarRun[];
  sidebarOrder: string[];
  workflowRunsAvailable: boolean;
}

export class ChatListContractError extends Error {
  constructor(message: string) {
    super(`Invalid chat list response: ${message}`);
    this.name = 'ChatListContractError';
  }
}

export function parseChatListResponse(value: unknown): ChatListResponse {
  if (!isRecord(value) || !Array.isArray(value.sessions)) fail('sessions');
  const unknown = Object.keys(value).find((key) => !CHAT_LIST_RESPONSE_KEYS.includes(key));
  if (unknown !== undefined) fail(unknown);
  const total = requireNonNegativeInteger(value.total, 'total');
  const roster = new Set<string>();
  const sessions = parseSessions(value.sessions, roster);
  if (total !== sessions.length) fail('total does not match sessions');
  const lastSelectedChatId = value.lastSelectedChatId;
  if (lastSelectedChatId !== null && !validChatId(lastSelectedChatId)) {
    fail('lastSelectedChatId');
  }
  const workflowRuns = parseWorkflowRuns(value.workflowRuns, roster);
  const workflowRunsAvailable = requireBoolean(
    value.workflowRunsAvailable,
    'workflowRunsAvailable',
  );
  if (!workflowRunsAvailable && workflowRuns.length > 0) {
    fail('workflowRunsAvailable is false but workflowRuns is not empty');
  }
  return {
    sessions,
    total,
    lastSelectedChatId,
    workflowRuns,
    sidebarOrder: parseSidebarOrder(value.sidebarOrder, sessions, roster),
    workflowRunsAvailable,
  };
}

function parseSessions(value: unknown[], roster: Set<string>): ChatListEntry[] {
  return value.map((entry, index) => {
    const session = parseChatListEntry(entry, index);
    if (roster.has(session.id)) fail(`sessions[${index}].id`);
    roster.add(session.id);
    return session;
  });
}

function parseWorkflowRuns(value: unknown, roster: Set<string>): WorkflowSidebarRun[] {
  if (!Array.isArray(value)) fail('workflowRuns');
  return value.map((entry, index) => {
    const field = `workflowRuns[${index}]`;
    const run = parseWorkflowSidebarRun(entry, field, fail);
    if (roster.has(run.runId)) fail(`${field}.runId`);
    roster.add(run.runId);
    return run;
  });
}

function parseSidebarOrder(
  value: unknown,
  sessions: ChatListEntry[],
  roster: Set<string>,
): string[] {
  if (!Array.isArray(value)) fail('sidebarOrder');
  const order: string[] = [];
  let nextChat = 0;
  value.forEach((id, index) => {
    if (typeof id !== 'string') fail(`sidebarOrder[${index}]`);
    if (!roster.delete(id)) {
      fail(order.includes(id)
        ? 'sidebarOrder contains a duplicate ID'
        : 'sidebarOrder names an ID that is neither a session nor a workflow run');
    }
    if (sessions[nextChat]?.id === id) nextChat += 1;
    order.push(id);
  });
  if (roster.size !== 0) fail('sidebarOrder is missing a session or workflow run');
  if (nextChat !== sessions.length) fail('sidebarOrder does not preserve the session order');
  return order;
}

function parseChatListEntry(value: unknown, index: number): ChatListEntry {
  if (!isRecord(value)) fail(`sessions[${index}]`);
  const field = (name: string) => `sessions[${index}].${name}`;
  if (!validChatId(value.id)) fail(field('id'));
  if ('parentChat' in value) fail(field('parentChat is no longer supported'));
  const parentChatId = value.parentChatId;
  if (parentChatId !== null && (!validChatId(parentChatId) || parentChatId === value.id)) fail(field('parentChatId'));
  let lineage: ChatLineage | null = null;
  if (value.lineage !== null) {
    lineage = parseChatLineage(value.lineage);
    if (!lineage || lineage.sourceChatId === value.id) fail(field('lineage'));
  }
  const agentId = nonEmptyString(value.agentId, field('agentId'));
  const executorId = value.executorId;
  if (executorId != null && !isExecutorId(executorId)) fail(field('executorId'));
  const agentOwnershipEpoch = nonEmptyString(
    value.agentOwnershipEpoch,
    field('agentOwnershipEpoch'),
  );
  const model = nullableString(value.model, field('model'));
  const apiProviderId = optionalNullableString(value.apiProviderId, field('apiProviderId'));
  const modelEndpointId = optionalNullableString(value.modelEndpointId, field('modelEndpointId'));
  const modelProtocol = optionalProtocol(value.modelProtocol, field('modelProtocol'));
  if (!isPermissionMode(value.permissionMode)) fail(field('permissionMode'));
  if (!isThinkingMode(value.thinkingMode)) fail(field('thinkingMode'));
  const agentSettings = parseAgentSettingsEnvelope(value.agentSettings);
  if (!agentSettings || agentSettings.ownerId !== agentId) fail(field('agentSettings'));
  const title = requireString(value.title, field('title'));
  const projectPath = requireString(value.projectPath, field('projectPath'));
  const orderGroup = value.orderGroup;
  if (!isChatOrderGroup(orderGroup)) fail(field('orderGroup'));
  const tags = requireStringArray(value.tags, field('tags'));
  if (!isRecord(value.activity)) fail(field('activity'));
  const createdAt = nullableTimestamp(value.activity.createdAt, `${field('activity')}.createdAt`);
  const lastActivityAt = nullableTimestamp(
    value.activity.lastActivityAt,
    `${field('activity')}.lastActivityAt`,
  );
  const activeOrderAt = value.activity.activeOrderAt === undefined
    ? undefined
    : requireString(value.activity.activeOrderAt, `${field('activity')}.activeOrderAt`);
  const lastReadAt = nullableTimestamp(value.activity.lastReadAt, `${field('activity')}.lastReadAt`);
  if (!isRecord(value.preview)) fail(field('preview'));
  const lastMessage = requireString(value.preview.lastMessage, `${field('preview')}.lastMessage`);
  const firstMessage = value.preview.firstMessage === undefined
    ? undefined
    : requireString(value.preview.firstMessage, `${field('preview')}.firstMessage`);
  const isPinned = requireBoolean(value.isPinned, field('isPinned'));
  const isArchived = requireBoolean(value.isArchived, field('isArchived'));
  const isActive = requireBoolean(value.isActive, field('isActive'));
  const isProcessing = requireBoolean(value.isProcessing, field('isProcessing'));
  const canReloadFromNativeHistory = requireBoolean(
    value.canReloadFromNativeHistory,
    field('canReloadFromNativeHistory'),
  );
  const isUnread = requireBoolean(value.isUnread, field('isUnread'));
  const processingPhase = value.processingPhase;
  const activityStatus = value.activityStatus;
  if (activityStatus !== null && !isChatActivityStatus(activityStatus)) fail(field('activityStatus'));
  if (processingPhase !== null && !isChatProcessingPhase(processingPhase)) {
    fail(field('processingPhase'));
  }
  const processing = processingPhase !== null;
  if (isProcessing !== processing || isActive !== processing) {
    fail(field('processing state'));
  }
  if (isPinned !== (orderGroup === 'pinned')) fail(field('isPinned'));
  if (isArchived !== (orderGroup === 'archived')) fail(field('isArchived'));

  return {
    id: value.id,
    ...(executorId === undefined ? {} : { executorId }),
    parentChatId,
    lineage,
    agentId,
    agentOwnershipEpoch,
    model,
    ...(apiProviderId === undefined ? {} : { apiProviderId }),
    ...(modelEndpointId === undefined ? {} : { modelEndpointId }),
    ...(modelProtocol === undefined ? {} : { modelProtocol }),
    permissionMode: value.permissionMode,
    thinkingMode: value.thinkingMode,
    agentSettings,
    title,
    projectPath,
    orderGroup,
    tags,
    activity: { createdAt, lastActivityAt, lastReadAt, ...(activeOrderAt === undefined ? {} : { activeOrderAt }) },
    preview: { lastMessage, ...(firstMessage === undefined ? {} : { firstMessage }) },
    isPinned,
    isArchived,
    isActive,
    isProcessing,
    processingPhase,
    activityStatus,
    canReloadFromNativeHistory,
    isUnread,
  };
}

function validChatId(value: unknown): value is string {
  if (typeof value !== 'string') return false;
  try {
    parseChatId(value);
    return true;
  } catch {
    return false;
  }
}

function requireString(value: unknown, field: string): string {
  if (typeof value !== 'string') fail(field);
  return value;
}

function nonEmptyString(value: unknown, field: string): string {
  const parsed = requireString(value, field);
  if (parsed.length === 0) fail(field);
  return parsed;
}

function nullableString(value: unknown, field: string): string | null {
  if (value === null) return null;
  return nonEmptyString(value, field);
}

function optionalNullableString(value: unknown, field: string): string | null | undefined {
  return value === undefined ? undefined : nullableString(value, field);
}

function optionalProtocol(value: unknown, field: string): ApiProtocol | null | undefined {
  if (value === undefined || value === null) return value;
  if (value !== 'anthropic-messages' && value !== 'openai-compatible') fail(field);
  return value;
}

function nullableTimestamp(value: unknown, field: string): string | null {
  if (value === null) return null;
  return requireString(value, field);
}

function requireNonNegativeInteger(value: unknown, field: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) fail(field);
  return value;
}

function requireBoolean(value: unknown, field: string): boolean {
  if (typeof value !== 'boolean') fail(field);
  return value;
}

function requireStringArray(value: unknown, field: string): string[] {
  if (!Array.isArray(value) || !value.every((entry) => typeof entry === 'string')) fail(field);
  return [...value];
}

function isChatOrderGroup(value: unknown): value is ChatOrderGroup {
  return typeof value === 'string'
    && (CHAT_ORDER_GROUPS as readonly string[]).includes(value);
}

function isChatProcessingPhase(value: unknown): value is ChatProcessingPhase {
  return typeof value === 'string'
    && (CHAT_PROCESSING_PHASES as readonly string[]).includes(value);
}

function fail(field: string): never {
  throw new ChatListContractError(field);
}

export interface SetLastSelectedChatRequest {
  chatId: string | null;
}

export interface SetLastSelectedChatResponse {
  success: true;
  lastSelectedChatId: string | null;
}

export interface MarkChatsReadEntry {
  chatId: string;
  lastReadAt: string;
}

export interface MarkChatsReadRequest {
  entries: MarkChatsReadEntry[];
}

export interface MarkChatsReadResponse {
  success: true;
  results: MarkChatsReadEntry[];
}

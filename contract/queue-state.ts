import { parseAgentSettingsEnvelope, type AgentSettingsEnvelope } from './agent-integration.js';
import { isPermissionMode, isThinkingMode, type PermissionMode, type ThinkingMode } from './chat-modes.js';

// A turn entry waits to start the next turn. A steer entry is guidance for the active turn,
// delivered once the turn can take it; with no turn running it starts the next turn.
export type QueueEntryKind = 'turn' | 'steer';

// Attachment payloads stay on the server; queue state only describes them so
// every control update stays small enough to broadcast.
export interface QueueEntryAttachment {
  name: string;
  mimeType: string;
}

// The owner a queued turn runs on, fixed when it is queued. When the chat has moved to another
// owner by the time the entry heads the queue, the chat is handed off to this one first.
export interface QueueEntryOwner {
  agentId: string;
  executorId: string;
  projectPath?: string;
  model: string;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  agentSettings?: AgentSettingsEnvelope;
}

export interface QueueEntry {
  handoffMessageId?: string;
  id: string;
  content: string;
  kind: QueueEntryKind;
  attachments: QueueEntryAttachment[];
  owner?: QueueEntryOwner;
  revision: number;
  createdAt: string;
  updatedAt: string;
}

export interface RecentlyDispatchedQueueEntry {
  handoffMessageId?: string;
  entryId: string;
  revision: number;
  dispatchedAt: string;
}

export type QueuePause =
  | { id: string; kind: 'manual'; pausedAt: string }
  | { id: string; kind: 'queued-turn-failed'; entryId: string; pausedAt: string }
  | { id: string; kind: 'turn-failed'; turnId: string; pausedAt: string }
  | { id: string; kind: 'completion-uncertain'; entryId: string; pausedAt: string }
  | { id: string; kind: 'unknown'; entryId?: string; pausedAt: string | null };

export type AutomaticQueuePauseKind = Exclude<
  Extract<QueuePause, { entryId: string }>['kind'],
  'unknown'
>;

export interface ChatQueueState {
  entries: QueueEntry[];
  steeringEntryId: string | null;
  recentlyDispatched: RecentlyDispatchedQueueEntry[];
  pause: QueuePause | null;
  reorderRevision: number;
}

export const MAX_RECENTLY_DISPATCHED_QUEUE_ENTRIES = 32;

export function emptyChatQueueState(): ChatQueueState {
  return {
    entries: [],
    steeringEntryId: null,
    recentlyDispatched: [],
    pause: null,
    reorderRevision: 0,
  };
}

function parseQueueEntryAttachment(value: unknown): QueueEntryAttachment | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const item = value as Record<string, unknown>;
  if (typeof item.name !== 'string' || typeof item.mimeType !== 'string' || !item.mimeType) {
    return null;
  }
  return { name: item.name, mimeType: item.mimeType };
}

// The owner a turn appended after these entries inherits, or null when it follows the chat's.
export function lastQueuedOwner<Owner>(entries: readonly { owner?: Owner }[]): Owner | null {
  return entries.findLast((entry) => entry.owner)?.owner ?? null;
}

function parseQueueEntryOwner(value: unknown): QueueEntryOwner | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const item = value as Record<string, unknown>;
  if (typeof item.agentId !== 'string' || !item.agentId || typeof item.model !== 'string') return null;
  if (typeof item.executorId !== 'string' || !item.executorId) return null;
  if (item.projectPath !== undefined && typeof item.projectPath !== 'string') return null;
  if (item.permissionMode !== undefined && !isPermissionMode(item.permissionMode)) return null;
  if (item.thinkingMode !== undefined && !isThinkingMode(item.thinkingMode)) return null;
  for (const field of ['apiProviderId', 'modelEndpointId'] as const) {
    if (item[field] !== undefined && item[field] !== null && typeof item[field] !== 'string') return null;
  }
  const agentSettings = item.agentSettings === undefined ? undefined : parseAgentSettingsEnvelope(item.agentSettings);
  if (agentSettings === null) return null;
  return {
    agentId: item.agentId,
    executorId: item.executorId,
    ...(item.projectPath === undefined ? {} : { projectPath: item.projectPath }),
    model: item.model,
    ...(item.permissionMode === undefined ? {} : { permissionMode: item.permissionMode }),
    ...(item.thinkingMode === undefined ? {} : { thinkingMode: item.thinkingMode }),
    ...(item.apiProviderId === undefined ? {} : { apiProviderId: item.apiProviderId as string | null }),
    ...(item.modelEndpointId === undefined ? {} : { modelEndpointId: item.modelEndpointId as string | null }),
    ...(agentSettings ? { agentSettings } : {}),
  };
}

function parseQueueEntry(value: unknown): QueueEntry | null {
  if (!value || typeof value !== 'object') return null;
  const item = value as Record<string, unknown>;
  const id = typeof item.id === 'string' ? item.id.trim() : '';
  const content = typeof item.content === 'string' ? item.content : null;
  const kind = item.kind === 'turn' || item.kind === 'steer' ? item.kind : null;
  const createdAt = typeof item.createdAt === 'string' ? item.createdAt : '';
  const revision = typeof item.revision === 'number' && Number.isSafeInteger(item.revision) && item.revision > 0
    ? item.revision
    : null;
  const updatedAt = typeof item.updatedAt === 'string' ? item.updatedAt : '';
  if (!id || content === null || kind === null || !createdAt || revision === null || !updatedAt) return null;
  if (!Array.isArray(item.attachments)) return null;
  const attachments = item.attachments.map(parseQueueEntryAttachment);
  if (attachments.some((attachment) => attachment === null)) return null;
  const owner = item.owner === undefined ? undefined : parseQueueEntryOwner(item.owner);
  if (owner === null || !hasValidHandoffMessageId(item)) return null;

  return {
    id,
    content,
    kind,
    attachments: attachments as QueueEntryAttachment[],
    ...(owner ? { owner } : {}),
    ...(item.handoffMessageId === undefined ? {} : { handoffMessageId: item.handoffMessageId }),
    revision,
    createdAt,
    updatedAt,
  };
}

function hasValidHandoffMessageId(
  item: Record<string, unknown>,
): item is Record<string, unknown> & { handoffMessageId?: string } {
  return item.handoffMessageId === undefined ||
    (typeof item.handoffMessageId === 'string' && item.handoffMessageId.trim().length > 0);
}

function parseRecentlyDispatched(value: unknown): RecentlyDispatchedQueueEntry | null {
  if (!value || typeof value !== 'object') return null;
  const item = value as Record<string, unknown>;
  const entryId = typeof item.entryId === 'string' ? item.entryId : '';
  const revision = typeof item.revision === 'number'
    && Number.isSafeInteger(item.revision)
    && item.revision > 0
    ? item.revision
    : null;
  const dispatchedAt = typeof item.dispatchedAt === 'string' ? item.dispatchedAt : '';
  return entryId && revision !== null && dispatchedAt && hasValidHandoffMessageId(item)
    ? {
        entryId,
        revision,
        dispatchedAt,
        ...(item.handoffMessageId === undefined ? {} : { handoffMessageId: item.handoffMessageId }),
      }
    : null;
}

function isIsoTimestamp(value: unknown): value is string {
  if (typeof value !== 'string' || !value.endsWith('Z')) return false;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) && new Date(parsed).toISOString() === value;
}

export function parseQueuePause(value: unknown): QueuePause | null | undefined {
  if (value === null) return null;
  if (!value || typeof value !== 'object') return undefined;
  const raw = value as Record<string, unknown>;
  const id = typeof raw.id === 'string' ? raw.id.trim() : '';
  if (!id) return undefined;
  if (raw.kind === 'unknown') {
    if (raw.pausedAt !== null && !isIsoTimestamp(raw.pausedAt)) return undefined;
    const entryId = typeof raw.entryId === 'string' && raw.entryId ? raw.entryId : undefined;
    return { id, kind: 'unknown', ...(entryId ? { entryId } : {}), pausedAt: raw.pausedAt };
  }
  if (!isIsoTimestamp(raw.pausedAt)) return undefined;
  if (raw.kind === 'manual') return { id, kind: 'manual', pausedAt: raw.pausedAt };
  if (raw.kind === 'turn-failed') return typeof raw.turnId === 'string' && raw.turnId
    ? { id, kind: 'turn-failed', turnId: raw.turnId, pausedAt: raw.pausedAt } : undefined;
  if (
    raw.kind === 'queued-turn-failed' ||
    raw.kind === 'completion-uncertain'
  ) {
    const entryId = typeof raw.entryId === 'string' ? raw.entryId.trim() : '';
    return entryId
      ? { id, kind: raw.kind, entryId, pausedAt: raw.pausedAt }
      : undefined;
  }
  return undefined;
}

export function parseChatQueueState(value: unknown): ChatQueueState | null {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;

  const raw = value as Record<string, unknown>;
  const pause = parseQueuePause(raw.pause);
  if (pause === undefined) return null;
  if (!Array.isArray(raw.entries) || !Array.isArray(raw.recentlyDispatched)) return null;
  if (
    typeof raw.reorderRevision !== 'number'
    || !Number.isSafeInteger(raw.reorderRevision)
    || raw.reorderRevision < 0
  ) {
    return null;
  }
  const entries = raw.entries.map(parseQueueEntry);
  const recentlyDispatched = raw.recentlyDispatched.map(parseRecentlyDispatched);
  if (entries.some((entry) => entry === null) || recentlyDispatched.some((entry) => entry === null)) {
    return null;
  }
  const steeringEntryId = raw.steeringEntryId === null
    ? null
    : typeof raw.steeringEntryId === 'string' && raw.steeringEntryId.trim()
      ? raw.steeringEntryId
      : undefined;
  if (steeringEntryId === undefined) return null;

  return {
    entries: entries as QueueEntry[],
    steeringEntryId,
    recentlyDispatched: (recentlyDispatched as RecentlyDispatchedQueueEntry[])
      .slice(-MAX_RECENTLY_DISPATCHED_QUEUE_ENTRIES),
    pause,
    reorderRevision: raw.reorderRevision,
  };
}

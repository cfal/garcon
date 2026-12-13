import { parseChatId } from './chat-id.js';
import { parseTicketCommandOutcome, type TicketCommandOutcome } from './garcon-ticket-result.js';
import { parseAgentStartProgressNotice, type AgentStartProgressNoticeDetail } from './agent-start-progress.js';
import { parseAgentCommandOutcome, type AgentStartOutcomeNoticeDetail, type AgentResumeOutcomeNoticeDetail, type AgentScheduleOutcomeNoticeDetail } from './garcon-command-results.js';
export type { AgentStartOutcomeNoticeDetail, AgentResumeOutcomeNoticeDetail, AgentScheduleOutcomeNoticeDetail } from './garcon-command-results.js';
import {
  isPreambleId,
  PREAMBLE_MAX_COUNT,
  normalizePreambleTitle,
} from './preambles.js';

export type AppliedPreambleReference = {
  readonly id: string;
  readonly title: string;
};

export interface PreambleApplicationNoticeDetail {
  readonly type: 'preamble-application';
  readonly preambles: readonly AppliedPreambleReference[];
}

export interface PreambleSelectionChangedNoticeDetail {
  readonly type: 'preamble-selection-changed';
  readonly preambles: readonly AppliedPreambleReference[];
}

export interface CarryoverMigrationQuarantineNoticeDetail {
  readonly type: 'carryover-migration-quarantine';
  readonly artifactId: string;
  readonly errorCode: string;
}

export interface HistoryNotImportedNoticeDetail {
  readonly type: 'history-not-imported';
}

export interface HandoffSummaryNoticeDetail {
  readonly type: 'handoff-summary';
}

export interface PublicationGapNoticeDetail {
  readonly type: 'publication-gap';
}

export interface ChatIdDisclosureNoticeDetail {
  readonly type: 'chat-id-disclosure';
}

export type ChatIdDiscoveryFailureReason =
  | 'disabled'
  | 'delivery-failed';

export interface ChatIdDiscoveryFailureNoticeDetail {
  readonly type: 'chat-id-discovery-failure';
  readonly reason: ChatIdDiscoveryFailureReason;
}

export type InterAgentMessageDeliveryStatus = 'delivered' | 'queued' | 'failed';

export type InterAgentMessageFailureReason =
  | 'disabled'
  | 'self-send'
  | 'target-not-found'
  | 'target-unavailable'
  | 'queue-full'
  | 'provider-rejected'
  | 'delivery-unknown'
  | 'not-attempted'
  | 'server-shutting-down'
  | 'delivery-failed';

export type InterAgentMessageResult =
  | {
      readonly chatId: string;
      readonly status: 'delivered' | 'queued';
    }
  | {
      readonly chatId: string;
      readonly status: 'failed';
      readonly reason: InterAgentMessageFailureReason;
    };

export interface InterAgentMessageOutcomeNoticeDetail {
  readonly type: 'inter-agent-message-outcome';
  readonly results: readonly InterAgentMessageResult[];
}

export interface InterAgentMessageReceivedNoticeDetail {
  readonly type: 'inter-agent-message-received';
  readonly fromChatId: string | null;
}

export type ServerControlReceiptDetail = InterAgentMessageReceivedNoticeDetail;

export interface ScriptOutcomeNoticeDetail {
  type: 'script-outcome';
  requestViewId: string;
  requestOrdinal: number;
  status: 'ok' | 'error' | 'unknown';
  code?: string;
  line?: number;
  effectCount: number;
}

export type TranscriptNoticeDetail =
  | ScriptOutcomeNoticeDetail
  | TicketCommandOutcome
  | AgentStartProgressNoticeDetail
  | AgentStartOutcomeNoticeDetail
  | AgentResumeOutcomeNoticeDetail
  | AgentScheduleOutcomeNoticeDetail
  | PreambleApplicationNoticeDetail
  | PreambleSelectionChangedNoticeDetail
  | CarryoverMigrationQuarantineNoticeDetail
  | HistoryNotImportedNoticeDetail
  | HandoffSummaryNoticeDetail
  | PublicationGapNoticeDetail
  | ChatIdDisclosureNoticeDetail
  | ChatIdDiscoveryFailureNoticeDetail
  | InterAgentMessageOutcomeNoticeDetail
  | InterAgentMessageReceivedNoticeDetail;

export function isCarryoverMigrationQuarantineNoticeDetail(
  value: unknown,
): value is CarryoverMigrationQuarantineNoticeDetail {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
  const detail = value as Record<string, unknown>;
  return detail.type === 'carryover-migration-quarantine'
    && typeof detail.artifactId === 'string'
    && detail.artifactId.length > 0
    && typeof detail.errorCode === 'string'
    && detail.errorCode.length > 0;
}

function appliedPreambleReferences(
  value: unknown,
  minCount: number,
): readonly AppliedPreambleReference[] | null {
  const preambles = (value as Record<string, unknown>).preambles;
  if (!Array.isArray(preambles) || preambles.length < minCount || preambles.length > PREAMBLE_MAX_COUNT) {
    return null;
  }
  const ids = new Set<string>();
  const references: AppliedPreambleReference[] = [];
  for (const entry of preambles) {
    if (!entry || typeof entry !== 'object' || Array.isArray(entry)) return null;
    const raw = entry as Record<string, unknown>;
    if (typeof raw.id !== 'string' || !isPreambleId(raw.id) || ids.has(raw.id)) return null;
    const title = normalizePreambleTitle(raw.title);
    if (title === null || title !== raw.title) return null;
    if (!Object.keys(raw).every((key) => key === 'id' || key === 'title')) return null;
    ids.add(raw.id);
    references.push({ id: raw.id, title });
  }
  return references;
}

export function isPreambleApplicationNoticeDetail(
  value: unknown,
): value is PreambleApplicationNoticeDetail {
  if (!hasType(value, 'preamble-application')) return false;
  const detail = value as Record<string, unknown>;
  if (Object.keys(detail).some((key) => key !== 'type' && key !== 'preambles')) return false;
  return appliedPreambleReferences(detail, 1) !== null;
}

export function isPreambleSelectionChangedNoticeDetail(
  value: unknown,
): value is PreambleSelectionChangedNoticeDetail {
  if (!hasType(value, 'preamble-selection-changed')) return false;
  const detail = value as Record<string, unknown>;
  if (Object.keys(detail).some((key) => key !== 'type' && key !== 'preambles')) return false;
  return appliedPreambleReferences(detail, 0) !== null;
}

export function isHistoryNotImportedNoticeDetail(
  value: unknown,
): value is HistoryNotImportedNoticeDetail {
  return hasType(value, 'history-not-imported');
}

export function isHandoffSummaryNoticeDetail(
  value: unknown,
): value is HandoffSummaryNoticeDetail {
  return hasType(value, 'handoff-summary');
}

export function isPublicationGapNoticeDetail(
  value: unknown,
): value is PublicationGapNoticeDetail {
  return hasType(value, 'publication-gap');
}

export function isChatIdDisclosureNoticeDetail(
  value: unknown,
): value is ChatIdDisclosureNoticeDetail {
  return hasType(value, 'chat-id-disclosure');
}

export function isChatIdDiscoveryFailureNoticeDetail(
  value: unknown,
): value is ChatIdDiscoveryFailureNoticeDetail {
  if (!hasType(value, 'chat-id-discovery-failure')) return false;
  const reason = (value as Record<string, unknown>).reason;
  return reason === 'disabled'
    || reason === 'delivery-failed';
}

export function isInterAgentMessageOutcomeNoticeDetail(
  value: unknown,
): value is InterAgentMessageOutcomeNoticeDetail {
  if (!hasType(value, 'inter-agent-message-outcome')) return false;
  const results = (value as Record<string, unknown>).results;
  if (!Array.isArray(results) || results.length === 0 || results.length > 16) return false;
  const seen = new Set<string>();
  for (const result of results) {
    if (!result || typeof result !== 'object' || Array.isArray(result)) return false;
    const candidate = result as Record<string, unknown>;
    if (typeof candidate.chatId !== 'string' || seen.has(candidate.chatId)) return false;
    try {
      parseChatId(candidate.chatId);
    } catch {
      return false;
    }
    seen.add(candidate.chatId);
    if (candidate.status === 'delivered' || candidate.status === 'queued') continue;
    if (candidate.status !== 'failed' || !isInterAgentMessageFailureReason(candidate.reason)) {
      return false;
    }
  }
  return true;
}

export function isInterAgentMessageReceivedNoticeDetail(
  value: unknown,
): value is InterAgentMessageReceivedNoticeDetail {
  if (!hasType(value, 'inter-agent-message-received')) return false;
  const fromChatId = (value as Record<string, unknown>).fromChatId;
  if (fromChatId === null) return true;
  try {
    parseChatId(fromChatId);
    return true;
  } catch {
    return false;
  }
}

function hasType(value: unknown, type: string): boolean {
  return value !== null
    && typeof value === 'object'
    && !Array.isArray(value)
    && (value as Record<string, unknown>).type === type;
}

export function parseTranscriptNoticeDetail(value: unknown): TranscriptNoticeDetail | null {
  if (hasType(value, 'script-outcome')) {
    const raw = value as Record<string, unknown>;
    const { requestViewId, requestOrdinal, status, code, line, effectCount } = raw;
    if (typeof requestViewId !== 'string' || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(requestViewId)
      || typeof requestOrdinal !== 'number' || !Number.isSafeInteger(requestOrdinal) || requestOrdinal < 1
      || (status !== 'ok' && status !== 'error' && status !== 'unknown')
      || typeof effectCount !== 'number' || !Number.isInteger(effectCount) || effectCount < 0 || effectCount > 0xffffffff
      || (line !== undefined && (typeof line !== 'number' || !Number.isInteger(line) || line < 1 || line > 0xffffffff))
      || (code !== undefined && (typeof code !== 'string' || !/^[!-~]{1,128}$/.test(code)))
      || Object.keys(raw).length !== 5 + Number(line !== undefined) + Number(code !== undefined)) return null;
    return {
      type: 'script-outcome', requestViewId, requestOrdinal, status, effectCount,
      ...(code !== undefined ? { code } : {}),
      ...(line !== undefined ? { line } : {}),
    };
  }
  if (isPublicationGapNoticeDetail(value)) return { type: value.type };
  const progress = parseAgentStartProgressNotice(value);
  if (progress) return progress;
  const outcome = parseAgentCommandOutcome(value);
  if (outcome) return outcome;
  const ticketOutcome = parseTicketCommandOutcome(value);
  if (ticketOutcome) return ticketOutcome;
  if (isPreambleApplicationNoticeDetail(value)) {
    return {
      type: value.type,
      preambles: value.preambles.map((preamble) => ({
        id: preamble.id,
        title: normalizePreambleTitle(preamble.title)!,
      })),
    };
  }
  if (isPreambleSelectionChangedNoticeDetail(value)) {
    return {
      type: value.type,
      preambles: value.preambles.map((preamble) => ({
        id: preamble.id,
        title: normalizePreambleTitle(preamble.title)!,
      })),
    };
  }
  if (isCarryoverMigrationQuarantineNoticeDetail(value)) {
    return {
      type: value.type,
      artifactId: value.artifactId,
      errorCode: value.errorCode,
    };
  }
  if (isHistoryNotImportedNoticeDetail(value)) return { type: value.type };
  if (isHandoffSummaryNoticeDetail(value)) return { type: value.type };
  if (isChatIdDisclosureNoticeDetail(value)) return { type: value.type };
  if (isChatIdDiscoveryFailureNoticeDetail(value)) {
    return { type: value.type, reason: value.reason };
  }
  if (isInterAgentMessageOutcomeNoticeDetail(value)) {
    return {
      type: value.type,
      results: value.results.map((result) => result.status === 'failed'
        ? {
            chatId: result.chatId,
            status: result.status,
            reason: result.reason,
          }
        : { chatId: result.chatId, status: result.status }),
    };
  }
  if (isInterAgentMessageReceivedNoticeDetail(value)) {
    return { type: value.type, fromChatId: value.fromChatId };
  }
  return null;
}

function isInterAgentMessageFailureReason(value: unknown): value is InterAgentMessageFailureReason {
  return value === 'disabled'
    || value === 'self-send'
    || value === 'target-not-found'
    || value === 'target-unavailable'
    || value === 'queue-full'
    || value === 'provider-rejected'
    || value === 'delivery-unknown'
    || value === 'not-attempted'
    || value === 'server-shutting-down'
    || value === 'delivery-failed';
}

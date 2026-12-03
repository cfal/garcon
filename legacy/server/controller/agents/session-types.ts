import type { AsyncQuestionReply } from '@garcon/contract/async-user-questions';
import type { AgentAttachment, AgentEndpointSelection } from '@garcon/contract/agent-execution';
import type { AgentSettingsEnvelope } from '@garcon/contract/agent-integration';
import type { ApiProtocol } from '@garcon/contract/api-providers';
import {
  normalizePermissionMode,
  normalizeThinkingMode,
  type PermissionMode,
  type ThinkingMode,
} from '@garcon/contract/chat-modes';
import type { JsonObject } from '@garcon/contract/json';
import type { NativeSeedReceipt } from '@garcon/contract/transcript-seed';
import type { AgentCommandImage } from '@garcon/contract/ws-requests';
import type { AgentExecutionContextV5, AgentNativeSessionRef, AgentResourceScope } from '@garcon/server-agent-interface';
import type { CarryOverSegmentRef } from '../chats/registry-contracts.js';
import type { TurnCommandType } from '../lib/turn-identity.js';
import type { ChatPreambleSelection, PendingPreambleBoundary } from '@garcon/contract/preambles';
import type { TranscriptViewId } from '../ledger/contracts.js';

export type { AgentCommandImage, PermissionMode, ThinkingMode };
export type AgentName = string;
export type AgentExecutionCommandType = TurnCommandType;

export type { ChatPreambleSelection };

export interface PersistedChatExecutionConfig {
  executorId?: string | null;
  projectPath?: string;
  model?: string;
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  agentSettingsById?: Record<string, AgentSettingsEnvelope>;
}

export interface AgentExecutionAdmission {
  readonly signal: AbortSignal;
  markStarted(): Promise<void>;
}

export type PreparedAgentPrompt =
  | { readonly dispatch: false }
  | {
      readonly dispatch: true;
      readonly prompt: string;
      readonly outboundPrompt: string;
      readonly attachments: AgentAttachment[];
      readonly excludedOrdinals: ReadonlySet<number>;
      readonly viewId: TranscriptViewId;
      readonly submission?: AgentExecutionContextV5['submission'];
    };

export function assertExecutionAdmissionOpen(
  request: { executionAdmission?: AgentExecutionAdmission },
): void {
  request.executionAdmission?.signal.throwIfAborted();
}

export interface AgentSessionSettingsPatch {
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  agentSettingsPatch?: JsonObject;
  model?: string;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
}

export interface StartedAgentSession {
  agentSessionId: string;
  nativeSession: AgentNativeSessionRef | null;
  nativeSeedReceipt: NativeSeedReceipt | null;
}

export interface NativeForkCleanup {
  readonly scope: AgentResourceScope;
  readonly session: StartedAgentSession;
}

export type ForkedAgentSessionOutcome =
  | { readonly kind: 'materialized'; readonly session: StartedAgentSession; readonly cleanup: NativeForkCleanup }
  | { readonly kind: 'unmaterialized' };

export interface PrepareProjectPathUpdateRequest {
  chatId: string;
  agentSessionId: string | null;
  previousProjectPath: string;
  nextProjectPath: string;
  nativeSession: AgentNativeSessionRef | null;
}

export interface AgentChatEntry {
  executorId?: string | null;
  agentId: AgentName;
  projectPath: string;
  agentSessionId?: string | null;
  model?: string;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  agentSettingsById?: Record<string, AgentSettingsEnvelope>;
  nativeSession?: AgentNativeSessionRef | null;
  agentOwnershipEpoch?: string;
  nativeSeedReceipt?: NativeSeedReceipt | null;
  carryOverSegments?: readonly CarryOverSegmentRef[];
  carryOverMigrationQuarantine?: { artifactId: string; errorCode: string } | null;
  pendingPreambleBoundary?: PendingPreambleBoundary | null;
  preambleSelection?: ChatPreambleSelection;
}

export interface RequiredChatExecutionConfig extends PersistedChatExecutionConfig {
  projectPath: string;
  model: string;
  permissionMode: PermissionMode;
  thinkingMode: ThinkingMode;
  agentSettingsById: Record<string, AgentSettingsEnvelope>;
}

export function requireChatExecutionConfig(
  chatId: string,
  entry: PersistedChatExecutionConfig | null | undefined,
): RequiredChatExecutionConfig {
  if (!entry) throw new Error(`Session not initialized: ${chatId}`);
  if (!entry.projectPath) throw new Error(`Chat ${chatId} is missing projectPath`);
  if (!entry.model) throw new Error(`Chat ${chatId} is missing model`);

  return {
    ...(entry.executorId === undefined ? {} : { executorId: entry.executorId }),
    projectPath: entry.projectPath,
    model: entry.model,
    permissionMode: normalizePermissionMode(entry.permissionMode),
    thinkingMode: normalizeThinkingMode(entry.thinkingMode),
    agentSettingsById: entry.agentSettingsById ?? {},
  };
}

export interface StartAgentSessionRequest {
  chatId: string;
  command: string;
  projectPath: string;
  images?: AgentCommandImage[];
  model?: string;
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  agentSettings?: AgentSettingsEnvelope;
}

export interface RunAgentTurnRequest {
  chatId: string;
  command: string;
  images?: AgentCommandImage[];
  model?: string;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  agentSettings?: AgentSettingsEnvelope;
}

export type RunAgentTurnOptions = Omit<RunAgentTurnRequest, 'chatId' | 'command'> & {
  questionReply?: AsyncQuestionReply;
  clientRequestId?: string;
  clientMessageId?: string;
  transcriptViewId?: string;
  excludedResendOrdinals?: readonly number[];
  turnId?: string;
  commandType?: AgentExecutionCommandType;
  executionAdmission?: AgentExecutionAdmission;
  integrationEndpoint?: AgentEndpointSelection | null;
};

export interface StartSessionOptions {
  onContextPreparation?: (phase: 'compacting-context' | 'starting-agent') => void;
  images?: AgentCommandImage[];
  model?: string;
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  agentSettings?: AgentSettingsEnvelope;
  projectPath?: string;
  clientRequestId?: string;
  clientMessageId?: string;
  turnId?: string;
  commandType?: AgentExecutionCommandType;
  executionAdmission?: AgentExecutionAdmission;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  dispatchDeadline?: number;
}

export interface AgentSteerOptions {
  readonly questionReply?: AsyncQuestionReply;
  readonly clientRequestId: string;
  readonly clientMessageId: string;
  readonly transcriptViewId: string;
}

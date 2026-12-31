import {
  isPermissionMode,
  normalizePermissionMode,
  normalizeThinkingMode,
  type PermissionMode,
  type ThinkingMode,
} from "./chat-modes.js";
import type { AgentSettingsEnvelope } from "./agent-integration.js";
import type { JsonObject } from "./json.js";
import type { AgentCommandImage } from "./ws-requests.js";
import type { ApiProtocol } from "./api-providers.js";
import type { ChatExecutionControlState } from "./chat-execution-control.js";
import { type ChatTransientControlAction } from "./chat-transient-feed.js";
import type { HttpErrorResponse } from "./http-error.js";
import type { ChatListEntry } from "./chat-list.js";
import type { ChatRelationships } from "./chat-parentage.js";
import type { CommandTagMutationOutcome } from "./chat-tag-mutations.js";
import type { ErrorCode } from "./error-codes.js";
import { isExecutorId } from "./executors.js";
import { optionalApiProtocol, optionalAgentSettings } from "./chat-execution-command-parsing.js";
import { parseHandoffForkConsent } from "./chat-fork-command-parsing.js";
import type { AsyncQuestionReply } from "./async-user-questions.js";
import {
  parseCommandQuestionReply,
  parseCommandUserMessagePresentation,
  rejectQuestionReply,
} from "./chat-input-command-parsing.js";

import { type PreambleId } from "./preambles.js";
import type { ScriptPermissions } from "./script-permissions.js";
import type { ChatStopOutcome } from "./chat-stop.js";
import type { UserMessagePresentation } from "./user-message-presentation.js";
import { CommandRequestValidationError, optionalNonEmptyString, optionalNullableString, optionalString, requestRecord, requiredChatId, requiredCommandCorrelationId, requiredContent, requiredString, requiredStringContent } from "./command-request-validation.js";

type CommandStatus = "accepted" | "duplicate";

export type CommandErrorCode = Extract<
  ErrorCode,
  | "VALIDATION_FAILED"
  | "SESSION_NOT_FOUND"
  | "IDEMPOTENCY_CONFLICT"
  | "CHAT_ID_COLLISION"
  | "QUEUE_ENTRY_NOT_FOUND"
  | "QUEUE_ENTRY_ALREADY_SENT"
  | "QUEUE_ENTRY_IN_FLIGHT"
  | "QUEUE_ENTRY_REVISION_CONFLICT"
  | "QUEUE_ENTRY_REORDER_CONFLICT"
  | "QUEUE_ATTACHMENTS_FULL"
  | "QUEUE_PAUSE_CHANGED"
  | "STEER_NOT_DELIVERED"
  | "STEER_OUTCOME_UNKNOWN"
  | "STEER_PROVIDER_REJECTED"
  | "STEER_TURN_UNAVAILABLE"
  | "STEER_TURN_CHANGED"
  | "STEER_TURN_NOT_STEERABLE"
  | "STEER_CAPACITY_EXHAUSTED"
  | "QUEUE_STEER_FINALIZATION_FAILED"
  | "QUEUE_STEER_RECOVERY_FAILED"
  | "PERMISSION_NOT_ACTIONABLE"
  | "PERMISSION_DECISION_NOT_DELIVERED"
  | "PERMISSION_DECISION_OUTCOME_UNKNOWN"
  | "UNSUPPORTED_AGENT"
  | "EXPECTED_AGENT_MISMATCH"
  | "EXPLICIT_BYPASS_REQUIRED"
  | "INCOMPLETE_EXECUTION_CONFIG"
  | "STALE_CHAT_OWNERSHIP"
  | "OWNERSHIP_TRANSFER_PENDING"
  | "AGENT_HANDOFF_REQUIRES_IDLE"
  | "CARRYOVER_COMPACTION_REQUIRED"
  | "CARRYOVER_COMPACTION_UNAVAILABLE"
  | "CARRYOVER_COMPACTION_FAILED"
  | "SOURCE_TRANSCRIPT_UNAVAILABLE"
  | "CONTEXT_ENVELOPE_MISMATCH"
  | "PREAMBLE_SLASH_COMMAND_BLOCKED"
  | "PREAMBLE_SELECTION_COMPOSITION_INVALID"
  | "CHAT_DELETED"
  | "OPERATION_UNSUPPORTED"
  | "SOURCE_REVISION_CHANGED"
  | "TRANSCRIPT_UNAVAILABLE"
  | "TRANSCRIPT_NOT_YET_PERSISTED"
  | "STALE_TRANSCRIPT_VIEW"
  | "AGENT_RESUME_NOT_DELEGATED"
  | "AGENT_STOP_NOT_DELEGATED"
  | "PROJECT_PATH_UPDATE_UNSUPPORTED"
  | "PROJECT_PATH_DESTINATION_REJECTED"
  | "PROJECT_PATH_UPDATE_OUTCOME_UNKNOWN"
  | "PROJECT_PATH_UPDATE_FAILED"
  | "CHAT_NOT_IDLE"
  | "PROJECT_PATH_OUTSIDE_BASE"
  | "PROJECT_PATH_NOT_FOUND"
  | "PROJECT_PATH_NOT_DIRECTORY"
  | "PROJECT_PATH_NATIVE_PATH_UNRESOLVED"
  | "PROJECT_UNAVAILABLE"
  | "SESSION_BUSY"
  | "REQUEST_NOT_FOUND"
  | "SERVER_SHUTTING_DOWN"
  | "EXECUTOR_UNAVAILABLE"
  | "EXECUTOR_BUSY"
  | "INTERNAL_ERROR"
>;

export interface CommandAcceptedResponse {
  success: true;
  commandType: string;
  clientRequestId: string;
  chatId?: string;
  turnId?: string;
  status: CommandStatus;
  acceptedAt: string;
  tagMutation?: CommandTagMutationOutcome;
}

export interface AgentTurnCommandResponse
  extends CommandAcceptedResponse, Partial<ChatRelationships> {
  chatId: string;
  turnId: string;
  chat?: ChatListEntry | null;
}

export interface StartChatCommandResponse extends AgentTurnCommandResponse {
  chat: ChatListEntry | null;
}

const CHAT_START_ORIGINS = [
  "agent-command",
  "interactive",
  "cli",
  "scheduled",
] as const;

type ChatStartOrigin = (typeof CHAT_START_ORIGINS)[number];
type ClientChatStartOrigin = Extract<
  ChatStartOrigin,
  "interactive" | "cli"
>;

export interface ForkChatResponse {
  success: true;
  chat: ChatListEntry;
}

export interface ForkChatCommandRequest {
  sourceChatId: string;
  chatId: string;
  upToOrdinal?: number;
  allowHandoffFork?: boolean;
  transcriptViewId?: string;
  clientRequestId?: string;
}

export interface ForkRunCommandResponse extends AgentTurnCommandResponse {
  chat: ChatListEntry;
}

export interface StartChatCommandRequest {
  executorId?: string | null;
  origin: ClientChatStartOrigin;
  clientRequestId: string;
  clientMessageId: string;
  chatId: string;
  parentChatId?: string;
  agentId: string;
  projectPath: string;
  model: string;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
  permissionMode: PermissionMode;
  chatScriptPermissions?: ScriptPermissions;
  thinkingMode: ThinkingMode;
  agentSettings: AgentSettingsEnvelope;
  command: string;
  images?: AgentCommandImage[];
  tags?: string[];
  userMessagePresentation?: UserMessagePresentation;
  orderedPreambleIds?: readonly PreambleId[];
}

export interface AgentRunCommandRequest {
  questionReply?: AsyncQuestionReply;
  clientRequestId: string;
  clientMessageId: string;
  chatId: string;
  transcriptViewId: string;
  excludedResendOrdinals?: number[];
  command: string;
  images?: AgentCommandImage[];
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  agentSettings?: AgentSettingsEnvelope;
  model?: string;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
  expectedAgentId?: string;
  expectedAgentOwnershipEpoch?: string;
  tagsToAdd?: string[];
  permissionFallbackPolicy?: "require-explicit-bypass";
  handoff?: AgentHandoffRequest;
  userMessagePresentation?: UserMessagePresentation;
  addPreambleIds?: readonly PreambleId[];
}

export interface AgentHandoffTarget {
  executorId?: string | null;
  projectPath?: string;
  agentId: string;
  model: string;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  agentSettings?: AgentSettingsEnvelope;
}

export interface AgentHandoffRequest {
  target: AgentHandoffTarget;
  expectedAgentOwnershipEpoch: string;
}

export interface NativeSessionBinding {
  agentOwnershipEpoch: string;
  transcriptViewId: string;
  sessionOrdinal: number;
}

export interface NativeSessionStatus {
  binding: NativeSessionBinding | null;
  availability: "present" | "missing" | "unknown";
}

export interface FreshSessionRequest {
  chatId: string;
  clientRequestId: string;
  binding: NativeSessionBinding;
}

export interface AgentHandoffCommandRequest {
  chatId: string;
  clientRequestId: string;
  handoff: AgentHandoffRequest;
}

export interface AgentHandoffCommandResponse {
  success: true;
  chatId: string;
  chat: ChatListEntry;
}

export interface ForkSourceExpectation {
  agentId: string;
  agentOwnershipEpoch: string;
  transcriptViewId: string;
  executorId: string;
  projectPath: string;
  permissionMode: PermissionMode;
  model: string;
  apiProviderId: string | null;
  modelEndpointId: string | null;
  modelProtocol: ApiProtocol | null;
  providerRevision: number | null;
}

export interface ForkRunCommandRequest {
  expectedSource?: ForkSourceExpectation;
  clientRequestId: string;
  clientMessageId: string;
  sourceChatId: string;
  chatId: string;
  command: string;
  allowHandoffFork?: boolean;
  images?: AgentCommandImage[];
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  agentSettings?: AgentSettingsEnvelope;
  model?: string;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
}

export interface QueueDestination {
  executorId: string;
  agentId: string;
  projectPath: string;

  tailEntryId: string | null;
}

export interface QueueEntryCreateCommandRequest {
  expectedQueueDestination?: QueueDestination;
  clientRequestId: string;
  clientMessageId: string;
  chatId: string;
  transcriptViewId: string;
  excludedResendOrdinals?: number[];
  content: string;
  images?: AgentCommandImage[];
  expectedModel?: string;
  expectedAgentId?: string;
  expectedAgentOwnershipEpoch?: string;
  handoff?: AgentHandoffRequest;
  addPreambleIds?: readonly PreambleId[];
}

export interface QueueEntryReplaceCommandRequest {
  clientRequestId: string;
  chatId: string;
  entryId: string;
  content: string;
  expectedRevision: number;
}

export interface QueueEntryDeleteCommandRequest {
  clientRequestId: string;
  chatId: string;
  entryId: string;
}

export type QueueEntryPlacement = "before" | "after";

export interface QueueEntryMoveCommandRequest {
  clientRequestId: string;
  chatId: string;
  entryId: string;
  targetEntryId: string;
  placement: QueueEntryPlacement;
  expectedReorderRevision: number;
  expectedSourceRevision: number;
  expectedTargetRevision: number;
}

export interface QueueEntryCommandResponse extends CommandAcceptedResponse {
  entryId: string;
  control: ChatExecutionControlState;
}

export interface QueueEntryDeleteResponse extends CommandAcceptedResponse {
  entryId: string;
  control: ChatExecutionControlState;
}

type SteerUnavailableTurnPolicy = "reject" | "queue";

export interface SteerCommandRequest {
  questionReply?: AsyncQuestionReply;
  expectedAgentId?: string;
  expectedAgentOwnershipEpoch?: string;
  clientRequestId: string;
  clientMessageId: string;
  chatId: string;
  transcriptViewId: string;
  content: string;
  userMessagePresentation?: UserMessagePresentation;
  whenTurnUnavailable?: SteerUnavailableTurnPolicy;
  addPreambleIds?: readonly PreambleId[];
}

export type SteerAcknowledgement = "submitted" | "confirmed";

export interface SteerCommandResponse
  extends CommandAcceptedResponse, Partial<ChatRelationships> {
  commandType: "steer";
  chatId: string;
  turnId: string;
  steerAcknowledgement?: SteerAcknowledgement;
  delivery?: never;
}

export interface QueuedSteerCommandResponse extends CommandAcceptedResponse {
  commandType: "steer";
  chatId: string;
  delivery: "queued";
  entryId: string;
  control: ChatExecutionControlState;
}

export interface QueueEntrySteerCommandRequest {
  clientRequestId: string;
  chatId: string;
  transcriptViewId: string;
  entryId: string;
  expectedRevision: number;
  expectedReorderRevision: number;
}

export interface QueueEntrySteerCommandResponse extends SteerCommandResponse {
  serverInstanceId: string;
  control?: ChatExecutionControlState;
}

export interface QueuedQueueEntrySteerCommandResponse extends CommandAcceptedResponse {
  commandType: "steer";
  chatId: string;
  delivery: "queued";
  entryId: string;
  serverInstanceId: string;
  control: ChatExecutionControlState;
}

export interface QueueCommandErrorResponse extends HttpErrorResponse {
  control?: ChatExecutionControlState;
}

interface QueueMutationRequest {
  chatId: string;
}

export type QueuePauseRequest = QueueMutationRequest;

export interface QueueResumeRequest extends QueueMutationRequest {
  pauseId: string;
}

export interface QueueMutationResponse {
  success: true;
  chatId: string;
  control: ChatExecutionControlState;
}

export interface PermissionDecisionPayload {
  allow: boolean;
  alwaysAllow?: boolean;
  response?: Record<string, unknown>;
}
export interface PermissionDecisionCommandRequest extends PermissionDecisionPayload {
  clientRequestId: string;
  chatId: string;
  permissionOccurrenceId: string;
  alwaysAllow: boolean;
  control: ChatTransientControlAction;
}

export interface AgentStopCommandRequest {
  clientRequestId: string;
  chatId: string;
  agentId?: string;
}

export interface AgentStopResponse
  extends CommandAcceptedResponse, Partial<ChatRelationships> {
  outcome: ChatStopOutcome;
  control: ChatExecutionControlState;
}

export interface AgentInterruptAndSendCommandRequest {
  clientRequestId: string;
  chatId: string;
  agentId?: string;
}

export interface AgentInterruptAndSendResponse extends CommandAcceptedResponse {
  outcome: ChatStopOutcome;
  control: ChatExecutionControlState;
}

export interface CompactCommandRequest {
  clientRequestId: string;
  chatId: string;
  instructions?: string;
}

export interface ExecutionSettingsPatchRequest {
  chatId: string;
  expectedAgentOwnershipEpoch?: string;
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  agentSettingsPatch?: JsonObject;
}

export interface ExecutionSettingsPatchResponse {
  success: true;
  chatId: string;
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  agentSettings: AgentSettingsEnvelope;
}

export interface ModelPatchRequest {
  permissionMode?: PermissionMode;
  chatId: string;
  expectedAgentOwnershipEpoch?: string;
  ifSettingsRecoveryPending?: true;
  model: string;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
}

export interface ModelPatchResponse {
  success: true;
  chatId: string;
  model: string;
  permissionMode?: PermissionMode;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
}

export interface ProjectPathPatchRequest {
  chatId: string;
  projectPath: string;
  expectedExecutorId: string;
  expectedAgentOwnershipEpoch: string;
  expectedProjectPath: string;
}

export interface ProjectPathPatchResponse {
  success: true;
  chatId: string;
  projectPath: string;
  effectiveProjectKey: string;
  previousProjectPath: string;
}

function parseForkSourceExpectation(value: unknown): ForkSourceExpectation {
  const body = requestRecord(value);
  const { executorId, permissionMode, providerRevision } = body;
  if (typeof executorId !== "string" || !isExecutorId(executorId)) {
    throw new CommandRequestValidationError(
      "expectedSource.executorId is invalid",
    );
  }
  if (!isPermissionMode(permissionMode)) {
    throw new CommandRequestValidationError(
      "expectedSource.permissionMode is invalid",
    );
  }
  if (
    providerRevision !== null &&
    (typeof providerRevision !== "number" ||
      !Number.isSafeInteger(providerRevision) ||
      providerRevision < 0)
  ) {
    throw new CommandRequestValidationError(
      "expectedSource.providerRevision is invalid",
    );
  }
  const modelProtocol = optionalApiProtocol(body.modelProtocol);
  if (modelProtocol === undefined) {
    throw new CommandRequestValidationError(
      "expectedSource.modelProtocol is required",
    );
  }
  return {
    agentId: requiredContent(body, "agentId"),
    agentOwnershipEpoch: requiredContent(body, "agentOwnershipEpoch"),
    transcriptViewId: requiredContent(body, "transcriptViewId"),
    executorId,
    projectPath: requiredContent(body, "projectPath"),
    permissionMode,
    model: requiredStringContent(body, "model"),
    apiProviderId:
      body.apiProviderId === null
        ? null
        : requiredContent(body, "apiProviderId"),
    modelEndpointId:
      body.modelEndpointId === null
        ? null
        : requiredContent(body, "modelEndpointId"),
    modelProtocol,
    providerRevision,
  };
}

export function parseForkRunCommandRequest(
  value: unknown,
): ForkRunCommandRequest {
  const body = requestRecord(value);
  rejectQuestionReply(body);
  const images = optionalImages(body.images);
  const allowHandoffFork = parseHandoffForkConsent(body);
  const request = {
    clientRequestId: requiredCommandCorrelationId(body, "clientRequestId"),
    clientMessageId: requiredCommandCorrelationId(body, "clientMessageId"),
    sourceChatId: requiredChatId(body, "sourceChatId"),
    chatId: requiredChatId(body, "chatId"),
    command: contentOrImages(body, "command", images),
    ...(allowHandoffFork ? { allowHandoffFork: true } : {}),
    ...(images === undefined ? {} : { images }),
  };
  if ("expectedSource" in body) {
    if (
      [
        "permissionMode",
        "thinkingMode",
        "agentSettings",
        "model",
        "apiProviderId",
        "modelEndpointId",
        "modelProtocol",
      ].some((field) => field in body)
    ) {
      throw new CommandRequestValidationError(
        "expectedSource cannot be combined with execution overrides",
      );
    }
    return {
      ...request,
      expectedSource: parseForkSourceExpectation(body.expectedSource),
    };
  }
  const agentSettings = optionalAgentSettings(
    body.agentSettings,
    "agentSettings",
  );
  const model = optionalString(body, "model");
  return {
    ...request,
    permissionMode:
      body.permissionMode === undefined
        ? undefined
        : normalizePermissionMode(body.permissionMode),
    thinkingMode:
      body.thinkingMode === undefined
        ? undefined
        : normalizeThinkingMode(body.thinkingMode),
    ...(agentSettings === undefined ? {} : { agentSettings }),
    ...(model === undefined ? {} : { model }),
    apiProviderId: optionalNullableString(body, "apiProviderId"),
    modelEndpointId: optionalNullableString(body, "modelEndpointId"),
    modelProtocol: optionalApiProtocol(body.modelProtocol),
  };
}

export function parseSteerCommandRequest(value: unknown): SteerCommandRequest {
  const body = requestRecord(value);
  const questionReply = parseCommandQuestionReply(body, "content");
  const userMessagePresentation = parseCommandUserMessagePresentation(
    body.userMessagePresentation,
  );
  if (
    body.whenTurnUnavailable !== undefined &&
    body.whenTurnUnavailable !== "reject" &&
    body.whenTurnUnavailable !== "queue"
  ) {
    throw new CommandRequestValidationError(
      "whenTurnUnavailable must be reject or queue",
    );
  }
  if (
    body.whenTurnUnavailable === "queue" &&
    userMessagePresentation !== undefined
  ) {
    throw new CommandRequestValidationError(
      "A steer that may be queued cannot set userMessagePresentation",
    );
  }
  return {
    clientRequestId: requiredCommandCorrelationId(body, "clientRequestId"),
    clientMessageId: requiredCommandCorrelationId(body, "clientMessageId"),
    chatId: requiredChatId(body, "chatId"),
    transcriptViewId: requiredString(body, "transcriptViewId"),
    content: requiredContent(body, "content"),
    ...(questionReply ? { questionReply } : {}),
    ...(body.expectedAgentId === undefined
      ? {}
      : { expectedAgentId: optionalNonEmptyString(body, "expectedAgentId") }),
    ...(body.expectedAgentOwnershipEpoch === undefined
      ? {}
      : {
          expectedAgentOwnershipEpoch: optionalNonEmptyString(
            body,
            "expectedAgentOwnershipEpoch",
          ),
        }),
    ...(userMessagePresentation === undefined
      ? {}
      : { userMessagePresentation }),
    ...(body.whenTurnUnavailable === undefined
      ? {}
      : { whenTurnUnavailable: body.whenTurnUnavailable }),
  };
}

function contentOrImages(
  body: Record<string, unknown>,
  field: string,
  images: AgentCommandImage[] | undefined,
): string {
  const value = typeof body[field] === "string" ? body[field] : "";
  if (!value.trim() && (!images || images.length === 0)) {
    throw new CommandRequestValidationError(`${field} or images are required`);
  }
  return value;
}

function optionalImages(value: unknown): AgentCommandImage[] | undefined {
  if (value === undefined || value === null) return undefined;
  if (!Array.isArray(value))
    throw new CommandRequestValidationError("images must be an array");
  return value.map((entry) => {
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      throw new CommandRequestValidationError(
        "images must contain attachment objects",
      );
    }
    const image = entry as Record<string, unknown>;
    if (typeof image.data !== "string" || !image.data) {
      throw new CommandRequestValidationError("attachment data is required");
    }
    if (image.name !== undefined && typeof image.name !== "string") {
      throw new CommandRequestValidationError(
        "attachment name must be a string",
      );
    }
    if (image.mimeType !== undefined && typeof image.mimeType !== "string") {
      throw new CommandRequestValidationError(
        "attachment mimeType must be a string",
      );
    }
    return {
      data: image.data,
      ...(image.name === undefined ? {} : { name: image.name }),
      ...(image.mimeType === undefined ? {} : { mimeType: image.mimeType }),
    };
  });
}

export { CommandRequestValidationError };
export { parseNativeSessionStatus } from "./chat-execution-command-parsing.js";

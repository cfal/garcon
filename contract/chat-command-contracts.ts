import {
  isPermissionMode,
  normalizePermissionMode,
  normalizeThinkingMode,
  type PermissionMode,
  type ThinkingMode,
} from "./chat-modes.js";
import type { AgentSettingsEnvelope } from "./agent-integration.js";
import type { PermissionConfirmation } from "./permission-review.js";
import type { JsonObject } from "./json.js";
import type { AgentCommandImage } from "./ws-requests.js";
import type { ApiProtocol } from "./api-providers.js";
import type { ChatExecutionControlState } from "./chat-execution-control.js";
import {
  parseChatTransientControlAction,
  type ChatTransientControlAction,
} from "./chat-transient-feed.js";
import type { HttpErrorResponse } from "./http-error.js";
import type { ChatListEntry } from "./chat-list.js";
import type { ChatRelationships } from "./chat-parentage.js";
import type { CommandTagMutationOutcome } from "./chat-tag-mutations.js";
import type { ErrorCode } from "./error-codes.js";
import { normalizeTags } from "./tags.js";
import { isExecutorId } from "./executors.js";
import {
  optionalAgentHandoffRequest,
  permissionConfirmationFields,
  optionalPermissionMode,
  optionalThinkingMode,
  optionalApiProtocol,
  requiredAgentSettings,
  optionalAgentSettings,
} from "./chat-execution-command-parsing.js";
export {
  parseAgentHandoffCommandRequest,
  parseNativeSessionStatus,
} from "./chat-execution-command-parsing.js";
import { parseHandoffForkConsent } from "./chat-fork-command-parsing.js";
import { normalizeAskUserQuestionDecisionResponse } from "./ask-user-question-response.js";
import type { AsyncQuestionReply } from "./async-user-questions.js";
import {
  parseCommandQuestionReply,
  parseCommandUserMessagePresentation,
  rejectQuestionReply,
} from "./chat-input-command-parsing.js";

export {
  parseDeleteChatCommandRequest,
  parseForkChatCommandRequest,
} from "./chat-fork-command-parsing.js";
export {
  ASK_USER_QUESTION_ID_MAX_BYTES,
  ASK_USER_QUESTION_MAX_ANSWERS,
  ASK_USER_QUESTION_MAX_SELECTED_OPTIONS,
  ASK_USER_QUESTION_REASON_MAX_BYTES,
  ASK_USER_QUESTION_RESPONSE_MAX_BYTES,
  normalizeAskUserQuestionDecisionResponse,
  type AskUserQuestionAnswerPayload,
  type AskUserQuestionAnsweredResponse,
  type AskUserQuestionDecisionResponse,
  type AskUserQuestionSkippedResponse,
} from "./ask-user-question-response.js";
import { optionalOrderedPreambleIds, type PreambleId } from "./preambles.js";
import { parseScriptPermissions } from "./script-permission-parsing.js";
import type { ScriptPermissions } from "./script-permissions.js";
import type { ChatStopOutcome, UserMessagePresentation } from "./chat-types.js";
import {
  CommandRequestValidationError,
  optionalChatId,
  optionalNonEmptyString,
  optionalNullableString,
  optionalRecord,
  optionalString,
  requestRecord,
  requiredChatId,
  requiredCommandCorrelationId,
  requiredContent,
  requiredQueueEntryId,
  requiredString,
  requiredStringContent,
} from "./command-request-validation.js";

export {
  COMMAND_CORRELATION_ID_MAX_BYTES,
  QUEUE_ENTRY_ID_MAX_BYTES,
  CommandRequestValidationError,
  isCommandCorrelationIdWithinLimit,
  isQueueEntryIdWithinLimit,
} from "./command-request-validation.js";

export type CommandStatus = "accepted" | "duplicate";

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

export const CHAT_START_ORIGINS = [
  "agent-command",
  "interactive",
  "cli",
  "scheduled",
] as const;

export type ChatStartOrigin = (typeof CHAT_START_ORIGINS)[number];
export type ClientChatStartOrigin = Extract<
  ChatStartOrigin,
  "interactive" | "cli"
>;

export function recordsStartupPreferences(origin: ChatStartOrigin): boolean {
  return origin === "interactive";
}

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

export interface DeleteChatCommandRequest {
  chatId: string;
}

export interface ForkRunCommandResponse extends AgentTurnCommandResponse {
  chat: ChatListEntry;
}

export interface CommandErrorResponse extends HttpErrorResponse {
  errorCode: CommandErrorCode;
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
  permissionConfirmation?: PermissionConfirmation;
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
  permissionConfirmation?: PermissionConfirmation;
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
  permissionConfirmation?: PermissionConfirmation;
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

export type SteerUnavailableTurnPolicy = "reject" | "queue";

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

export type SteerDeliveryOutcome = "not-sent" | "unknown" | "accepted";

export interface QueueEntrySteerErrorResponse extends HttpErrorResponse {
  errorCode: CommandErrorCode;
  deliveryOutcome: SteerDeliveryOutcome;
  serverInstanceId: string;
  control?: ChatExecutionControlState;
}

export interface QueueCommandErrorResponse extends HttpErrorResponse {
  control?: ChatExecutionControlState;
}

export interface QueueMutationRequest {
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
  permissionConfirmation?: PermissionConfirmation;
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
  permissionConfirmation?: PermissionConfirmation;
  permissionMode?: PermissionMode;
  chatId: string;
  expectedAgentOwnershipEpoch?: string;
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
  permissionConfirmation?: PermissionConfirmation;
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

export function parseStartChatCommandRequest(
  value: unknown,
): StartChatCommandRequest {
  const body = requestRecord(value);
  rejectQuestionReply(body);
  const executorId = body.executorId;
  if (executorId != null && !isExecutorId(executorId))
    throw new CommandRequestValidationError("executorId is invalid");
  if ("options" in body)
    throw new CommandRequestValidationError("options is not supported");
  if ("parentChat" in body || "lineage" in body) {
    throw new CommandRequestValidationError(
      "Storage relationships are not supported; use parentChatId",
    );
  }
  const origin = clientChatStartOrigin(body.origin);
  const chatScriptPermissions = body.chatScriptPermissions === undefined
    ? undefined
    : parseScriptPermissions(body.chatScriptPermissions);
  if (body.chatScriptPermissions !== undefined && chatScriptPermissions === null) {
    throw new CommandRequestValidationError("chatScriptPermissions is invalid");
  }
  const clientRequestId = requiredCommandCorrelationId(body, "clientRequestId");
  const clientMessageId = requiredCommandCorrelationId(body, "clientMessageId");
  const chatId = requiredChatId(body, "chatId");
  const parentChatId = optionalChatId(body, "parentChatId");
  const agentId = requiredString(body, "agentId");
  const images = optionalImages(body.images);
  const command = contentOrImages(body, "command", images);
  const agentSettings = requiredAgentSettings(
    body.agentSettings,
    "agentSettings",
  );
  const userMessagePresentation = parseCommandUserMessagePresentation(
    body.userMessagePresentation,
  );
  const orderedPreambleIds = optionalOrderedPreambleIds(
    body.orderedPreambleIds,
  );
  if (agentSettings.ownerId !== agentId) {
    throw new CommandRequestValidationError(
      "agentSettings must be owned by agentId",
    );
  }
  return {
    origin,
    clientRequestId,
    clientMessageId,
    chatId,
    ...(parentChatId === undefined ? {} : { parentChatId }),
    agentId,
    projectPath: requiredContent(body, "projectPath"),
    ...(executorId === undefined ? {} : { executorId }),
    model: requiredString(body, "model"),
    apiProviderId: optionalNullableString(body, "apiProviderId"),
    modelEndpointId: optionalNullableString(body, "modelEndpointId"),
    modelProtocol: optionalApiProtocol(body.modelProtocol),
    permissionMode: normalizePermissionMode(body.permissionMode),
    ...(chatScriptPermissions == null ? {} : { chatScriptPermissions }),
    thinkingMode: normalizeThinkingMode(body.thinkingMode),
    agentSettings,
    command,
    ...(images === undefined ? {} : { images }),
    tags: normalizeTags(Array.isArray(body.tags) ? body.tags : []),
    ...(userMessagePresentation === undefined
      ? {}
      : { userMessagePresentation }),
    ...(orderedPreambleIds === undefined ? {} : { orderedPreambleIds }),
  };
}

function clientChatStartOrigin(value: unknown): ClientChatStartOrigin {
  if (value === "interactive" || value === "cli") return value;
  throw new CommandRequestValidationError("origin must be interactive or cli");
}

export function parseAgentRunCommandRequest(
  value: unknown,
): AgentRunCommandRequest {
  const body = requestRecord(value);
  const questionReply = parseCommandQuestionReply(body, "command");
  const handoff = optionalAgentHandoffRequest(body.handoff);
  const userMessagePresentation = parseCommandUserMessagePresentation(
    body.userMessagePresentation,
  );
  const images = optionalImages(body.images);
  const model = optionalNonEmptyString(body, "model");
  const apiProviderId = optionalNullableString(body, "apiProviderId");
  const modelEndpointId = optionalNullableString(body, "modelEndpointId");
  const modelProtocol = optionalApiProtocol(body.modelProtocol);
  if (
    model === undefined &&
    (apiProviderId !== undefined ||
      modelEndpointId !== undefined ||
      modelProtocol !== undefined)
  ) {
    throw new CommandRequestValidationError(
      "model is required with routing overrides",
    );
  }
  if (modelEndpointId !== undefined && apiProviderId === undefined) {
    throw new CommandRequestValidationError(
      "apiProviderId is required with modelEndpointId",
    );
  }
  const permissionMode = optionalPermissionMode(body.permissionMode);
  const thinkingMode = optionalThinkingMode(body.thinkingMode);
  const agentSettings = optionalAgentSettings(
    body.agentSettings,
    "agentSettings",
  );
  if (
    handoff &&
    (model !== undefined ||
      apiProviderId !== undefined ||
      modelEndpointId !== undefined ||
      modelProtocol !== undefined ||
      permissionMode !== undefined ||
      thinkingMode !== undefined ||
      agentSettings !== undefined)
  ) {
    throw new CommandRequestValidationError(
      "handoff cannot be combined with same-agent execution overrides",
    );
  }
  const expectedAgentId = optionalNonEmptyString(body, "expectedAgentId");
  const expectedAgentOwnershipEpoch = optionalNonEmptyString(
    body,
    "expectedAgentOwnershipEpoch",
  );
  const permissionFallbackPolicy = body.permissionFallbackPolicy;
  if (
    permissionFallbackPolicy !== undefined &&
    permissionFallbackPolicy !== null &&
    permissionFallbackPolicy !== "require-explicit-bypass"
  ) {
    throw new CommandRequestValidationError(
      "permissionFallbackPolicy is invalid",
    );
  }
  let tagsToAdd: string[] | undefined;
  if (body.tagsToAdd !== undefined && body.tagsToAdd !== null) {
    if (!Array.isArray(body.tagsToAdd)) {
      throw new CommandRequestValidationError("tagsToAdd must be an array");
    }
    tagsToAdd = normalizeTags(body.tagsToAdd);
  }
  return {
    ...permissionConfirmationFields(body),
    clientRequestId: requiredCommandCorrelationId(body, "clientRequestId"),
    clientMessageId: requiredCommandCorrelationId(body, "clientMessageId"),
    chatId: requiredChatId(body, "chatId"),
    transcriptViewId: requiredString(body, "transcriptViewId"),
    ...(optionalResendOrdinals(body.excludedResendOrdinals) ?? {}),
    command: contentOrImages(body, "command", images),
    ...(images === undefined ? {} : { images }),
    ...(permissionMode === undefined ? {} : { permissionMode }),
    ...(thinkingMode === undefined ? {} : { thinkingMode }),
    ...(agentSettings === undefined ? {} : { agentSettings }),
    ...(model === undefined ? {} : { model }),
    ...(apiProviderId === undefined ? {} : { apiProviderId }),
    ...(modelEndpointId === undefined ? {} : { modelEndpointId }),
    ...(modelProtocol === undefined ? {} : { modelProtocol }),
    ...(expectedAgentId === undefined ? {} : { expectedAgentId }),
    ...(expectedAgentOwnershipEpoch === undefined
      ? {}
      : { expectedAgentOwnershipEpoch }),
    ...(tagsToAdd === undefined ? {} : { tagsToAdd }),
    ...(permissionFallbackPolicy === "require-explicit-bypass"
      ? { permissionFallbackPolicy }
      : {}),
    ...(handoff === undefined ? {} : { handoff }),
    ...(userMessagePresentation === undefined
      ? {}
      : { userMessagePresentation }),
    ...(questionReply ? { questionReply } : {}),
  };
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

function optionalQueueDestination(
  value: unknown,
): QueueDestination | undefined {
  if (value === undefined || value === null) return undefined;
  const body = requestRecord(value);
  const executorId = requiredString(body, "executorId");
  if (!isExecutorId(executorId)) {
    throw new CommandRequestValidationError(
      "expectedQueueDestination.executorId is invalid",
    );
  }
  return {
    executorId,
    agentId: requiredString(body, "agentId"),
    projectPath: requiredContent(body, "projectPath"),
    tailEntryId:
      body.tailEntryId === null
        ? null
        : requiredQueueEntryId(body, "tailEntryId"),
  };
}

export function parseQueueEntryCreateCommandRequest(
  value: unknown,
): QueueEntryCreateCommandRequest {
  const body = requestRecord(value);
  rejectQuestionReply(body);
  const images = optionalImages(body.images);
  const content = requiredStringContent(body, "content");
  const expectedQueueDestination = optionalQueueDestination(
    body.expectedQueueDestination,
  );
  const expectedModel = optionalString(body, "expectedModel");
  const expectedAgentId = optionalNonEmptyString(body, "expectedAgentId");
  const expectedAgentOwnershipEpoch = optionalNonEmptyString(
    body,
    "expectedAgentOwnershipEpoch",
  );
  if (!content.trim() && !images?.length) {
    throw new CommandRequestValidationError("content or images are required");
  }
  return {
    ...permissionConfirmationFields(body),
    clientRequestId: requiredCommandCorrelationId(body, "clientRequestId"),
    clientMessageId: requiredCommandCorrelationId(body, "clientMessageId"),
    chatId: requiredChatId(body, "chatId"),
    transcriptViewId: requiredString(body, "transcriptViewId"),
    ...(optionalResendOrdinals(body.excludedResendOrdinals) ?? {}),
    content,
    ...(images === undefined ? {} : { images }),
    ...(expectedModel === undefined ? {} : { expectedModel }),
    ...(expectedAgentId === undefined ? {} : { expectedAgentId }),
    ...(expectedAgentOwnershipEpoch === undefined
      ? {}
      : { expectedAgentOwnershipEpoch }),
    ...(body.handoff === undefined
      ? {}
      : { handoff: optionalAgentHandoffRequest(body.handoff) }),
    ...(expectedQueueDestination ? { expectedQueueDestination } : {}),
  };
}

function optionalResendOrdinals(
  value: unknown,
): { excludedResendOrdinals: number[] } | undefined {
  if (value === undefined || value === null) return undefined;
  if (!Array.isArray(value)) {
    throw new CommandRequestValidationError(
      "excludedResendOrdinals must be an array",
    );
  }
  const ordinals = [
    ...new Set(
      value.map((ordinal) => {
        if (!Number.isSafeInteger(ordinal) || Number(ordinal) < 1) {
          throw new CommandRequestValidationError(
            "excludedResendOrdinals must contain positive integers",
          );
        }
        return Number(ordinal);
      }),
    ),
  ].sort((left, right) => left - right);
  return ordinals.length > 0 ? { excludedResendOrdinals: ordinals } : undefined;
}

export function parseQueueEntryReplaceCommandRequest(
  value: unknown,
): QueueEntryReplaceCommandRequest {
  const body = requestRecord(value);
  rejectQuestionReply(body);
  if (
    !Number.isSafeInteger(body.expectedRevision) ||
    Number(body.expectedRevision) < 1
  ) {
    throw new CommandRequestValidationError(
      "expectedRevision must be a positive integer",
    );
  }
  return {
    clientRequestId: requiredCommandCorrelationId(body, "clientRequestId"),
    chatId: requiredChatId(body, "chatId"),
    entryId: requiredQueueEntryId(body, "entryId"),
    content: requiredStringContent(body, "content"),
    expectedRevision: Number(body.expectedRevision),
  };
}

export function parseQueueEntryDeleteCommandRequest(
  value: unknown,
): QueueEntryDeleteCommandRequest {
  const body = requestRecord(value);
  return {
    clientRequestId: requiredCommandCorrelationId(body, "clientRequestId"),
    chatId: requiredChatId(body, "chatId"),
    entryId: requiredQueueEntryId(body, "entryId"),
  };
}

export function parseQueueEntryMoveCommandRequest(
  value: unknown,
): QueueEntryMoveCommandRequest {
  const body = requestRecord(value);
  const entryId = requiredQueueEntryId(body, "entryId");
  const targetEntryId = requiredQueueEntryId(body, "targetEntryId");
  if (entryId === targetEntryId) {
    throw new CommandRequestValidationError(
      "entryId and targetEntryId must differ",
    );
  }
  if (body.placement !== "before" && body.placement !== "after") {
    throw new CommandRequestValidationError(
      "placement must be before or after",
    );
  }
  if (
    !Number.isSafeInteger(body.expectedReorderRevision) ||
    Number(body.expectedReorderRevision) < 0
  ) {
    throw new CommandRequestValidationError(
      "expectedReorderRevision must be a non-negative integer",
    );
  }
  if (
    !Number.isSafeInteger(body.expectedSourceRevision) ||
    Number(body.expectedSourceRevision) < 1 ||
    !Number.isSafeInteger(body.expectedTargetRevision) ||
    Number(body.expectedTargetRevision) < 1
  ) {
    throw new CommandRequestValidationError(
      "expected source and target revisions must be positive integers",
    );
  }
  return {
    clientRequestId: requiredCommandCorrelationId(body, "clientRequestId"),
    chatId: requiredChatId(body, "chatId"),
    entryId,
    targetEntryId,
    placement: body.placement,
    expectedReorderRevision: Number(body.expectedReorderRevision),
    expectedSourceRevision: Number(body.expectedSourceRevision),
    expectedTargetRevision: Number(body.expectedTargetRevision),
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

export function parseQueueEntrySteerCommandRequest(
  value: unknown,
): QueueEntrySteerCommandRequest {
  const body = requestRecord(value);
  rejectQuestionReply(body);
  if (
    !Number.isSafeInteger(body.expectedRevision) ||
    Number(body.expectedRevision) < 1
  ) {
    throw new CommandRequestValidationError(
      "expectedRevision must be a positive integer",
    );
  }
  if (
    !Number.isSafeInteger(body.expectedReorderRevision) ||
    Number(body.expectedReorderRevision) < 0
  ) {
    throw new CommandRequestValidationError(
      "expectedReorderRevision must be a non-negative integer",
    );
  }
  return {
    clientRequestId: requiredCommandCorrelationId(body, "clientRequestId"),
    chatId: requiredChatId(body, "chatId"),
    transcriptViewId: requiredString(body, "transcriptViewId"),
    entryId: requiredQueueEntryId(body, "entryId"),
    expectedRevision: Number(body.expectedRevision),
    expectedReorderRevision: Number(body.expectedReorderRevision),
  };
}

export function parseQueueMutationRequest(
  value: unknown,
): QueueMutationRequest {
  return { chatId: requiredChatId(requestRecord(value), "chatId") };
}

export function parseQueueResumeRequest(value: unknown): QueueResumeRequest {
  const body = requestRecord(value);
  return {
    chatId: requiredChatId(body, "chatId"),
    pauseId: requiredString(body, "pauseId"),
  };
}

export function parsePermissionDecisionCommandRequest(
  value: unknown,
): PermissionDecisionCommandRequest {
  const body = requestRecord(value);
  if (typeof body.allow !== "boolean")
    throw new CommandRequestValidationError("allow must be a boolean");
  if (typeof body.alwaysAllow !== "boolean")
    throw new CommandRequestValidationError("alwaysAllow must be a boolean");
  let response = optionalRecord(body.response, "response");
  if (response?.type === "ask-user-question-response") {
    const normalized = normalizeAskUserQuestionDecisionResponse(response);
    if (!normalized) {
      throw new CommandRequestValidationError(
        "response contains an invalid structured answer",
      );
    }
    response = normalized;
  }
  const control = parseChatTransientControlAction(body.control);
  if (!control) throw new CommandRequestValidationError("control is invalid");
  const chatId = requiredChatId(body, "chatId");
  const permissionOccurrenceId = requiredString(body, "permissionOccurrenceId");
  if (
    control.chatId !== chatId ||
    control.permissionOccurrenceId !== permissionOccurrenceId
  ) {
    throw new CommandRequestValidationError(
      "control does not match the permission request",
    );
  }
  return {
    clientRequestId: requiredCommandCorrelationId(body, "clientRequestId"),
    chatId,
    permissionOccurrenceId,
    allow: body.allow,
    alwaysAllow: body.alwaysAllow,
    control,
    ...(response === undefined ? {} : { response }),
  };
}

export function parseAgentStopCommandRequest(
  value: unknown,
): AgentStopCommandRequest {
  const body = requestRecord(value);
  const agentId = optionalString(body, "agentId");
  return {
    clientRequestId: requiredCommandCorrelationId(body, "clientRequestId"),
    chatId: requiredChatId(body, "chatId"),
    ...(agentId === undefined ? {} : { agentId }),
  };
}

export function parseAgentInterruptAndSendCommandRequest(
  value: unknown,
): AgentInterruptAndSendCommandRequest {
  return parseAgentStopCommandRequest(value);
}

export function parseCompactCommandRequest(
  value: unknown,
): CompactCommandRequest {
  const body = requestRecord(value);
  const instructions = optionalString(body, "instructions", false);
  return {
    clientRequestId: requiredCommandCorrelationId(body, "clientRequestId"),
    chatId: requiredChatId(body, "chatId"),
    ...(instructions === undefined ? {} : { instructions }),
  };
}

export function parseProjectPathPatchRequest(
  value: unknown,
): ProjectPathPatchRequest {
  const body = requestRecord(value);
  const expectedExecutorId = requiredString(body, "expectedExecutorId");
  if (!isExecutorId(expectedExecutorId))
    throw new CommandRequestValidationError("expectedExecutorId is invalid");
  return {
    ...permissionConfirmationFields(body),
    chatId: requiredChatId(body, "chatId"),
    projectPath: requiredContent(body, "projectPath"),
    expectedExecutorId,
    expectedAgentOwnershipEpoch: requiredString(
      body,
      "expectedAgentOwnershipEpoch",
    ),
    expectedProjectPath: requiredContent(body, "expectedProjectPath"),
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

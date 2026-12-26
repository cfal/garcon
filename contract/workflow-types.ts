import { parseChatId, type ChatId } from './chat-id.js';
import { isRecord } from './json.js';
import type { JsonObject, JsonValue } from './json.js';
import type { ChatSearchResponse } from './chat-search.js';
import type { ChatMessage } from './chat-types.js';
import type { TicketMutationReceipt } from './garcon-ticket-result.js';
import type { TicketActivity, TicketDetail, TicketPage, TicketSequencePage } from './tickets.js';
import { isThinkingMode, type PermissionMode, type ThinkingMode } from './chat-modes.js';
import type { ScriptLimit } from './script-permissions.js';

export const WORKFLOW_SEMANTICS = 'garcon-workflows/5 monty-1.7.0' as const;
export type WorkflowSemanticsVersion = typeof WORKFLOW_SEMANTICS;

export function isWorkflowSemanticsVersion(value: unknown): value is WorkflowSemanticsVersion {
  return value === WORKFLOW_SEMANTICS;
}

export function liveWorkflowChatId(value: unknown): ChatId | null {
  if (typeof value !== 'string' || !/^\d{16}$/.test(value)) return null;
  try {
    return parseChatId(value);
  } catch {
    return null;
  }
}

const ADDRESS_SUFFIX = /^sim\/[a-zA-Z0-9_~.%/:-]+:([1-9]\d{0,9})$/;
const MAX_SIMULATED_CHAT_ID_BYTES = 112;
const MAX_WORKFLOW_ATTEMPT = 0xffff_ffff;

function hasSimulatedAddress(value: unknown, prefix: string, maxLength: number): value is string {
  if (typeof value !== 'string' || value.length > maxLength || !value.startsWith(prefix)) return false;
  const suffix = value.slice(prefix.length);
  const match = ADDRESS_SUFFIX.exec(suffix);
  return match !== null && match[0] === suffix && Number(match[1]) <= MAX_WORKFLOW_ATTEMPT;
}

export function isSimulatedWorkflowChatId(value: unknown): value is string {
  return hasSimulatedAddress(value, 'sim:', MAX_SIMULATED_CHAT_ID_BYTES);
}

export function isSimulatedWorkflowTurnId(value: unknown): value is string {
  return hasSimulatedAddress(value, 'sim-turn:', MAX_SIMULATED_CHAT_ID_BYTES + 'sim-turn:'.length - 'sim:'.length);
}

export interface WorkflowBundle {
  runDefaults?: WorkflowRunDefaults;
  entry: string;
  files: Record<string, string>;
  semanticsVersion: WorkflowSemanticsVersion;
}

export interface WorkflowSourceRef {
  bundleDigest: string;
  relativeFile: string;
  line: number;
  range?: { start: number; end: number };
}

export interface WorkflowDiagnostic {
  severity: 'error' | 'warning';
  code: string;
  message: string;
  source?: WorkflowSourceRef;
}

export type WorkflowFieldType = 'text' | 'number' | 'boolean' | 'json' | 'model' | 'project' | { type: 'project'; allowNew: true };
export type WorkflowSchema = Record<string, WorkflowFieldType>;
export interface WorkflowChoice { id: string; fields: WorkflowSchema }
export type WorkflowActionKind = 'agent' | 'shell' | 'user_decision' | 'get_turn' | 'resume_agent';
export type WorkflowOperationKind = WorkflowActionKind | 'fork' | 'start-agent' | 'timer' | 'workspace';

export interface WorkflowSettings extends WorkflowRoute {
  inheritsModel?: boolean;
  inheritsProject?: boolean;
  dynamicModel?: boolean;
  dynamicProject?: boolean;
  providerRevision?: number;
  executorId?: string;
  projectPath?: string;
}

export interface WorkflowRunDefaults {
  permissionMode?: PermissionMode;
  scriptPermissions?: ScriptLimit;
  modelSpec?: WorkflowModelSpec;
  projectSpec?: WorkflowProjectSpec;
  inputDefaults?: JsonObject;
}

interface WorkflowRoute {
  agentId?: string;
  model?: string;
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  apiProviderId?: string;
  modelEndpointId?: string;
  scriptPermissions?: ScriptLimit;
}

export interface WorkflowAction {
  id: string;
  kind: WorkflowActionKind;
  prompt?: string;
  script?: string;
  settings: WorkflowSettings;
  choices: WorkflowChoice[];
  signals: Record<string, WorkflowSchema>;
  source?: WorkflowSourceRef;
}

export interface WorkflowProgram {
  name: string;
  inputs: WorkflowSchema;
  actions: WorkflowAction[];
}

export interface WorkflowValidateRequest { draftRevision: number; bundle: WorkflowBundle }
export interface WorkflowValidateResponse {
  draftRevision: number;
  bundleDigest: string;
  program?: WorkflowProgram;
  diagnostics: WorkflowDiagnostic[];
}

interface WorkflowWorkspaceChat {
  chatId: string;
  executorId: string;
  title: string;
  agentId: string;
  processingPhase?: 'running' | 'stopping' | 'reconnecting';
}

interface WorkflowWorkspacePage {
  offset: number;
  limit: number;
  total: number;
  hasMore: boolean;
  nextOffset?: number;
}

export type WorkflowWorkspaceResult = {
  kind: 'listChats';
  items: WorkflowWorkspaceChat[];
  page: WorkflowWorkspacePage;
} | { kind: 'captureCheckpoint'; chatId: string; checkpointId: string }
  | { kind: 'searchTranscripts'; page: ChatSearchResponse }
  | { kind: 'readChat'; window: {
      chatId: string;
      transcriptViewId: string;
      messages: { ordinal: number; message: ChatMessage }[];
      truncated: boolean;
    } }
  | { kind: 'stopAgent'; chatId: string; turnId?: string; outcome: WorkflowStopOutcome }
  | { kind: 'ticketRead'; reply:
      | { kind: 'list'; data: TicketPage }
      | { kind: 'read'; data: TicketDetail }
      | { kind: 'history'; data: TicketSequencePage<TicketActivity> } }
  | { kind: 'ticketWrite'; receipt: TicketMutationReceipt }
  | { kind: 'schedulePrompt'; chatId: string; outcome: WorkflowScheduleOutcome };

type WorkflowScheduleOutcome =
  | { status: 'scheduled'; receipt: {
      schedule_id: string; next_run_at: string; busy: 'skip';
    } }
  | { status: 'uncertain'; scheduleId: string };

type WorkflowStopOutcome = 'not-current' | 'already-idle' | 'interrupt-requested' | 'failed';

export type WorkflowObservation =
  | { receipt: { receipt: WorkflowTurnReceipt } }
  | { turn: { result: WorkflowTurnResult } }
  | { refused: { message: string } }
  | { agent: { text: string } }
  | { agentStarted: Record<string, never> }
  | { shell: { exitCode: number; output: string; complete: boolean } }
  | { decision: { choice: string; fields: JsonObject } }
  | { signal: { signalId: string; key: string; data: JsonObject } }
  | { close: { signalId: string } }
  | { timerFired: { dueAtMs: number } }
  | { workspace: { result: WorkflowWorkspaceResult } }
  | { failure: { message: string } }
  | { unknown: { message: string } }
  | { stopped: { message: string } };

export type WorkflowObservationKind = 'receipt' | 'turn' | 'refused' | 'agent' | 'agent-started' | 'shell' | 'decision' | 'signal' | 'close' | 'timer-fired' | 'workspace' | 'failure' | 'unknown' | 'stopped';

export interface WorkflowFixture {
  branchPath: string[];
  actionId: string;
  occurrence: number;
  observation: WorkflowObservation;
}

interface WorkflowLimits { maxOperations: number }
export const WORKFLOW_DEFAULT_MAX_OPERATIONS = 200;
export const WORKFLOW_MAX_BUNDLE_FILES = 64;
export const WORKFLOW_MAX_BUNDLE_PATH_BYTES = 512;
export const WORKFLOW_MAX_BUNDLE_BYTES = 1024 * 1024;
export interface WorkflowSimulateRequest extends WorkflowValidateRequest {
  inputs: JsonObject;
  scenario: WorkflowFixture[];
  limits: WorkflowLimits;
}

export type WorkflowCause =
  | { kind: 'entry' }
  | { kind: 'completion'; operationId: string }
  | { kind: 'choice'; operationId: string; choiceId: string }
  | { kind: 'signal'; operationId: string; occurrenceId: string; signalId: string; itemKey: string }
  | { kind: 'join'; groupId: string; memberRefs: string[] };

export type WorkflowOperationStatus =
  | 'pending' | 'running' | 'completed' | 'failed' | 'unknown' | 'stopped' | 'budget-limited';

export interface WorkflowTraceAttempt {
  number: number;
  status: WorkflowOperationStatus;
  chatId?: string;
  reason?: string;
  outstandingUnknown?: boolean;
  canRetry?: boolean;
  canAbandon?: boolean;
}

export interface WorkflowTraceOperation {
  answeredBy?: string;
  resolvedSettings?: WorkflowSettings;
  receipt?: WorkflowTurnReceipt;
  turn?: WorkflowTurnResult;
  id: string;
  kind: WorkflowOperationKind;
  branchPath: string[];
  actionId: string;
  occurrence: number;
  status: WorkflowOperationStatus;
  data: JsonObject;
  result?: JsonValue;
  attempts: WorkflowTraceAttempt[];
  causes: WorkflowCause[];
  forkFrom?: string;
  source?: WorkflowSourceRef;
}

export interface WorkflowPendingFixture {
  pendingBypass?: WorkflowSettings;
  prompt?: string;
  operationId: string;
  branchPath: string[];
  actionId: string;
  occurrence: number;
  kind: WorkflowOperationKind;
  choices: WorkflowChoice[];
  accepts: WorkflowObservationKind[];
}

export interface WorkflowSimulateResponse {
  kind: 'simulation';
  draftRevision: number;
  bundleDigest: string;
  scenarioDigest: string;
  status: 'awaiting-fixture' | 'completed' | 'failed' | 'unknown' | 'budget-limited' | 'invalid' | 'error' | 'cancelled' | 'stopped';
  pending: WorkflowPendingFixture[];
  trace: WorkflowTraceOperation[];
  diagnostics: WorkflowDiagnostic[];
  unusedFixtures: { index: number; reason: string }[];
  truncated: boolean;
  result?: JsonValue;
}

export interface WorkflowDefinition {
  savedByChatId?: string;
  definitionId: string;
  name: string;
  revision: number;
  bundleDigest: string;
}

export interface WorkflowDefinitionsResponse {
  definitions: WorkflowDefinition[];
  nextCursor?: string;
}
export interface WorkflowDefinitionResponse {
  definition: WorkflowDefinition;
  revisions: WorkflowDefinition[];
  nextCursor?: string;
}
export interface WorkflowPublishRequest {
  requestId: string;
  definitionId: string;
  expectedRevision?: number;
  name: string;
  bundle: WorkflowBundle;
}
export interface WorkflowBundleResponse { bundleDigest: string; bundle: WorkflowBundle }
export interface WorkflowLaunchSource { published: { definitionId: string; revision: number } }

function nonblank(value: unknown): value is string {
  return typeof value === 'string' && value.trim().length > 0;
}

export type WorkflowModelSpec = {
  kind: 'model';
  executorId: string;
  agentId: string;
  model: string;
  apiProviderId: string | null;
  modelEndpointId: string | null;
  thinkingMode: ThinkingMode | null;
};

export type WorkflowProjectSpec = { kind: 'project'; executorId: string; projectPath: string };

type WorkflowDelivery = 'started' | 'steered';
type WorkflowTurnStatus = 'running' | 'completed' | 'failed' | 'interrupted' | 'unknown';

type TurnIdentity = { chatId: string; turnId: string };
type ChatIdentity = TurnIdentity & { kind: 'chat'; delivery: WorkflowDelivery };
type ShellIdentity = TurnIdentity & { kind: 'shell'; delivery: 'started' };
type WorkflowChatReceipt = ChatIdentity & { receiptId: string };
type WorkflowShellReceipt = ShellIdentity & { receiptId: string };
type WorkflowTurnReceipt = WorkflowChatReceipt | WorkflowShellReceipt;
type TurnOutcome = { status: WorkflowTurnStatus; error: string | null };
export type WorkflowChatTurnResult = ChatIdentity & TurnOutcome & {
  text: string | null;
  checkpoint: string | null;
};
type WorkflowShellTurnResult = ShellIdentity & TurnOutcome & {
  exitCode: number | null;
  output: string | null;
  complete: boolean | null;
};
type WorkflowTurnResult = WorkflowChatTurnResult | WorkflowShellTurnResult;

function exactRecord(value: unknown, keys: string[]): value is Record<string, unknown> {
  return !!value && typeof value === 'object' && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
}

export function isWorkflowModelSpec(value: unknown): value is WorkflowModelSpec {
  return exactRecord(value, ['kind', 'executorId', 'agentId', 'model', 'apiProviderId', 'modelEndpointId', 'thinkingMode'])
    && value.kind === 'model' && nonblank(value.executorId) && nonblank(value.agentId) && nonblank(value.model)
    && (value.apiProviderId === null || nonblank(value.apiProviderId))
    && (value.modelEndpointId === null || (nonblank(value.modelEndpointId) && nonblank(value.apiProviderId)))
    && (value.thinkingMode === null || isThinkingMode(value.thinkingMode));
}

export function isWorkflowProjectSpec(value: unknown): value is WorkflowProjectSpec {
  return exactRecord(value, ['kind', 'executorId', 'projectPath'])
    && value.kind === 'project' && nonblank(value.executorId) && nonblank(value.projectPath);
}

const turnKeys = ['kind', 'chatId', 'turnId', 'delivery'];

function validTurnIdentity(value: Record<string, unknown>): boolean {
  return nonblank(value.chatId) && nonblank(value.turnId)
    && (value.kind === 'chat' || value.kind === 'shell')
    && (value.delivery === 'started' || (value.kind === 'chat' && value.delivery === 'steered'));
}

export function isWorkflowTurnReceipt(value: unknown): value is WorkflowTurnReceipt {
  return exactRecord(value, [...turnKeys, 'receiptId']) && nonblank(value.receiptId) && validTurnIdentity(value);
}

export function isWorkflowTurnResult(value: unknown): value is WorkflowTurnResult {
  const chat = !!value && typeof value === 'object' && 'kind' in value && value.kind === 'chat';
  const fields = chat ? ['text', 'checkpoint'] : ['exitCode', 'output', 'complete'];
  if (!exactRecord(value, [...turnKeys, 'status', 'error', ...fields]) || !validTurnIdentity(value)) return false;
  const { status, error, text, checkpoint, exitCode, output, complete } = value;
  if (status === 'running' || status === 'completed') {
    if (error !== null) return false;
  } else if ((status !== 'failed' && status !== 'interrupted' && status !== 'unknown') || !nonblank(error)) {
    return false;
  }
  if (value.kind === 'chat') {
    return status === 'completed'
      ? typeof text === 'string' && (checkpoint === null || nonblank(checkpoint))
      : text === null && checkpoint === null;
  }
  if (status === 'running') return exitCode === null && output === null && complete === null;
  if (status === 'completed') return exitCode === 0 && typeof output === 'string' && typeof complete === 'boolean';
  return (exitCode === null || (typeof exitCode === 'number' && Number.isInteger(exitCode)
    && exitCode >= -2147483648 && exitCode <= 2147483647))
    && (output === null || typeof output === 'string') && (complete === null || typeof complete === 'boolean');
}

export interface WorkflowTarget {
  permissionMode?: PermissionMode;
  scriptPermissions?: ScriptLimit;
  modelSpec?: WorkflowModelSpec;
  projectSpec?: WorkflowProjectSpec;
  executorId: string;
  projectPath: string;
  agentId: string;
}
export interface WorkflowBudget { maxLaunches?: number }
export interface WorkflowPreviewRequest {
  source: WorkflowLaunchSource;
  target: WorkflowTarget;
  inputs: JsonObject;
  budget: WorkflowBudget;
}
export interface WorkflowPreviewAction extends WorkflowSettings {
  actionId: string;
  kind: WorkflowActionKind;
  inherited: string[];
  script?: string;
  maxActivations: number;
  nativePointFork?: boolean;
}
export type WorkflowControllerCapability =
  | 'listChats' | 'captureCheckpoint' | 'searchTranscripts' | 'readChat'
  | 'resumeAgent' | 'stopAgent' | 'ticketRead' | 'ticketWrite' | 'schedulePrompt';

export interface WorkflowControllerActions {
  used?: WorkflowControllerCapability[];
  scope: 'workspace';
  capabilities: WorkflowControllerCapability[];
}

export interface WorkflowPreviewResponse {
  controllerActions: WorkflowControllerActions;
  previewDigest: string;
  bundleDigest: string;
  inputsDigest: string;
  semanticsVersion: WorkflowSemanticsVersion;
  actions: WorkflowPreviewAction[];
  requiresBypassConfirmation: boolean;
  budget: WorkflowBudget;
  diagnostics: WorkflowDiagnostic[];
}
export interface WorkflowStartRequest extends WorkflowPreviewRequest {
  requestId: string;
  previewDigest: string;
  confirmBypass: boolean;
}
export type WorkflowRunStatus =
  | 'running' | 'awaiting-decision' | 'needs-attention' | 'completed' | 'failed' | 'stopped' | 'abandoned';
export type WorkflowRunOrigin =
  | { kind: 'manual' }
  | { kind: 'chat'; chatId: string }
  | { kind: 'schedule'; scheduleId: string; slotUtc: string };
export type WorkflowRunOriginKind = WorkflowRunOrigin['kind'];

const WORKFLOW_RUN_STATUSES: Record<WorkflowRunStatus, true> = {
  running: true,
  'awaiting-decision': true,
  'needs-attention': true,
  completed: true,
  failed: true,
  stopped: true,
  abandoned: true,
};

export function isWorkflowRunStatus(value: unknown): value is WorkflowRunStatus {
  return typeof value === 'string' && Object.hasOwn(WORKFLOW_RUN_STATUSES, value);
}

const RUN_ORIGIN_KEYS: Record<WorkflowRunOriginKind, readonly string[]> = {
  manual: ['kind'],
  chat: ['kind', 'chatId'],
  schedule: ['kind', 'scheduleId', 'slotUtc'],
};

export function parseWorkflowRunOrigin(
  value: unknown,
  path: string,
  fail: (field: string) => never,
): WorkflowRunOrigin {
  const source = isRecord(value) ? value : fail(path);
  const kind = source.kind === 'manual' || source.kind === 'chat' || source.kind === 'schedule'
    ? source.kind
    : fail(`${path}.kind`);
  const unknown = Object.keys(source).find((key) => !RUN_ORIGIN_KEYS[kind].includes(key));
  if (unknown !== undefined) fail(`${path}.${unknown}`);
  if (kind === 'manual') return { kind };
  if (kind === 'chat') {
    try {
      return { kind, chatId: parseChatId(source.chatId) };
    } catch {
      return fail(`${path}.chatId`);
    }
  }
  const scheduleId = typeof source.scheduleId === 'string'
    ? source.scheduleId
    : fail(`${path}.scheduleId`);
  const slotUtc = typeof source.slotUtc === 'string'
    ? source.slotUtc
    : fail(`${path}.slotUtc`);
  return { kind, scheduleId, slotUtc };
}

export interface WorkflowPublishedIdentity {
  definitionId: string;
  revision: number;
}

export interface WorkflowRun {
  runId: string;
  name: string;
  status: WorkflowRunStatus;
  origin: WorkflowRunOrigin;
  published?: WorkflowPublishedIdentity;
  archived: boolean;
  bundleDigest: string;
  journalVersion: number;
  isUnsaved: boolean;
  createdAt: string;
  updatedAt: string;
}
export interface WorkflowRunResponse { run: WorkflowRun }
export interface WorkflowRunsResponse { runs: WorkflowRun[]; nextCursor?: string }
export interface SidebarAttemptLink {
  operationId: string;
  attempt: number;
  chatId: string;
  attemptCount: number;
  active?: boolean;
}
export interface WorkflowSidebarAttention {
  running: number;
  awaitingDecision: number;
  failed: number;
  unknown: number;
  budgetLimited: number;
}
export interface WorkflowSidebarRun {
  parentChatId?: string;
  projectPath: string;
  executorId: string;
  isArchived: boolean;
  isPinned: boolean;
  childChatIds: string[];
  ownedChatIds: string[];
  runId: string;
  name: string;
  status: WorkflowRunStatus;
  origin: WorkflowRunOrigin;
  definitionId?: string;
  updatedAt: string;
  journalVersion: number;
  attention: WorkflowSidebarAttention;
  hasUnresolvedAttempts: boolean;
  links: SidebarAttemptLink[];
  linksTruncated: boolean;
}
export interface WorkflowRunDetail extends WorkflowRunResponse {
  launchTarget: WorkflowTarget;
  launchBudget: WorkflowBudget;
  diagnostic?: WorkflowDiagnostic;
  inputs: JsonObject;
  budget: { launchesUsed: number; maxLaunches: number };
  outstanding: WorkflowRunOutstanding;
  trace: WorkflowTraceOperation[];
  pending: WorkflowPendingFixture[];
  pendingTruncated?: true;
  additions?: WorkflowRunAdditions;
  nextCursor?: string;
  result?: JsonValue;
}
export interface WorkflowRunOutstanding {
  claimedAttempts: number;
  unknownAttempts: number;
  canArchive: boolean;
  canAbandon: boolean;
}
export interface WorkflowRunAdditions {
  actionIds: string[];
  openSignals: Record<string, string[]>;
}
export interface WorkflowRunCommand { requestId: string; runId: string }
export interface WorkflowDeleteRunRequest extends WorkflowRunCommand {
  expectedChildChatIds: string[];
}
export interface WorkflowRenameRunRequest extends WorkflowRunCommand {
  name: string;
}
export const WORKFLOW_RUN_NAME_MAX_BYTES = 512;
const runNameEncoder = new TextEncoder();

function isWorkflowRunNameWithinLimit(name: string): boolean {
  return runNameEncoder.encode(name).byteLength <= WORKFLOW_RUN_NAME_MAX_BYTES;
}

export function normalizeWorkflowRunName(value: string): string | null {
  const name = value.trim();
  return name && isWorkflowRunNameWithinLimit(name) ? name : null;
}
export interface WorkflowDeleteDefinitionRequest {
  definitionId: string;
  expectedHead: number;
  requestId: string;
}
export interface WorkflowDecideRequest extends WorkflowRunCommand {
  approveBypass?: boolean;
  bypassSettings?: WorkflowSettings;
  operationId: string;
  choice: string;
  fields: JsonObject;
}
export interface WorkflowItemRequest extends WorkflowRunCommand {
  producerOperationId: string;
  signalId: string;
  key: string;
  data: JsonObject;
}
export interface WorkflowAddOperationRequest extends WorkflowRunCommand {
  causeOperationId: string;
  actionId: string;
  data: JsonObject;
}
export interface WorkflowRetryRequest extends WorkflowRunCommand {
  operationId: string;
  attempt: number;
}
export interface WorkflowAbandonRequest extends WorkflowRetryRequest {
  journalVersion: number;
  confirm: true;
}

export interface WorkflowBudgetPreviewRequest {
  runId: string;
  journalVersion: number;
  budget: WorkflowBudget;
}
export interface WorkflowExtendBudgetRequest extends WorkflowBudgetPreviewRequest {
  requestId: string;
  previewDigest: string;
  confirmBypass: boolean;
}

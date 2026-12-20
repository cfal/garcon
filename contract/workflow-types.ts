import type { JsonObject, JsonValue } from './json.js';
import type { ChatSearchResponse } from './chat-search.js';
import type { ChatMessage } from './chat-types.js';
import type { TicketMutationReceipt } from './garcon-ticket-result.js';
import type { TicketActivity, TicketDetail, TicketPage, TicketSequencePage } from './tickets.js';
import type { PermissionMode, ThinkingMode } from './chat-modes.js';
import type { ScriptPermissions } from './script-permissions.js';

export const WORKFLOW_SEMANTICS = 'garcon-workflows/3 monty-1.7.0' as const;
export type WorkflowSemanticsVersion = typeof WORKFLOW_SEMANTICS;

export function isWorkflowSemanticsVersion(value: unknown): value is WorkflowSemanticsVersion {
  return value === WORKFLOW_SEMANTICS;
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

export type WorkflowFieldType = 'text' | 'number' | 'boolean' | 'json';
export type WorkflowSchema = Record<string, WorkflowFieldType>;
export interface WorkflowChoice { id: string; fields: WorkflowSchema }
export type WorkflowActionKind = 'agent' | 'shell' | 'user_decision';
export type WorkflowOperationKind = WorkflowActionKind | 'fork' | 'start-agent' | 'timer' | 'workspace';

export interface WorkflowAgentAdmission {
  chatId: string;
  turnId: string;
}

export interface WorkflowSettings extends WorkflowRunDefaults {
  executorId?: string;
  projectPath?: string;
}

export interface WorkflowRunDefaults {
  agentId?: string;
  model?: string;
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  apiProviderId?: string;
  modelEndpointId?: string;
  scriptPermissions?: ScriptPermissions;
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

export interface WorkflowWorkspaceChat {
  chatId: string;
  executorId: string;
  title: string;
  agentId: string;
  processingPhase?: 'running' | 'stopping' | 'reconnecting';
}

export interface WorkflowWorkspacePage {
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
  | { kind: 'sendMessage'; recipients: WorkflowMessageReceipt[] }
  | { kind: 'resumeAgent'; chatId: string; turnId?: string; uncertain: boolean }
  | { kind: 'stopAgent'; chatId: string; turnId?: string; outcome: WorkflowStopOutcome }
  | { kind: 'ticketRead'; reply:
      | { kind: 'list'; data: TicketPage }
      | { kind: 'read'; data: TicketDetail }
      | { kind: 'history'; data: TicketSequencePage<TicketActivity> } }
  | { kind: 'ticketWrite'; receipt: TicketMutationReceipt }
  | { kind: 'schedulePrompt'; chatId: string; outcome: WorkflowScheduleOutcome };

export type WorkflowScheduleOutcome =
  | { status: 'scheduled'; receipt: {
      schedule_id: string; next_run_at: string; busy: 'skip';
    } }
  | { status: 'uncertain'; scheduleId: string };

export type WorkflowStopOutcome = 'not-current' | 'already-idle' | 'interrupt-requested' | 'failed';

export interface WorkflowMessageReceipt {
  chatId: string;
  status: 'delivered' | 'queued' | 'rejected' | 'unknown';
  reason?: string;
}

export type WorkflowObservation =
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

export type WorkflowObservationKind = 'agent' | 'agent-started' | 'shell' | 'decision' | 'signal' | 'close' | 'timer-fired' | 'workspace' | 'failure' | 'unknown' | 'stopped';

export interface WorkflowFixture {
  branchPath: string[];
  actionId: string;
  occurrence: number;
  observation: WorkflowObservation;
}

export interface WorkflowLimits { maxOperations: number }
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
}

export interface WorkflowTraceOperation {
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

export interface WorkflowTarget {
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
  | 'sendMessage' | 'resumeAgent' | 'stopAgent' | 'ticketRead' | 'ticketWrite' | 'schedulePrompt';

export interface WorkflowControllerActions {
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
  | { kind: 'schedule'; scheduleId: string; slotUtc: string };
export type WorkflowRunOriginKind = WorkflowRunOrigin['kind'];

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
  isDraftTest: boolean;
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
}
export interface WorkflowSidebarAttention {
  running: number;
  awaitingDecision: number;
  failed: number;
  unknown: number;
  budgetLimited: number;
}
export interface WorkflowSidebarRun {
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
export interface WorkflowSidebarResponse {
  orders: { pinned: string[]; normal: string[]; archived: string[] };
  revision: number;
  runs: WorkflowSidebarRun[];
  runIds?: string[];
  hasMoreTerminal: boolean;
}
export interface WorkflowRunDetail extends WorkflowRunResponse {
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
  deleteChildChats: boolean;
  expectedChildChatIds?: string[];
}
export interface WorkflowDeleteDefinitionRequest {
  definitionId: string;
  expectedHead: number;
  requestId: string;
}
export interface WorkflowDecideRequest extends WorkflowRunCommand {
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

import type { JsonObject, JsonValue } from './json.js';
import type { PermissionMode, ThinkingMode } from './chat-modes.js';

export interface WorkflowBundle {
  entry: string;
  files: Record<string, string>;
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
export type WorkflowOperationKind = WorkflowActionKind | 'fork';

export interface WorkflowSettings {
  executorId?: string;
  projectPath?: string;
  agentId?: string;
  model?: string;
  permissionMode?: PermissionMode;
  thinkingMode?: ThinkingMode;
  apiProviderId?: string;
  modelEndpointId?: string;
}

export interface WorkflowAction {
  id: string;
  kind: WorkflowActionKind;
  prompt?: string;
  script?: string;
  settings: WorkflowSettings;
  choices: WorkflowChoice[];
  forkSources: string[];
  signals: Record<string, WorkflowSchema>;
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

export type WorkflowObservation =
  | { agent: { text: string } }
  | { shell: { exitCode: number; output: string; complete: boolean } }
  | { decision: { choice: string; fields: JsonObject } }
  | { signal: { signalId: string; key: string; data: JsonObject } }
  | { close: { signalId: string } }
  | { failure: { message: string } }
  | { unknown: { message: string } };

export interface WorkflowFixture {
  branchPath: string[];
  actionId: string;
  occurrence: number;
  observation: WorkflowObservation;
}

export interface WorkflowLimits { maxOperations: number }
export const WORKFLOW_DEFAULT_MAX_OPERATIONS = 200;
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

export interface WorkflowTraceOperation {
  id: string;
  kind: WorkflowOperationKind;
  branchPath: string[];
  actionId: string;
  occurrence: number;
  status: WorkflowOperationStatus;
  data: JsonObject;
  result?: JsonValue;
  attempts: { number: number; status: WorkflowOperationStatus; chatId?: string }[];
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
}

export interface WorkflowSimulateResponse {
  kind: 'simulation';
  draftRevision: number;
  bundleDigest: string;
  scenarioDigest: string;
  status: 'awaiting-fixture' | 'completed' | 'failed' | 'unknown' | 'budget-limited' | 'invalid';
  pending: WorkflowPendingFixture[];
  trace: WorkflowTraceOperation[];
  diagnostics: WorkflowDiagnostic[];
  unusedFixtures: { index: number; reason: string }[];
  truncated: boolean;
  result?: JsonValue;
}

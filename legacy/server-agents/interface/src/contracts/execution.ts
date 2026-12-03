import type { PermissionMode, ThinkingMode } from '@garcon/contract/chat-modes';
import type { AgentEndpointSelection } from '@garcon/contract/agent-execution';
import type { AgentSettingsEnvelope } from '@garcon/contract/agent-integration';
import type { AgentChatReference, AgentNativeSessionRef } from './transcript.js';
import type { AgentProjectPathPreparation, ExecutorCallOptions } from './resources.js';

export interface AgentSessionConfiguration {
  readonly model: string;
  readonly permissionMode: PermissionMode;
  readonly thinkingMode: ThinkingMode;
  readonly settings: AgentSettingsEnvelope;
  readonly endpoint: AgentEndpointSelection | null;
}

export interface AgentProjectPathUpdateRequest {
  readonly chat: AgentChatReference;
  readonly nextProjectPath: string;
  readonly signal: AbortSignal;
}

export interface AgentProjectPathUpdatePreparation {
  // `undefined` preserves the binding, `null` clears it, and a ref replaces it.
  readonly nativeSession?: AgentNativeSessionRef | null;
  commit(): Promise<void>;
  rollback(): Promise<void>;
}

export interface AgentExecutionAdmission {
  readonly signal: AbortSignal;
  markStarted(): Promise<void>;
}

export interface AgentRunningSession {
  // Values are nonempty and unique within each runningSessions snapshot.
  readonly agentSessionId: string;
  // Provider-worded status for diagnostics surfaces only; never branch on it.
  readonly status: string | null;
  readonly startedAt: string | null;
}

export interface AgentConfigurationValidation {
  // Runs without a native session and must not mutate provider or persisted state.
  validate(configuration: AgentSessionConfiguration, options?: ExecutorCallOptions): Promise<void>;
}

export interface AgentSessionConfigurationUpdate extends AgentSessionConfiguration {
  // An explicit save also replaces a turn-local override when the saved value is unchanged.
  readonly permissionModeExplicit: boolean;
}

export interface AgentSessionConfigurationUpdates {
  apply(
    agentSessionId: string,
    configuration: AgentSessionConfigurationUpdate,
    previousConfiguration: AgentSessionConfiguration,
    options?: ExecutorCallOptions,
  ): Promise<void>;
}

export interface AgentProjectPathUpdates {
  prepare(request: Omit<AgentProjectPathUpdateRequest, 'signal'>, options?: ExecutorCallOptions): Promise<AgentPreparedProjectPathUpdate | null>;
  commit(preparation: AgentProjectPathPreparation, options?: ExecutorCallOptions): Promise<void>;
  rollback(preparation: AgentProjectPathPreparation, options?: ExecutorCallOptions): Promise<void>;
}

export interface AgentPreparedProjectPathUpdate {
  readonly preparation: AgentProjectPathPreparation;
  readonly nativeSession?: AgentNativeSessionRef | null;
}

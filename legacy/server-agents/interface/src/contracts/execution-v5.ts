import type { AsyncQuestionReply } from '@garcon/contract/async-user-questions';
import type { AgentAttachment } from '@garcon/contract/agent-execution';
import type { UserMessagePresentation } from '@garcon/contract/chat-types';
import type { AgentSettingsEnvelope } from '@garcon/contract/agent-integration';
import type { CarriedContext } from '@garcon/contract/transcript-seed';
import type { AgentRunningSession } from './execution.js';
import type { AgentProducerBinding, AgentResourceRef, ExecutorCallOptions } from './resources.js';
import type { AgentNativeSessionRef } from './transcript.js';
import type { PermissionMode, ThinkingMode } from '@garcon/contract/chat-modes';
import type { AgentEndpointSelection } from '@garcon/contract/agent-execution';

export type AgentExecutionHandle = AgentResourceRef<'execution'>;

export interface AgentExecutionContextV5 {
  readonly chatId: string;
  readonly projectPath: string;
  readonly model: string;
  readonly permissionMode: PermissionMode;
  readonly thinkingMode: ThinkingMode;
  readonly settings: AgentSettingsEnvelope;
  readonly endpoint: AgentEndpointSelection | null;
  readonly runId: string;
  readonly producerBinding: AgentProducerBinding;
  readonly submission?: {
    readonly clientMessageId: string | null;
    readonly timestamp: string;
    readonly presentation?: UserMessagePresentation;
    readonly questionReply?: AsyncQuestionReply;
  };
}

export interface AgentStartRequestV5 extends AgentExecutionContextV5 {
  readonly prompt: string;
  readonly attachments: readonly AgentAttachment[];
  readonly carriedContext: CarriedContext | null;
}

export interface AgentResumeRequestV5 extends AgentExecutionContextV5 {
  readonly agentSessionId: string;
  readonly nativeSession: AgentNativeSessionRef | null;
  readonly prompt: string;
  readonly attachments: readonly AgentAttachment[];
}

export interface AgentExecutionV5 {
  start(request: AgentStartRequestV5, options?: ExecutorCallOptions): Promise<AgentExecutionHandle>;
  resume(request: AgentResumeRequestV5, options?: ExecutorCallOptions): Promise<AgentExecutionHandle>;
  abort(handle: AgentExecutionHandle, options?: ExecutorCallOptions): Promise<boolean>;
  runningSessions(options?: ExecutorCallOptions): Promise<readonly AgentRunningSession[]>;
}

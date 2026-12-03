import type { AgentEndpointSelection } from '@garcon/contract/agent-execution';
import type { AgentSettingsEnvelope } from '@garcon/contract/agent-integration';
import type { PermissionMode, ThinkingMode } from '@garcon/contract/chat-modes';
import type { JsonObject } from '@garcon/contract/json';
import type { AgentEstablishedSession } from './producer.js';
import type { AgentChatReference } from './transcript.js';
import type { AgentInstanceCallOptions } from './resources.js';

export interface AgentNativeForkRequest {
  readonly chatId: string;
  readonly projectPath: string;
  readonly model: string;
  readonly permissionMode: PermissionMode;
  readonly thinkingMode: ThinkingMode;
  readonly settings: AgentSettingsEnvelope;
  readonly endpoint: AgentEndpointSelection | null;
  readonly signal: AbortSignal;
  readonly source: AgentChatReference;
  readonly providerMeta: JsonObject | null;
}

export type AgentNativeForkOutcome =
  | { readonly kind: 'materialized'; readonly session: AgentEstablishedSession }
  | { readonly kind: 'unmaterialized' };

export interface AgentNativeFork {
  fork(request: AgentNativeForkRequest, options?: AgentInstanceCallOptions): Promise<AgentNativeForkOutcome>;
  discard(session: AgentEstablishedSession, signal: AbortSignal, options?: AgentInstanceCallOptions): Promise<void>;
}

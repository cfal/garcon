import type { AsyncQuestionReply } from '@garcon/contract/async-user-questions';
import type {
  AgentAuthLoginCompleteResult,
  AgentAuthLoginLaunchResult,
  AgentAuthLoginStatus,
} from '@garcon/contract/agent-auth';
import type {
  AgentAuthStatus,
  AgentEndpointSelection,
} from '@garcon/contract/agent-execution';
import type {
  AgentSettingDescriptor,
  AgentSettingsEnvelope,
} from '@garcon/contract/agent-integration';
import type { AgentModelOption } from '@garcon/contract/agents';
import type { FileAttachmentMimeTypes } from '@garcon/contract/attachments';
import type { InputFormatByModel } from '@garcon/contract/input-format';
import type { ThinkingMode } from '@garcon/contract/chat-modes';
import type { JsonObject } from '@garcon/contract/json';
import type { SlashCommand } from '@garcon/contract/slash-commands';
import type {
  AgentExecutionHandle,
  AgentResumeRequestV5,
} from './execution-v5.js';
import type { AgentNativeSessionRef } from './transcript.js';
import type { AgentProducerBinding, AgentResourceRef, ExecutorCallOptions } from './resources.js';

// Executes the accepted source without conversational preparation.
export interface AgentLiteralExecution {
  readonly selectionLabel: string;
  readonly inputFormatByModel: InputFormatByModel;
}

export interface AgentReadiness {
  status(signal: AbortSignal): Promise<{
    readonly ready: boolean;
    readonly reason: string;
  }>;
}

export interface AgentCatalog {
  // Local catalog metadata is available without running model discovery.
  readonly generation?: { readonly priority: number; readonly model: string } | null;
  snapshot(request: {
    readonly strict: boolean;
    // A usable fallback can start a turn but cannot confirm that native discovery succeeded.
    readonly requireNativeDiscovery?: true;
    readonly signal: AbortSignal;
    readonly timeoutMs?: number;
    readonly dispatchDeadline?: number;
  }): Promise<{
    readonly models: readonly AgentModelOption[];
    readonly defaultModel: string;
    readonly requiresStrictModelDiscovery: boolean;
    readonly generation: { readonly priority: number; readonly model: string } | null;
  }>;
}

export interface AgentAttachments {
  // Non-image file types the agent accepts, or 'any' when it reads
  // attachments from disk with its own tools.
  readonly fileMimeTypes: FileAttachmentMimeTypes;
  // Largest text attachment the agent receives whole, or null when it reads
  // text attachments in full however large they are.
  readonly inlineTextMaxBytes: number | null;
}

export interface AgentSettings {
  describe(): readonly AgentSettingDescriptor[];
  defaults(): AgentSettingsEnvelope;
  parse(input: AgentSettingsEnvelope): AgentSettingsEnvelope;
  migrate(input: AgentSettingsEnvelope): Promise<AgentSettingsEnvelope>;
  // Preserves the semantic envelope without mutating current when patch is empty.
  applyPatch(current: AgentSettingsEnvelope, patch: JsonObject): AgentSettingsEnvelope;
}

export interface AgentEndpoints {
  validate(selection: AgentEndpointSelection, options?: ExecutorCallOptions): Promise<void>;
}

export interface AgentAuth {
  status(signal: AbortSignal): Promise<AgentAuthStatus>;
  launchLogin?(): Promise<AgentAuthLoginLaunchResult>;
  completeLogin?(sessionId: string, code: string): Promise<AgentAuthLoginCompleteResult>;
  loginStatus?(expectedSessionId?: string): Promise<AgentAuthLoginStatus>;
}

export interface AgentCommands {
  discover(projectPath: string, signal: AbortSignal): Promise<readonly SlashCommand[]>;
}

export interface AgentSteering {
  captureTarget(request: AgentSteerTargetRequest, options?: ExecutorCallOptions): Promise<AgentSteerTarget | null>;
  steer(request: AgentSteerRequest, options?: ExecutorCallOptions): Promise<AgentSteerResult>;
}

export type AgentSteerTarget = AgentResourceRef<'steer-target'>;

export interface AgentSteerTargetRequest {
  readonly chatId: string;
  readonly agentSessionId: string;
  readonly nativeSession: AgentNativeSessionRef | null;
  readonly producerBinding: AgentProducerBinding;
  readonly expectedRunId: string;
}

export interface AgentSteerRequest {
  readonly questionReply?: AsyncQuestionReply;
  readonly chatId: string;
  readonly projectPath: string;
  readonly agentSessionId: string;
  readonly nativeSession: AgentNativeSessionRef | null;
  readonly target: AgentSteerTarget | null;
  readonly input: string;
  readonly clientMessageId: string;
}

export type AgentSteerRejectionReason =
  | 'no-active-turn'
  | 'turn-changed'
  | 'turn-not-steerable'
  | 'invalid-input'
  | 'provider-rejected';

export type AgentSteerResult =
  | { readonly kind: 'accepted' }
  | {
      readonly kind: 'rejected';
      readonly reason: AgentSteerRejectionReason;
      readonly message: string;
    }
  | {
      readonly kind: 'failed';
      readonly outcome: 'not-sent' | 'unknown';
      readonly message: string;
    };

// Native, in-place context compaction. A provider that implements this rewrites
// its own session history and keeps everything the transcript does not capture:
// cached reads, plan state, MCP connections, session permission grants. Absent
// this facet the chat can still shed context through `/handoff`, which starts a
// fresh session from a projected transcript instead.
export interface AgentCompaction {
  compact(request: AgentResumeRequestV5, options?: ExecutorCallOptions): Promise<AgentExecutionHandle>;
}

export interface AgentLifecycle {
  start(): Promise<void>;
  stop(): Promise<void>;
  migrateOwnedStorage(): Promise<void>;
}

export interface AgentMigration {
  translateLegacyModel(request: {
    readonly scope: Extract<AgentLegacySettingsScope, {
      kind: 'chat' | 'scheduled-prompt' | 'recent-agent-setting' | 'handoff'
    }>;
    readonly model: string;
    readonly signal: AbortSignal;
  }): Promise<string>;
  translateLegacyNativeSession(request: {
    readonly chatId: string;
    readonly projectPath: string;
    readonly model: string;
    readonly agentSessionId: string | null;
    readonly legacyNativePath: string | null;
    readonly legacyValues: JsonObject;
    readonly signal: AbortSignal;
  }): Promise<AgentNativeSessionRef | null>;
  translateLegacySettings(request: {
    readonly scope: AgentLegacySettingsScope;
    readonly legacyValues: JsonObject;
    readonly signal: AbortSignal;
  }): Promise<AgentSettingsEnvelope | null>;
}

export type AgentLegacySettingsScope =
  | { readonly kind: 'chat'; readonly recordId: string; readonly selectedAgentId: string }
  | { readonly kind: 'scheduled-prompt'; readonly recordId: string; readonly selectedAgentId: string }
  | { readonly kind: 'recent-agent-setting'; readonly recordId: string; readonly selectedAgentId: string }
  | { readonly kind: 'handoff'; readonly recordId: string; readonly selectedAgentId: string }
  | { readonly kind: 'execution-defaults'; readonly recordId: 'global' | string; readonly selectedAgentId: string | null };

export interface AgentSingleQuery {
  run(request: AgentSingleQueryRequest): Promise<string>;
  // Declares that this one-shot executes tools with no permission gate. Callers
  // that feed it untrusted text, such as transcript compaction, must refuse the
  // integration outright: the prompt would otherwise be able to act on the
  // workspace. Absent means the one-shot is not known to bypass permissions, not
  // that it is guaranteed tool-free; expressing that guarantee needs a tool
  // policy on the request, which no provider carries yet.
  readonly runsToolsWithoutPermission?: true;
}

export interface AgentSingleQueryRequest {
  readonly prompt: string;
  readonly model: string;
  readonly thinkingMode: ThinkingMode;
  readonly timeoutMs?: number;
  readonly settings: AgentSettingsEnvelope;
  readonly endpoint: AgentEndpointSelection | null;
  readonly signal: AbortSignal;
}

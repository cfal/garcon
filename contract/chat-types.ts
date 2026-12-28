import { isRecord } from './json.js';
import { ToolResultMessage, isScriptToolId, type ScriptResultStatus } from './tool-result-message.js';
import { parseToolScheduleRequest, type ToolScheduleRequest } from './tool-schedule.js';
import { parseAsyncQuestionSet, type AsyncQuestionSet } from './async-user-questions.js';
import { normalizeAskUserQuestionDecisionResponse, type AskUserQuestionDecisionResponse } from './ask-user-question-response.js';
import {
  commandOutcomeText, isCommandOutputData,
  parseCommandOutcome, parseCommandOutputContext,
  type CommandOutcome, type CommandOutputContext,
} from './command-output.js';
import {
  asAllowedPrompts, asAskUserQuestions, asChatImages, asCodexSubagentInputItems,
  asOptionalBoolean, asOptionalChanges, asOptionalNumber, asOptionalString, asOptionalStringArray,
  asRecord, asStringArray, parseChatMessageMetadata, str,
  type AskUserQuestionPrompt, type ChatImage, type ChatMessageMetadata,
} from './chat-message-coercion.js';
import {
  asCursorPlanPhases, asCursorPlanTodos, coercePlanSteps, coerceTodoItems,
  type CursorPlanPhase, type CursorPlanTodo, type PlanStep, type TodoItem,
} from './chat-plan.js';
import {
  coerceDurableCliBodyDisclosure,
  coerceDurableCliPresentation,
  isCliRowFormat,
  type CliBodyDisclosure,
  type CliPresentation,
  type CliRowFormat,
} from './cli-presentation.js';
import {
  parseStoredUserMessagePresentation,
  type UserMessagePresentation,
} from './user-message-presentation.js';
import {
  parseTranscriptNoticeDetail,
  type TranscriptNoticeDetail,
} from './transcript-notice-details.js';
export { coerceTodoItems, type UserMessagePresentation };
export { parseGarconScriptResultContent, type ScriptResultContent } from './tool-result-message.js';
export { CHAT_STOP_OUTCOMES, isAbortAcknowledged, isStopSatisfied, type ChatStopOutcome } from './chat-stop.js';
export { ToolResultMessage };
export type { AskUserQuestionPrompt, ChatImage } from './chat-message-coercion.js';
export type { CursorPlanPhase, CursorPlanTodo, CursorPlanTodoStatus, PlanStep, TodoItem } from './chat-plan.js';

export const CHAT_PROCESSING_PHASES = ['running', 'stopping', 'reconnecting'] as const;
export type ChatProcessingPhase = typeof CHAT_PROCESSING_PHASES[number];

export interface ChatProcessingEntry {
  chatId: string;
  phase: ChatProcessingPhase;
}

export class UserMessage {
  readonly type = 'user-message' as const;
  constructor(
    public timestamp: string,
    public content: string,
    public images?: ChatImage[],
    public metadata?: ChatMessageMetadata,
    public presentation?: UserMessagePresentation,
  ) {}
}

export class AssistantMessage {
  readonly type = 'assistant-message' as const;
  constructor(public timestamp: string, public content: string, public questions?: AsyncQuestionSet) {}
}

export class AssistantProgressMessage {
  readonly type = 'assistant-progress' as const;
  constructor(public timestamp: string, public content: string) {}
}

export class CommandOutputMessage {
  readonly type = 'command-output' as const;
  constructor(
    public timestamp: string,
    public commandId: string,
    public channel: 'stdout' | 'stderr',
    public format: 'plain' | 'markdown',
    public content: string,
    public context: CommandOutputContext | null,
    public offset = 0,
  ) {}
}

export class CommandResultMessage {
  readonly type = 'command-result' as const;
  readonly content: string;
  constructor(public timestamp: string, public commandId: string, public result: CommandOutcome) {
    this.content = commandOutcomeText(result);
  }
}

export class ThinkingMessage {
  readonly type = 'thinking' as const;
  constructor(public timestamp: string, public content: string) {}
}

export class BashToolUseMessage {
  readonly type = 'bash-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public command: string,
    public description?: string,
  ) {}
}

export class ExecToolUseMessage {
  readonly type = 'exec-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public code: string,
    public language: string,
  ) {}
}

export type ScriptKind = 'ordinary' | 'signal';

export type ScriptSource =
  | { readonly code: string }
  | { readonly unavailable: 'rejected'; readonly code?: string }
  | { readonly unavailable: 'redacted' | 'unavailable' };

export class GarconScriptToolUseMessage {
  readonly type = 'garcon-script-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public source: ScriptSource,
    public kind: ScriptKind,
  ) {}
}

type ScriptUpdateKind = 'child' | 'watch';

export class GarconScriptUpdateMessage {
  readonly type = 'garcon-script-update' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public updateId: string,
    public kind: ScriptUpdateKind,
    public status: ScriptResultStatus,
    public count: number,
    public requestViewId: string,
    public requestOrdinal: number,
    public code?: string,
  ) {}
}

export class OpenCodeWaitToolUseMessage {
  readonly type = 'opencode-wait-tool-use' as const;

  constructor(public timestamp: string, public toolId: string) {}
}

export class OpenCodeCancelToolUseMessage {
  readonly type = 'opencode-cancel-tool-use' as const;

  constructor(public timestamp: string, public toolId: string, public ids: string[]) {}
}

export class WaitToolUseMessage {
  readonly type = 'wait-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public executionId: string,
    public yieldTimeMs?: number,
    public maxTokens?: number,
    public terminate?: boolean,
  ) {}
}

export class ReadToolUseMessage {
  readonly type = 'read-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public filePath: string,
    public offset?: number,
    public limit?: number,
    public endLine?: number,
  ) {}
}

export class ListToolUseMessage {
  readonly type = 'list-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public path?: string,
  ) {}
}

export class EditToolUseMessage {
  readonly type = 'edit-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public filePath?: string,
    public oldString?: string,
    public newString?: string,
    public changes?: Array<{ path?: string; kind?: string }>,
  ) {}
}

export class WriteToolUseMessage {
  readonly type = 'write-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public filePath: string,
    public content?: string,
  ) {}
}

export class ApplyPatchToolUseMessage {
  readonly type = 'apply-patch-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public filePath?: string,
    public oldString?: string,
    public newString?: string,
    public patch?: string,
  ) {}
}

export class GrepToolUseMessage {
  readonly type = 'grep-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public pattern?: string,
    public path?: string,
  ) {}
}

export class GlobToolUseMessage {
  readonly type = 'glob-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public pattern?: string,
    public path?: string,
  ) {}
}

export class WebSearchToolUseMessage {
  readonly type = 'web-search-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public query: string,
  ) {}
}

export class WebFetchToolUseMessage {
  readonly type = 'web-fetch-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public url: string,
    public prompt?: string,
  ) {}
}

export class TodoWriteToolUseMessage {
  readonly type = 'todo-write-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public todos?: TodoItem[],
  ) {}
}

export class TodoReadToolUseMessage {
  readonly type = 'todo-read-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
  ) {}
}

type BackgroundTaskAction = 'list' | 'status' | 'stop' | 'send_input';

export class BackgroundTaskToolUseMessage {
  readonly type = 'background-task-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public action: BackgroundTaskAction,
    public taskId?: string,
    public input?: string,
  ) {}

  static fromFields(timestamp: string, toolId: string, action: unknown, taskId?: unknown, input?: unknown) {
    if (action !== 'list' && action !== 'status' && action !== 'stop' && action !== 'send_input') return null;
    if (taskId !== undefined && typeof taskId !== 'string') return null;
    if (input !== undefined && typeof input !== 'string') return null;
    if (action !== 'list' && !taskId) return null;
    if (action === 'send_input' && input === undefined) return null;
    return new BackgroundTaskToolUseMessage(timestamp, toolId, action, taskId, input);
  }
}

export class AgentMessageToolUseMessage {
  readonly type = 'agent-message-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public recipient: string,
    public message: string,
  ) {}

  static fromFields(timestamp: string, toolId: string, recipient: unknown, message: unknown) {
    if (typeof recipient !== 'string' || !recipient || typeof message !== 'string') return null;
    return new AgentMessageToolUseMessage(timestamp, toolId, recipient, message);
  }
}

export class TaskToolUseMessage {
  readonly type = 'task-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public subagentType?: string,
    public description?: string,
    public prompt?: string,
    public model?: string,
    public resume?: string,
  ) {}
}

const CODEX_SUBAGENT_ACTIONS = [
  'spawn_agent',
  'send_input',
  'send_message',
  'followup_task',
  'wait_agent',
  'interrupt_agent',
  'list_agents',
  'close_agent',
  'resume_agent',
  'agent_status',
] as const;

export type CodexSubagentAction = (typeof CODEX_SUBAGENT_ACTIONS)[number];

export interface CodexSubagentInputItem {
  type?: string;
  text?: string;
  imageUrl?: string;
  path?: string;
  name?: string;
}

const CODEX_SUBAGENT_STATUSES = [
  'pendingInit',
  'running',
  'interrupted',
  'completed',
  'errored',
  'shutdown',
  'notFound',
] as const;

type CodexSubagentStatus = (typeof CODEX_SUBAGENT_STATUSES)[number];

const CODEX_SUBAGENT_LIFECYCLE_SOURCES = ['structured', 'legacy'] as const;

type CodexSubagentLifecycleSource = (typeof CODEX_SUBAGENT_LIFECYCLE_SOURCES)[number];

export function codexSubagentSourceFingerprint(content: string): string {
  let first = 0x811c9dc5;
  let second = 0x9e3779b9;
  for (let index = 0; index < content.length; index += 1) {
    const code = content.charCodeAt(index);
    first = Math.imul(first ^ code, 0x01000193);
    second = Math.imul(second ^ code, 0x85ebca6b);
  }
  return `codex-subagent:${content.length}:${(first >>> 0).toString(16).padStart(8, '0')}${(second >>> 0).toString(16).padStart(8, '0')}`;
}

export interface CodexSubagentState {
  status: CodexSubagentStatus;
  message?: string;
}

export interface CodexSubagentDetails {
  target?: string;
  threadId?: string;
  targets?: string[];
  message?: string;
  taskName?: string;
  agentType?: string;
  model?: string;
  reasoningEffort?: string;
  serviceTier?: string;
  forkContext?: boolean;
  forkTurns?: string;
  timeoutMs?: number;
  pathPrefix?: string;
  interrupt?: boolean;
  items?: CodexSubagentInputItem[];
  agentStates?: Record<string, CodexSubagentState>;
  lifecycleSource?: CodexSubagentLifecycleSource;
  sourceFingerprint?: string;
}

export class CodexSubagentToolUseMessage {
  readonly type = 'codex-subagent-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public action: CodexSubagentAction,
    public details: CodexSubagentDetails = {},
  ) {}
}

export class WriteStdinToolUseMessage {
  readonly type = 'write-stdin-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public input: Record<string, unknown>,
  ) {}
}

export class ScheduleToolUseMessage {
  readonly type = 'schedule-tool-use' as const;
  constructor(public timestamp: string, public toolId: string, public request: ToolScheduleRequest, public nativeName?: string) {}

  static fromRequest(timestamp: string, toolId: string, value: unknown, nativeName?: string) {
    const request = parseToolScheduleRequest(value);
    return request ? new ScheduleToolUseMessage(timestamp, toolId, request, nativeName) : null;
  }
}

export class UpdatePlanToolUseMessage {
  readonly type = 'update-plan-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public todos?: PlanStep[],
  ) {}
}

export class EnterPlanModeToolUseMessage {
  readonly type = 'enter-plan-mode-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
  ) {}
}

export class AntigravityEnterPlanModeToolUseMessage {
  readonly type = 'antigravity-enter-plan-mode-tool-use' as const;
  constructor(public timestamp: string, public toolId: string, public reason: string) {}
}

export class AntigravityExitPlanModeToolUseMessage {
  readonly type = 'antigravity-exit-plan-mode-tool-use' as const;
  constructor(public timestamp: string, public toolId: string, public plan: string) {}
}

export class ExitPlanModeToolUseMessage {
  readonly type = 'exit-plan-mode-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public plan: string,
    public allowedPrompts?: Array<{ tool: string; prompt: string }>,
  ) {}
}

export class AskUserQuestionToolUseMessage {
  readonly type = 'ask-user-question-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public title: string | undefined,
    public questions: AskUserQuestionPrompt[],
  ) {}
}

export class CursorCreatePlanToolUseMessage {
  readonly type = 'cursor-create-plan-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public plan: string,
    public name?: string,
    public overview?: string,
    public todos?: CursorPlanTodo[],
    public isProject?: boolean,
    public phases?: CursorPlanPhase[],
  ) {}
}

export class AmpFinderToolUseMessage {
  readonly type = 'amp-finder-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public query?: string,
  ) {}
}

export class AmpOracleToolUseMessage {
  readonly type = 'amp-oracle-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public task?: string,
    public context?: string,
    public files?: string[],
  ) {}
}

export class AmpLibrarianToolUseMessage {
  readonly type = 'amp-librarian-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public query?: string,
    public context?: string,
  ) {}
}

export class AmpSkillToolUseMessage {
  readonly type = 'amp-skill-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public name?: string,
  ) {}
}

export class AmpMermaidToolUseMessage {
  readonly type = 'amp-mermaid-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
  ) {}
}

export class AmpHandoffToolUseMessage {
  readonly type = 'amp-handoff-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public goal?: string,
  ) {}
}

export class AmpLookAtToolUseMessage {
  readonly type = 'amp-look-at-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public path?: string,
    public objective?: string,
  ) {}
}

export class AmpFindThreadToolUseMessage {
  readonly type = 'amp-find-thread-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public query?: string,
  ) {}
}

export class AmpReadThreadToolUseMessage {
  readonly type = 'amp-read-thread-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public threadId?: string,
    public goal?: string,
  ) {}
}

export class AmpTaskListToolUseMessage {
  readonly type = 'amp-task-list-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public action?: string,
    public taskId?: string,
    public title?: string,
    public status?: string,
  ) {}
}

export class ClaudeToolSearchToolUseMessage {
  readonly type = 'claude-tool-search-tool-use' as const;
  constructor(
    public timestamp: string,
    public toolId: string,
    public query: string,
    public maxResults?: number,
  ) {}
}

export class ClaudeMonitorToolUseMessage {
  readonly type = 'claude-monitor-tool-use' as const;
  constructor(
    public timestamp: string,
    public toolId: string,
    public description: string,
    public timeoutMs?: number,
    public command?: string,
    public webSocketUrl?: string,
    public webSocketProtocols?: string[],
    public persistent?: boolean,
    public allowedDomains?: string[],
  ) {}
}

export class PiToolSearchToolUseMessage {
  readonly type = 'pi-tool-search-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public query: string,
    public limit?: number,
  ) {}
}

const FX_SHELL_ACTIONS = ['interact', 'stop'] as const;
type FxShellAction = (typeof FX_SHELL_ACTIONS)[number];

export class FxShellToolUseMessage {
  readonly type = 'fx-shell-tool-use' as const;
  constructor(
    public timestamp: string,
    public toolId: string,
    public action: FxShellAction,
    public sessionId: string,
    public chars?: string,
    public yieldTimeMs?: number,
    public force?: boolean,
  ) {}
}

const FX_MONITOR_ACTIONS = ['start', 'list', 'stop'] as const;
type FxMonitorAction = (typeof FX_MONITOR_ACTIONS)[number];

export class FxMonitorToolUseMessage {
  readonly type = 'fx-monitor-tool-use' as const;
  constructor(
    public timestamp: string,
    public toolId: string,
    public action: FxMonitorAction,
    public command?: string,
    public label?: string,
    public id?: string,
  ) {}
}

const FX_SUBAGENT_ACTIONS = ['message', 'wait', 'status', 'stop', 'close', 'approve', 'deny'] as const;
type FxSubagentAction = (typeof FX_SUBAGENT_ACTIONS)[number];

export class FxSubagentToolUseMessage {
  readonly type = 'fx-subagent-tool-use' as const;
  constructor(
    public timestamp: string,
    public toolId: string,
    public action: FxSubagentAction,
    public agent?: string,
    public agents?: string[],
    public message?: string,
    public instructions?: string,
    public report?: string,
    public model?: string,
    public effort?: string,
    public profile?: string,
  ) {}
}

export class FxVisionToolUseMessage {
  readonly type = 'fx-vision-tool-use' as const;
  constructor(
    public timestamp: string,
    public toolId: string,
    public focus: string,
    public imageIds?: number[],
    public paths?: string[],
  ) {}

  toJSON() {
    return {
      timestamp: this.timestamp,
      toolId: this.toolId,
      ...(this.imageIds !== undefined ? { imageIds: this.imageIds } : {}),
      ...(this.paths !== undefined ? { paths: this.paths } : {}),
      focus: this.focus,
      type: this.type,
    };
  }
}

export class FxInstallSkillToolUseMessage {
  readonly type = 'fx-install-skill-tool-use' as const;
  constructor(
    public timestamp: string,
    public toolId: string,
    public source: string,
    public skill?: string,
  ) {}
}

export class ExternalToolUseMessage {
  readonly type = 'external-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public name: string,
    public input: Record<string, unknown>,
    public namespace?: string | null,
  ) {}
}

export class McpToolUseMessage {
  readonly type = 'mcp-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public server: string,
    public tool: string,
    public input: Record<string, unknown>,
  ) {}
}

export class RequestPermissionsToolUseMessage {
  readonly type = 'request-permissions-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public permissions: Record<string, unknown>,
    public reason?: string,
  ) {}
}

export class UnknownToolUseMessage {
  readonly type = 'unknown-tool-use' as const;

  constructor(
    public timestamp: string,
    public toolId: string,
    public rawName: string,
    public input: Record<string, unknown>,
  ) {}
}

export class ErrorMessage {
  readonly type = 'error' as const;
  constructor(public timestamp: string, public content: string) {}
}

export class TranscriptNoticeMessage {
  readonly type = 'transcript-notice' as const;
  constructor(
    public timestamp: string,
    public content: string,
    public detail?: TranscriptNoticeDetail,
    public title?: string,
  ) {}
}

export class CliRowMessage {
  readonly type = 'cli-row' as const;
  constructor(
    public timestamp: string,
    public content: string,
    public presentation: CliPresentation,
    public format: CliRowFormat,
    public title?: string,
    public disclosure: CliBodyDisclosure = 'expanded',
  ) {}
}

export class PermissionRequestMessage {
  readonly type = 'permission-request' as const;
  constructor(
    public timestamp: string,
    public permissionOccurrenceId: string,
    public requestedTool: ToolUseChatMessage,
    public reason?: string,
  ) {}
}

export class PermissionResolvedMessage {
  readonly type = 'permission-resolved' as const;
  constructor(
    public timestamp: string,
    public permissionOccurrenceId: string,
    public allowed: boolean,
    public questionResponse?: AskUserQuestionDecisionResponse,
  ) {}
}

export class PermissionCancelledMessage {
  readonly type = 'permission-cancelled' as const;
  constructor(
    public timestamp: string,
    public permissionOccurrenceId: string,
    public reason?: 'cancelled' | 'session-complete' | 'aborted',
  ) {}
}

export class PermissionExpiredMessage {
  readonly type = 'permission-expired' as const;
  constructor(
    public timestamp: string,
    public permissionOccurrenceId: string,
  ) {}
}

type CompactionTrigger = 'manual' | 'auto';

export class CompactionMessage {
  readonly type = 'compaction' as const;
  constructor(
    public timestamp: string,
    public trigger: CompactionTrigger,
    public summary: string,
    public preTokens?: number,
    public postTokens?: number,
  ) {}
}

export class AgentSwitchMessage {
  readonly type = 'agent-switch' as const;
  constructor(
    public timestamp: string,
    public fromAgentId: string,
    public toAgentId: string,
    public fromModel?: string,
    public toModel?: string,
    public fromExecutorId?: string,
    public toExecutorId?: string,
  ) {}
}

export type ToolUseChatMessage =
  | GarconScriptToolUseMessage
  | PiToolSearchToolUseMessage
  | ClaudeToolSearchToolUseMessage
  | ClaudeMonitorToolUseMessage
  | BashToolUseMessage
  | ExecToolUseMessage
  | OpenCodeWaitToolUseMessage
  | OpenCodeCancelToolUseMessage
  | WaitToolUseMessage
  | ReadToolUseMessage
  | ListToolUseMessage
  | EditToolUseMessage
  | WriteToolUseMessage
  | ApplyPatchToolUseMessage
  | GrepToolUseMessage
  | GlobToolUseMessage
  | WebSearchToolUseMessage
  | WebFetchToolUseMessage
  | TodoWriteToolUseMessage
  | TodoReadToolUseMessage
  | TaskToolUseMessage
  | BackgroundTaskToolUseMessage
  | AgentMessageToolUseMessage
  | CodexSubagentToolUseMessage
  | UpdatePlanToolUseMessage
  | WriteStdinToolUseMessage
  | EnterPlanModeToolUseMessage
  | ScheduleToolUseMessage
  | AntigravityEnterPlanModeToolUseMessage
  | AntigravityExitPlanModeToolUseMessage
  | ExitPlanModeToolUseMessage
  | AskUserQuestionToolUseMessage
  | CursorCreatePlanToolUseMessage
  | AmpFinderToolUseMessage
  | AmpOracleToolUseMessage
  | AmpLibrarianToolUseMessage
  | AmpSkillToolUseMessage
  | AmpMermaidToolUseMessage
  | AmpHandoffToolUseMessage
  | AmpLookAtToolUseMessage
  | AmpFindThreadToolUseMessage
  | AmpReadThreadToolUseMessage
  | AmpTaskListToolUseMessage
  | FxShellToolUseMessage
  | FxMonitorToolUseMessage
  | FxSubagentToolUseMessage
  | FxVisionToolUseMessage
  | FxInstallSkillToolUseMessage
  | ExternalToolUseMessage
  | McpToolUseMessage
  | RequestPermissionsToolUseMessage
  | UnknownToolUseMessage;

export type ChatMessage =
  | UserMessage
  | AssistantMessage
  | AssistantProgressMessage
  | CommandOutputMessage
  | CommandResultMessage
  | ThinkingMessage
  | ToolUseChatMessage
  | ToolResultMessage
  | ErrorMessage
  | TranscriptNoticeMessage
  | CliRowMessage
  | PermissionRequestMessage
  | PermissionResolvedMessage
  | PermissionCancelledMessage
  | PermissionExpiredMessage
  | CompactionMessage
  | AgentSwitchMessage
  | GarconScriptUpdateMessage;

const CODEX_SUBAGENT_ACTION_SET = new Set<string>(CODEX_SUBAGENT_ACTIONS);
const CODEX_SUBAGENT_STATUS_SET = new Set<string>(CODEX_SUBAGENT_STATUSES);
function asFxAction<T extends string>(value: unknown, actions: readonly T[]): T | undefined {
  return actions.find(action => action === value);
}

function asOptionalNumbers(value: unknown): number[] | undefined {
  if (!Array.isArray(value)) return undefined;
  return value.map(asOptionalNumber).filter((item): item is number => item !== undefined);
}

function asCodexSubagentAction(v: unknown): CodexSubagentAction | undefined {
  return typeof v === 'string' && CODEX_SUBAGENT_ACTION_SET.has(v)
    ? v as CodexSubagentAction
    : undefined;
}

function asCodexSubagentStates(v: unknown): Record<string, CodexSubagentState> | undefined {
  if (!v || typeof v !== 'object' || Array.isArray(v)) return undefined;
  const raw = asRecord(v);
  const states: Record<string, CodexSubagentState> = {};
  for (const [agentId, value] of Object.entries(raw)) {
    const candidate = asRecord(value);
    if (typeof candidate.status !== 'string' || !CODEX_SUBAGENT_STATUS_SET.has(candidate.status)) continue;
    states[agentId] = {
      status: candidate.status as CodexSubagentStatus,
      ...(typeof candidate.message === 'string' ? { message: candidate.message } : {}),
    };
  }
  return Object.keys(states).length > 0 || Object.keys(raw).length === 0 ? states : undefined;
}

function asCodexSubagentDetails(v: unknown): CodexSubagentDetails {
  const raw = asRecord(v);
  const details: CodexSubagentDetails = {};
  if (typeof raw.target === 'string') details.target = raw.target;
  if (typeof raw.threadId === 'string') details.threadId = raw.threadId;
  const targets = asStringArray(raw.targets);
  if (targets !== undefined) details.targets = targets;
  if (typeof raw.message === 'string') details.message = raw.message;
  if (typeof raw.taskName === 'string') details.taskName = raw.taskName;
  if (typeof raw.agentType === 'string') details.agentType = raw.agentType;
  if (typeof raw.model === 'string') details.model = raw.model;
  if (typeof raw.reasoningEffort === 'string') details.reasoningEffort = raw.reasoningEffort;
  if (typeof raw.serviceTier === 'string') details.serviceTier = raw.serviceTier;
  if (typeof raw.forkContext === 'boolean') details.forkContext = raw.forkContext;
  if (typeof raw.forkTurns === 'string') details.forkTurns = raw.forkTurns;
  const timeoutMs = asOptionalNumber(raw.timeoutMs);
  if (timeoutMs !== undefined) details.timeoutMs = timeoutMs;
  if (typeof raw.pathPrefix === 'string') details.pathPrefix = raw.pathPrefix;
  if (typeof raw.interrupt === 'boolean') details.interrupt = raw.interrupt;
  const items = asCodexSubagentInputItems(raw.items);
  if (items !== undefined) details.items = items;
  const agentStates = asCodexSubagentStates(raw.agentStates);
  if (agentStates !== undefined) details.agentStates = agentStates;
  if (raw.lifecycleSource === 'structured' || raw.lifecycleSource === 'legacy') {
    details.lifecycleSource = raw.lifecycleSource;
  }
  if (typeof raw.sourceFingerprint === 'string') details.sourceFingerprint = raw.sourceFingerprint;
  return details;
}

const SCRIPT_FRAME_ERROR_CODES = new Set<string>([
  'INVALID_SCRIPT_FRAME', 'MIXED_SCRIPT_COMMANDS', 'SCRIPT_TOO_LARGE',
]);
const SCRIPT_TOKEN = /^[!-~]{1,128}$/;
const REQUEST_VIEW_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;
const scriptTextEncoder = new TextEncoder();

function parseScriptSource(value: unknown): ScriptSource | null {
  if (!isRecord(value)) return null;
  const keys = Object.keys(value);
  if (keys.length === 1 && keys[0] === 'code') {
    if (typeof value.code !== 'string' || scriptTextEncoder.encode(value.code).length > 65536) return null;
    return { code: value.code };
  }
  if (!keys.includes('unavailable') || !keys.every((key) => key === 'unavailable' || key === 'code')) return null;
  if (value.unavailable === 'rejected') {
    if (!Object.hasOwn(value, 'code')) return { unavailable: 'rejected' };
    if (typeof value.code !== 'string' || !SCRIPT_FRAME_ERROR_CODES.has(value.code)) return null;
    return { unavailable: 'rejected', code: value.code };
  }
  if (value.unavailable === 'redacted' && keys.length === 1) return { unavailable: 'redacted' };
  if (value.unavailable === 'unavailable' && keys.length === 1) return { unavailable: 'unavailable' };
  return null;
}

function parseGarconScriptUpdate(data: Record<string, unknown>): GarconScriptUpdateMessage | null {
  const fields = new Set([
    'type', 'timestamp', 'toolId', 'updateId', 'kind', 'status', 'count', 'code',
    'requestViewId', 'requestOrdinal',
  ]);
  if (!Object.keys(data).every((key) => fields.has(key))) return null;
  if (typeof data.timestamp !== 'string' || !isScriptToolId(data.toolId)) return null;
  if (typeof data.updateId !== 'string' || !SCRIPT_TOKEN.test(data.updateId)) return null;
  if (data.kind !== 'child' && data.kind !== 'watch') return null;
  if (data.status !== 'ok' && data.status !== 'error' && data.status !== 'unknown') return null;
  if (typeof data.count !== 'number' || !Number.isInteger(data.count) || data.count < 0 || data.count > 0xffffffff) return null;
  let code: string | undefined;
  if (Object.hasOwn(data, 'code')) {
    if (typeof data.code !== 'string' || !SCRIPT_TOKEN.test(data.code)) return null;
    code = data.code;
  }
  if (data.status === 'ok' && code !== undefined) return null;
  if (typeof data.requestViewId !== 'string' || !REQUEST_VIEW_ID.test(data.requestViewId)) return null;
  if (typeof data.requestOrdinal !== 'number' || !Number.isSafeInteger(data.requestOrdinal) || data.requestOrdinal < 1) return null;
  return new GarconScriptUpdateMessage(
    data.timestamp, data.toolId, data.updateId, data.kind, data.status, data.count,
    data.requestViewId, data.requestOrdinal, code,
  );
}

type ToolUseMessageType = ToolUseChatMessage['type'];
type ToolUseMessageParser = (data: Record<string, unknown>) => ToolUseChatMessage | null;

const TOOL_USE_MESSAGE_PARSERS = {
  'garcon-script-tool-use': (data) => {
    if (typeof data.timestamp !== 'string' || !isScriptToolId(data.toolId)) return null;
    const source = parseScriptSource(data.source);
    if (!source || (data.kind !== 'ordinary' && data.kind !== 'signal')) return null;
    return new GarconScriptToolUseMessage(data.timestamp, data.toolId, source, data.kind);
  },

  'bash-tool-use': (data) => {
    const command = asOptionalString(data.command);
    if (command === undefined) return null;
    return new BashToolUseMessage(
      str(data.timestamp), str(data.toolId),
      command, asOptionalString(data.description));
  },

  'exec-tool-use': (data) => {
    const code = asOptionalString(data.code);
    const language = asOptionalString(data.language);
    if (code === undefined || language === undefined) return null;
    return new ExecToolUseMessage(
      str(data.timestamp), str(data.toolId),
      code, language);
  },

  'opencode-wait-tool-use': (data) => new OpenCodeWaitToolUseMessage(
    str(data.timestamp), str(data.toolId)),
  'opencode-cancel-tool-use': (data) => {
    const ids = asStringArray(data.ids);
    if (!ids || !Array.isArray(data.ids) || ids.length !== data.ids.length) return null;
    return new OpenCodeCancelToolUseMessage(str(data.timestamp), str(data.toolId), ids);
  },
  'wait-tool-use': (data) => {
    const executionId = asOptionalString(data.executionId);
    if (executionId === undefined) return null;
    return new WaitToolUseMessage(
      str(data.timestamp), str(data.toolId), executionId,
      asOptionalNumber(data.yieldTimeMs),
      asOptionalNumber(data.maxTokens),
      asOptionalBoolean(data.terminate));
  },

  'read-tool-use': (data) => {
    const filePath = asOptionalString(data.filePath);
    if (filePath === undefined) return null;
    return new ReadToolUseMessage(
      str(data.timestamp), str(data.toolId),
      filePath,
      asOptionalNumber(data.offset), asOptionalNumber(data.limit),
      asOptionalNumber(data.endLine));
  },

  'list-tool-use': (data) =>
    new ListToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.path)),

  'edit-tool-use': (data) =>
    new EditToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.filePath),
      asOptionalString(data.oldString),
      asOptionalString(data.newString),
      asOptionalChanges(data.changes)),

  'write-tool-use': (data) => {
    const filePath = asOptionalString(data.filePath);
    if (filePath === undefined) return null;
    return new WriteToolUseMessage(
      str(data.timestamp), str(data.toolId),
      filePath, asOptionalString(data.content));
  },

  'apply-patch-tool-use': (data) =>
    new ApplyPatchToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.filePath),
      asOptionalString(data.oldString),
      asOptionalString(data.newString),
      asOptionalString(data.patch)),

  'grep-tool-use': (data) =>
    new GrepToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.pattern), asOptionalString(data.path)),

  'glob-tool-use': (data) =>
    new GlobToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.pattern), asOptionalString(data.path)),

  'web-search-tool-use': (data) => {
    const query = asOptionalString(data.query);
    if (query === undefined) return null;
    return new WebSearchToolUseMessage(
      str(data.timestamp), str(data.toolId), query);
  },

  'web-fetch-tool-use': (data) => {
    const url = asOptionalString(data.url);
    if (url === undefined) return null;
    return new WebFetchToolUseMessage(
      str(data.timestamp), str(data.toolId),
      url, asOptionalString(data.prompt));
  },

  'todo-write-tool-use': (data) =>
    new TodoWriteToolUseMessage(
      str(data.timestamp), str(data.toolId),
      coerceTodoItems(data.todos)),

  'todo-read-tool-use': (data) =>
    new TodoReadToolUseMessage(str(data.timestamp), str(data.toolId)),

  'background-task-tool-use': (data) =>
    BackgroundTaskToolUseMessage.fromFields(str(data.timestamp), str(data.toolId), data.action, data.taskId, data.input),

  'agent-message-tool-use': (data) =>
    AgentMessageToolUseMessage.fromFields(str(data.timestamp), str(data.toolId), data.recipient, data.message),

  'task-tool-use': (data) =>
    new TaskToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.subagentType),
      asOptionalString(data.description),
      asOptionalString(data.prompt),
      asOptionalString(data.model),
      asOptionalString(data.resume)),

  'codex-subagent-tool-use': (data) => {
    const action = asCodexSubagentAction(data.action);
    if (action === undefined) return null;
    return new CodexSubagentToolUseMessage(
      str(data.timestamp), str(data.toolId),
      action,
      asCodexSubagentDetails(data.details));
  },

  'update-plan-tool-use': (data) =>
    new UpdatePlanToolUseMessage(
      str(data.timestamp), str(data.toolId),
      coercePlanSteps(data.todos)),

  'write-stdin-tool-use': (data) =>
    new WriteStdinToolUseMessage(
      str(data.timestamp), str(data.toolId), asRecord(data.input)),

  'enter-plan-mode-tool-use': (data) =>
    new EnterPlanModeToolUseMessage(str(data.timestamp), str(data.toolId)),

  'schedule-tool-use': (data) =>
    ScheduleToolUseMessage.fromRequest(str(data.timestamp), str(data.toolId), data.request, asOptionalString(data.nativeName)),

  'antigravity-enter-plan-mode-tool-use': (data) => typeof data.reason === 'string'
    ? new AntigravityEnterPlanModeToolUseMessage(str(data.timestamp), str(data.toolId), data.reason) : null,
  'antigravity-exit-plan-mode-tool-use': (data) => typeof data.plan === 'string'
    ? new AntigravityExitPlanModeToolUseMessage(str(data.timestamp), str(data.toolId), data.plan) : null,

  'exit-plan-mode-tool-use': (data) => {
    const plan = asOptionalString(data.plan);
    if (plan === undefined) return null;
    return new ExitPlanModeToolUseMessage(
      str(data.timestamp), str(data.toolId),
      plan,
      asAllowedPrompts(data.allowedPrompts));
  },

  'ask-user-question-tool-use': (data) =>
    new AskUserQuestionToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.title),
      asAskUserQuestions(data.questions)),

  'cursor-create-plan-tool-use': (data) => {
    const plan = asOptionalString(data.plan);
    if (plan === undefined) return null;
    return new CursorCreatePlanToolUseMessage(
      str(data.timestamp), str(data.toolId),
      plan,
      asOptionalString(data.name),
      asOptionalString(data.overview),
      asCursorPlanTodos(data.todos),
      asOptionalBoolean(data.isProject),
      asCursorPlanPhases(data.phases));
  },

  'amp-finder-tool-use': (data) =>
    new AmpFinderToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.query)),

  'amp-oracle-tool-use': (data) =>
    new AmpOracleToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.task),
      asOptionalString(data.context),
      asStringArray(data.files)),

  'amp-librarian-tool-use': (data) =>
    new AmpLibrarianToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.query),
      asOptionalString(data.context)),

  'amp-skill-tool-use': (data) =>
    new AmpSkillToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.name)),

  'amp-mermaid-tool-use': (data) =>
    new AmpMermaidToolUseMessage(
      str(data.timestamp), str(data.toolId)),

  'amp-handoff-tool-use': (data) =>
    new AmpHandoffToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.goal)),

  'amp-look-at-tool-use': (data) =>
    new AmpLookAtToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.path),
      asOptionalString(data.objective)),

  'amp-find-thread-tool-use': (data) =>
    new AmpFindThreadToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.query)),

  'amp-read-thread-tool-use': (data) =>
    new AmpReadThreadToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.threadId),
      asOptionalString(data.goal)),

  'amp-task-list-tool-use': (data) =>
    new AmpTaskListToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asOptionalString(data.action),
      asOptionalString(data.taskId),
      asOptionalString(data.title),
      asOptionalString(data.status)),

  'pi-tool-search-tool-use': (data) =>
    new PiToolSearchToolUseMessage(
      str(data.timestamp), str(data.toolId), str(data.query), asOptionalNumber(data.limit)),

  'claude-tool-search-tool-use': (data) =>
    new ClaudeToolSearchToolUseMessage(
      str(data.timestamp), str(data.toolId), str(data.query), asOptionalNumber(data.maxResults)),

  'claude-monitor-tool-use': (data) =>
    new ClaudeMonitorToolUseMessage(
      str(data.timestamp), str(data.toolId), str(data.description), asOptionalNumber(data.timeoutMs),
      asOptionalString(data.command), asOptionalString(data.webSocketUrl), asOptionalStringArray(data.webSocketProtocols),
      asOptionalBoolean(data.persistent), asOptionalStringArray(data.allowedDomains)),

  'fx-shell-tool-use': (data) => {
    const action = asFxAction(data.action, FX_SHELL_ACTIONS);
    const sessionId = asOptionalString(data.sessionId);
    if (action === undefined || sessionId === undefined) return null;
    return new FxShellToolUseMessage(
      str(data.timestamp), str(data.toolId), action, sessionId,
      asOptionalString(data.chars), asOptionalNumber(data.yieldTimeMs), asOptionalBoolean(data.force));
  },

  'fx-monitor-tool-use': (data) => {
    const action = asFxAction(data.action, FX_MONITOR_ACTIONS);
    if (action === undefined) return null;
    return new FxMonitorToolUseMessage(
      str(data.timestamp), str(data.toolId), action,
      asOptionalString(data.command), asOptionalString(data.label), asOptionalString(data.id));
  },

  'fx-subagent-tool-use': (data) => {
    const action = asFxAction(data.action, FX_SUBAGENT_ACTIONS);
    if (action === undefined) return null;
    return new FxSubagentToolUseMessage(
      str(data.timestamp), str(data.toolId), action,
      asOptionalString(data.agent), asOptionalStringArray(data.agents),
      asOptionalString(data.message), asOptionalString(data.instructions),
      asOptionalString(data.report), asOptionalString(data.model),
      asOptionalString(data.effort), asOptionalString(data.profile));
  },

  'fx-vision-tool-use': (data) => {
    const focus = asOptionalString(data.focus);
    if (focus === undefined) return null;
    return new FxVisionToolUseMessage(
      str(data.timestamp), str(data.toolId), focus,
      asOptionalNumbers(data.imageIds), asOptionalStringArray(data.paths));
  },

  'fx-install-skill-tool-use': (data) => {
    const source = asOptionalString(data.source);
    if (source === undefined) return null;
    return new FxInstallSkillToolUseMessage(
      str(data.timestamp), str(data.toolId), source, asOptionalString(data.skill));
  },

  'external-tool-use': (data) =>
    new ExternalToolUseMessage(
      str(data.timestamp), str(data.toolId),
      str(data.name),
      asRecord(data.input),
      data.namespace === null ? null : asOptionalString(data.namespace)),

  'mcp-tool-use': (data) =>
    new McpToolUseMessage(
      str(data.timestamp), str(data.toolId),
      str(data.server),
      str(data.tool),
      asRecord(data.input)),

  'request-permissions-tool-use': (data) =>
    new RequestPermissionsToolUseMessage(
      str(data.timestamp), str(data.toolId),
      asRecord(data.permissions),
      asOptionalString(data.reason)),

  'unknown-tool-use': (data) =>
    new UnknownToolUseMessage(
      str(data.timestamp), str(data.toolId),
      str(data.rawName), asRecord(data.input)),
} satisfies Record<ToolUseMessageType, ToolUseMessageParser>;

const TOOL_USE_MESSAGE_TYPES = new Set<ToolUseMessageType>(
  Object.keys(TOOL_USE_MESSAGE_PARSERS) as ToolUseMessageType[],
);

function parseToolUseMessage(data: Record<string, unknown>): ToolUseChatMessage | null {
  const type = data.type === 'cursor-ask-question-tool-use' ? 'ask-user-question-tool-use' : data.type;
  if (typeof type !== 'string' || !TOOL_USE_MESSAGE_TYPES.has(type as ToolUseMessageType)) return null;
  const parser = TOOL_USE_MESSAGE_PARSERS[type as ToolUseMessageType];
  return parser(data);
}

export function isToolUseMessage(message: ChatMessage): message is ToolUseChatMessage {
  return TOOL_USE_MESSAGE_TYPES.has(message.type as ToolUseMessageType);
}

function parseDurableCliRow(data: Record<string, unknown>): CliRowMessage {
  return new CliRowMessage(
    str(data.timestamp),
    str(data.content),
    coerceDurableCliPresentation(data.presentation),
    isCliRowFormat(data.format) ? data.format : 'plain',
    typeof data.title === 'string' && data.title ? data.title : undefined,
    coerceDurableCliBodyDisclosure(data.disclosure),
  );
}

export function parseChatMessage(data: unknown): ChatMessage | null {
  if (!isRecord(data)) return null;
  const toolUseMessage = parseToolUseMessage(data);
  if (toolUseMessage) return toolUseMessage;

  switch (data.type) {
    case 'user-message': {
      let presentation: UserMessagePresentation | undefined;
      try {
        presentation = parseStoredUserMessagePresentation(data.presentation);
      } catch {
        presentation = undefined;
      }
      return new UserMessage(
        str(data.timestamp),
        str(data.content),
        asChatImages(data.images),
        parseChatMessageMetadata(data.metadata),
        presentation,
      );
    }
    case 'assistant-message':
      return new AssistantMessage(str(data.timestamp), str(data.content), parseAsyncQuestionSet(data.questions));
    case 'assistant-progress':
      return new AssistantProgressMessage(str(data.timestamp), str(data.content));
    case 'command-output': {
      const context = data.context === null ? null : parseCommandOutputContext(data.context);
      if ((data.context !== null && !context) || !isCommandOutputData(data)) return null;
      return new CommandOutputMessage(str(data.timestamp), data.commandId, data.channel,
        data.format, data.content, context, data.offset);
    }
    case 'command-result': {
      const result = parseCommandOutcome(data.result);
      return result && typeof data.commandId === 'string' && data.commandId
        ? new CommandResultMessage(str(data.timestamp), data.commandId, result)
        : null;
    }
    case 'thinking':
      return new ThinkingMessage(str(data.timestamp), str(data.content));

    case 'tool-result':
      return ToolResultMessage.parseFromData(data);
    case 'garcon-script-update':
      return parseGarconScriptUpdate(data);
    case 'error':
      return new ErrorMessage(str(data.timestamp), str(data.content));
    case 'transcript-notice': {
      const detail = parseTranscriptNoticeDetail(data.detail) ?? undefined;
      return new TranscriptNoticeMessage(
        str(data.timestamp),
        str(data.content),
        detail,
        typeof data.title === 'string' && data.title ? data.title : undefined,
      );
    }
    case 'cli-row':
      return parseDurableCliRow(data);
    case 'permission-request': {
      const permissionOccurrenceId = str(data.permissionOccurrenceId);
      const requestedToolData = asRecord(data.requestedTool);
      const requestedTool = parseChatMessage(requestedToolData);
      if (!permissionOccurrenceId || !requestedTool || !isToolUseMessage(requestedTool)) {
        return null;
      }
      return new PermissionRequestMessage(
        str(data.timestamp),
        permissionOccurrenceId,
        requestedTool,
        typeof data.reason === 'string' && data.reason ? data.reason : undefined,
      );
    }
    case 'permission-resolved': {
      const permissionOccurrenceId = str(data.permissionOccurrenceId);
      if (!permissionOccurrenceId) return null;
      return new PermissionResolvedMessage(
        str(data.timestamp),
        permissionOccurrenceId,
        Boolean(data.allowed),
        normalizeAskUserQuestionDecisionResponse(data.questionResponse) ?? undefined,
      );
    }
    case 'permission-cancelled': {
      const permissionOccurrenceId = str(data.permissionOccurrenceId);
      if (!permissionOccurrenceId) return null;
      return new PermissionCancelledMessage(
        str(data.timestamp),
        permissionOccurrenceId,
        data.reason as 'cancelled' | 'session-complete' | 'aborted' | undefined,
      );
    }
    case 'permission-expired': {
      const permissionOccurrenceId = str(data.permissionOccurrenceId);
      if (!permissionOccurrenceId) return null;
      return new PermissionExpiredMessage(str(data.timestamp), permissionOccurrenceId);
    }
    case 'compaction':
      return new CompactionMessage(
        str(data.timestamp),
        data.trigger === 'auto' ? 'auto' : 'manual',
        str(data.summary),
        asOptionalNumber(data.preTokens),
        asOptionalNumber(data.postTokens),
      );
    case 'agent-switch':
      return new AgentSwitchMessage(
        str(data.timestamp),
        str(data.fromAgentId),
        str(data.toAgentId),
        asOptionalString(data.fromModel),
        asOptionalString(data.toModel),
        asOptionalString(data.fromExecutorId),
        asOptionalString(data.toExecutorId),
      );
    default:
      return null;
  }
}

export function parseChatMessages(data: unknown): ChatMessage[] {
  if (!Array.isArray(data)) return [];
  const result: ChatMessage[] = [];
  for (const item of data) {
    const msg = parseChatMessage(item);
    if (msg) result.push(msg);
  }
  return result;
}

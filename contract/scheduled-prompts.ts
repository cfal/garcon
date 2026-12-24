import { CHAT_ID_LENGTH } from './chat-id.js';
import type { ApiProtocol } from './api-providers.js';
import { isWorkflowModelSpec, isWorkflowProjectSpec, type WorkflowBudget, type WorkflowPreviewResponse, type WorkflowTarget } from './workflow-types.js';
import { stableJsonStringify, type JsonObject } from './json.js';
import { parseExecutorId, LOCAL_EXECUTOR_ID } from './executors.js';
import {
  isPermissionMode,
  isThinkingMode,
  type PermissionMode,
  type ThinkingMode,
} from './chat-modes.js';
import { parseAgentSettingsById, type AgentSettingsEnvelope } from './agent-integration.js';
import { normalizePreambleSelectionChoice, type PreambleSelectionChoice } from './preambles.js';
import { normalizeTags } from './tags.js';
import { CHAT_TITLE_MAX_BYTES, isChatTitleWithinLimit } from './chat-title-contracts.js';
import {
  CHAT_ID_TEMPLATE_TOKEN,
  RUNTIME_TEMPLATE_VARIABLES,
  TEMPLATE_VALIDATION_VALUES,
  type RuntimeTemplateValues,
  TemplateExpansionTooLongError,
  expandTemplate,
} from './template-tokens.js';

export const SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN = 1;
export const SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX = 3650 * 24 * 60;
export const SCHEDULED_PROMPT_MAX_LENGTH = 256_000;
export const SCHEDULED_PROMPT_RUN_LOG_LIMIT = 200;
export const SCHEDULED_PROMPT_LABEL_MAX_LENGTH = 200;
export const SCHEDULED_PROMPT_MAX_COUNT = 500;
export const SCHEDULED_PROMPT_NAME_MAX_CODE_POINTS = 120;
export const MAX_WORKFLOW_SCHEDULE_FIRINGS = 1000;
export const MAX_WORKFLOW_SCHEDULE_INPUT_BYTES = 8 * 1024;

export type ScheduleForChatFirstRun =
  | { readonly type: 'after'; readonly minutes: number }
  | { readonly type: 'after-interval' }
  | { readonly type: 'at'; readonly atUtc: string };

export interface ScheduleForChatRequest {
  readonly chatId: string;
  readonly firstRun: ScheduleForChatFirstRun;
  readonly intervalMinutes: number | null;
  readonly endAtUtc: string | null;
  readonly busyBehavior: ScheduledPromptBusyBehavior;
  readonly prompt: string;
}
export const SCHEDULED_PROMPT_CHAT_ID_TOKEN = CHAT_ID_TEMPLATE_TOKEN;

export type ScheduledPromptBusyBehavior = 'queue' | 'skip';

export interface OneOffScheduledPromptSchedule {
  type: 'once';
  nextRunAt: string;
}

export interface RecurringScheduledPromptSchedule {
  type: 'recurring';
  intervalMinutes: number;
  nextRunAt: string;
  endAt: string | null;
}

export type ScheduledPromptSchedule = OneOffScheduledPromptSchedule | RecurringScheduledPromptSchedule;

export interface NewChatScheduledPromptTarget {
  type: 'new-chat';
  chatTitleTemplate?: string;
  executorId?: string | null;
  agentId: string;
  projectPath: string;
  model: string;
  apiProviderId: string | null;
  modelEndpointId: string | null;
  modelProtocol: ApiProtocol | null;
  permissionMode: PermissionMode;
  thinkingMode: ThinkingMode;
  agentSettingsById: Record<string, AgentSettingsEnvelope>;
  tags: string[];
  preambleChoice: PreambleSelectionChoice;
}

export interface ExistingChatScheduledPromptTarget {
  type: 'existing-chat';
  chatId: string;
  busyBehavior: ScheduledPromptBusyBehavior;
  expectedSelection?: ScheduledPromptExecutionSelection;
}

export interface ScheduledPromptExecutionSelection {
  agentId: string;
  agentOwnershipEpoch: string | null;
  model: string | null;
}

export type ChatScheduledPromptTarget = NewChatScheduledPromptTarget | ExistingChatScheduledPromptTarget;
export type ScheduledPromptTarget = ChatScheduledPromptTarget | PublishedWorkflowScheduledPromptTarget;

export interface ScheduledPrompt {
  id: string;
  enabled: boolean;
  name?: string;
  schedule: ScheduledPromptSchedule;
  target: ScheduledPromptTarget;
  prompt: string;
  createdAt: string;
  updatedAt: string;
}

export const SCHEDULED_PROMPT_RUN_OUTCOMES = [
  'created-chat',
  'started-workflow',
  'sent',
  'queued',
  'skipped-busy',
  'missed',
  'failed',
] as const;

export type ScheduledPromptRunOutcome = (typeof SCHEDULED_PROMPT_RUN_OUTCOMES)[number];

export interface ScheduledPromptRunLogEntry {
  at: string;
  scheduledPromptId: string | null;
  promptLabel: string | null;
  outcome: ScheduledPromptRunOutcome;
  chatId: string | null;
  workflowRunId?: string;
  message: string;
}

export interface ScheduledPromptCounts {
  enabled: number;
  total: number;
}

export interface ScheduledPromptsSummary {
  revision: number;
  byChatId: Record<string, ScheduledPromptCounts>;
}

export interface ScheduledPromptsDetails {
  snapshot: ScheduledPromptsSnapshot;
  workflowPromptIds: string[];
}

export interface ScheduledPromptsSnapshot {
  revision: number;
  prompts: ScheduledPrompt[];
  runLog: ScheduledPromptRunLogEntry[];
}

export interface OneOffScheduleInput {
  type: 'once';
  runAtUtc: string;
}

export interface RecurringScheduleInput {
  type: 'recurring';
  firstRunAtUtc: string;
  intervalMinutes: number;
  endAtUtc: string | null;
}

export type ScheduledPromptScheduleInput = OneOffScheduleInput | RecurringScheduleInput;

export interface WorkflowScheduleConfig {
  definitionId: string;
  revision: number;
  target: WorkflowTarget;
  inputs: JsonObject;
  budget: WorkflowBudget;
  schedule: ScheduledPromptScheduleInput;
  name?: string;
  maxFirings: number;
}

export interface WorkflowSchedulePreviewResponse {
  configDigest: string;
  preview: WorkflowPreviewResponse;
}

export interface CreateWorkflowScheduleRequest {
  config: WorkflowScheduleConfig;
  configDigest: string;
  expectedRevision: number;
}

export interface PreviewWorkflowScheduleUpdateRequest {
  id: string;
  expectedRevision: number;
  expectedWorkflowRevision: number;
  config: WorkflowScheduleConfig;
}

export interface UpdateWorkflowScheduleRequest extends PreviewWorkflowScheduleUpdateRequest {
  configDigest: string;
}

export interface PublishedWorkflowScheduledPromptTarget {
  type: 'published-workflow';
  definitionId: string;
  revision: number;
  target: WorkflowTarget;
  inputs: JsonObject;
  budget: WorkflowBudget;
  remainingFirings: number;
}

export interface ScheduledPromptDefinitionInput {
  name?: string;
  schedule: ScheduledPromptScheduleInput;
  target: ChatScheduledPromptTarget;
  prompt: string;
}

export interface CreateScheduledPromptRequest {
  expectedRevision: number;
  scheduledPrompt: ScheduledPromptDefinitionInput;
}

export interface UpdateScheduledPromptRequest extends CreateScheduledPromptRequest {
  id: string;
}

export interface SetScheduledPromptEnabledRequest {
  expectedRevision: number;
  id: string;
  enabled: boolean;
}

export interface RemoveScheduledPromptRequest {
  expectedRevision: number;
  id: string;
}

export interface ReorderScheduledPromptsRequest {
  expectedRevision: number;
  orderedPromptIds: string[];
}

export interface ScheduledPromptsMutationResponse {
  success: true;
  snapshot: ScheduledPromptsSnapshot;
}

export interface CreateScheduledPromptResponse extends ScheduledPromptsMutationResponse {
  scheduledPrompt: ScheduledPrompt;
}

export interface ScheduleInPromptRequest {
  chatId: string;
  duration: string;
  prompt: string;
  expectedSelection?: ScheduledPromptExecutionSelection;
}

export type ScheduleInPromptResponse = CreateScheduledPromptResponse;

export const SCHEDULED_PROMPTS_INVALIDATION_REASONS = [
  'created',
  'updated',
  'removed',
  'reordered',
  'executed',
  'missed',
  'log-appended',
] as const;

export type ScheduledPromptsInvalidationReason = (typeof SCHEDULED_PROMPTS_INVALIDATION_REASONS)[number];

const LEADING_SLASH_COMMAND = /^\s*\/[a-zA-Z0-9:_-]+(?:\s|$)/;

export function hasLeadingSlashCommand(value: string): boolean {
  return LEADING_SLASH_COMMAND.test(value);
}

export function renderScheduledPrompt(prompt: string, values: RuntimeTemplateValues): string {
  return expandTemplate(
    prompt,
    RUNTIME_TEMPLATE_VARIABLES,
    values,
    SCHEDULED_PROMPT_MAX_LENGTH,
  );
}

export function scheduledPromptFitsRenderedLimit(
  prompt: string,
  chatId = TEMPLATE_VALIDATION_VALUES.chat_id,
): boolean {
  try {
    renderScheduledPrompt(prompt, { ...TEMPLATE_VALIDATION_VALUES, chat_id: chatId });
    return true;
  } catch (error) {
    if (error instanceof TemplateExpansionTooLongError) return false;
    throw error;
  }
}

const SINGLE_LINE_CONTROL = /[\p{Cc}\p{Zl}\p{Zp}]/u;

export function normalizeScheduledPromptName(value: unknown): string | undefined | null {
  if (value === undefined) return undefined;
  if (typeof value !== 'string') return null;
  const name = value.trim();
  if (!name) return undefined;
  if (!name.isWellFormed() || SINGLE_LINE_CONTROL.test(name)) return null;
  if ([...name].length > SCHEDULED_PROMPT_NAME_MAX_CODE_POINTS) return null;
  return name;
}

export function normalizeScheduledChatTitle(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const title = value.trim();
  if (!title || !title.isWellFormed() || SINGLE_LINE_CONTROL.test(title)) return null;
  if (!isChatTitleWithinLimit(title)) return null;
  return title;
}

export function renderScheduledChatTitle(template: string, values: RuntimeTemplateValues): string {
  const expanded = expandTemplate(
    template, RUNTIME_TEMPLATE_VARIABLES, values, CHAT_TITLE_MAX_BYTES,
  );
  const title = normalizeScheduledChatTitle(expanded);
  if (title === null) throw new TypeError('Invalid scheduled chat title after variable expansion');
  return title;
}

export function normalizeScheduledChatTitleTemplate(value: unknown): string | null {
  const template = normalizeScheduledChatTitle(value);
  if (template === null) return null;
  try {
    renderScheduledChatTitle(template, TEMPLATE_VALIDATION_VALUES);
    return template;
  } catch (error) {
    if (error instanceof TemplateExpansionTooLongError || error instanceof TypeError) return null;
    throw error;
  }
}

export function isScheduledPromptsInvalidationReason(value: unknown): value is ScheduledPromptsInvalidationReason {
  return typeof value === 'string' && (SCHEDULED_PROMPTS_INVALIDATION_REASONS as readonly string[]).includes(value);
}

export function isMinuteAlignedIso(value: unknown): value is string {
  if (typeof value !== 'string' || !value.trim()) return false;
  const parsed = new Date(value);
  return (
    !Number.isNaN(parsed.getTime()) &&
    parsed.toISOString() === value &&
    parsed.getUTCSeconds() === 0 &&
    parsed.getUTCMilliseconds() === 0
  );
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function requiredString(value: unknown): string | null {
  if (typeof value !== 'string') return null;
  const normalized = value.trim();
  return normalized || null;
}

function promptSource(value: unknown): string | null {
  return typeof value === 'string' && value.trim() ? value : null;
}

function nullableString(value: unknown): string | null | undefined {
  if (value === null) return null;
  return typeof value === 'string' ? value.trim() || null : undefined;
}

function normalizeApiProtocol(value: unknown): ApiProtocol | null | undefined {
  if (value === null) return null;
  if (value === 'openai-compatible' || value === 'anthropic-messages') return value;
  return undefined;
}

export function parseScheduledPromptExecutionSelection(value: unknown): ScheduledPromptExecutionSelection | null {
  const raw = asRecord(value);
  if (!raw || typeof raw.agentId !== 'string' || !raw.agentId.trim()) return null;
  if (raw.agentOwnershipEpoch !== null
    && (typeof raw.agentOwnershipEpoch !== 'string' || !raw.agentOwnershipEpoch.trim())) {
    return null;
  }
  if (raw.model !== null && typeof raw.model !== 'string') return null;
  return { agentId: raw.agentId, agentOwnershipEpoch: raw.agentOwnershipEpoch, model: raw.model };
}

export function scheduledPromptSelectionMatches(
  expected: ScheduledPromptExecutionSelection,
  current: ScheduledPromptExecutionSelection,
): boolean {
  return expected.agentId === current.agentId
    && expected.agentOwnershipEpoch === current.agentOwnershipEpoch
    && expected.model === current.model;
}

function normalizeNewChatTarget(raw: Record<string, unknown>): NewChatScheduledPromptTarget | null {
  const chatTitleTemplate = raw.chatTitleTemplate === undefined
    ? undefined : normalizeScheduledChatTitleTemplate(raw.chatTitleTemplate);
  const executorId = parseExecutorId(raw.executorId);
  const agentId = requiredString(raw.agentId);
  const projectPath = typeof raw.projectPath === 'string' && raw.projectPath.trim() ? raw.projectPath : null;
  const model = requiredString(raw.model);
  const apiProviderId = nullableString(raw.apiProviderId);
  const modelEndpointId = nullableString(raw.modelEndpointId);
  const modelProtocol = normalizeApiProtocol(raw.modelProtocol);
  let tags: string[] | null;
  if (raw.tags === undefined) {
    tags = [];
  } else if (Array.isArray(raw.tags)) {
    tags = normalizeTags(raw.tags);
  } else {
    tags = null;
  }
  const preambleChoice = normalizePreambleSelectionChoice(raw.preambleChoice);
  if (
    chatTitleTemplate === null ||
    !executorId ||
    !agentId ||
    !projectPath ||
    !model ||
    apiProviderId === undefined ||
    modelEndpointId === undefined ||
    modelProtocol === undefined ||
    tags === null ||
    !preambleChoice ||
    !isPermissionMode(raw.permissionMode) ||
    !isThinkingMode(raw.thinkingMode) ||
    !isAgentSettingsById(raw.agentSettingsById)
  )
    return null;

  return {
    type: 'new-chat',
    ...(chatTitleTemplate === undefined ? {} : { chatTitleTemplate }),
    ...(executorId !== LOCAL_EXECUTOR_ID ? { executorId } : {}),
    agentId,
    projectPath,
    model,
    apiProviderId,
    modelEndpointId,
    modelProtocol,
    permissionMode: raw.permissionMode,
    thinkingMode: raw.thinkingMode,
    agentSettingsById: raw.agentSettingsById,
    tags,
    preambleChoice,
  };
}

function isAgentSettingsById(value: unknown): value is Record<string, AgentSettingsEnvelope> {
  return parseAgentSettingsById(value) !== null;
}

export function isScheduledPromptIntervalMinutes(value: unknown): value is number {
  return (
    typeof value === 'number' &&
    Number.isSafeInteger(value) &&
    value >= SCHEDULED_PROMPT_INTERVAL_MINUTES_MIN &&
    value <= SCHEDULED_PROMPT_INTERVAL_MINUTES_MAX
  );
}

export function normalizeScheduledPromptTarget(value: unknown): ScheduledPromptTarget | null {
  const raw = asRecord(value);
  if (!raw) return null;
  if (raw.type === 'new-chat') return normalizeNewChatTarget(raw);
  if (raw.type === 'published-workflow') {
    const definitionId = requiredString(raw.definitionId);
    const target = asRecord(raw.target);
    const budget = asRecord(raw.budget);
    const inputs = asRecord(raw.inputs);
    if (!definitionId || typeof raw.revision !== 'number' || !Number.isSafeInteger(raw.revision) || raw.revision < 1 ||
        typeof raw.remainingFirings !== 'number' || !Number.isSafeInteger(raw.remainingFirings) ||
        raw.remainingFirings < 0 || raw.remainingFirings > MAX_WORKFLOW_SCHEDULE_FIRINGS ||
        !target || typeof target.executorId !== 'string' || typeof target.agentId !== 'string' || typeof target.projectPath !== 'string' ||
        !budget || (budget.maxLaunches !== undefined && (typeof budget.maxLaunches !== 'number' || !Number.isSafeInteger(budget.maxLaunches) || budget.maxLaunches < 1 || budget.maxLaunches > 0xffffffff)) || !inputs) return null;
    const { modelSpec, projectSpec } = target;
    if ('modelSelection' in target ||
        (modelSpec !== undefined && (!isWorkflowModelSpec(modelSpec) ||
          modelSpec.executorId !== target.executorId || modelSpec.agentId !== target.agentId)) ||
        (projectSpec !== undefined && (!isWorkflowProjectSpec(projectSpec) ||
          projectSpec.executorId !== target.executorId || projectSpec.projectPath !== target.projectPath))) return null;
    return {
      type: raw.type, definitionId, revision: raw.revision, remainingFirings: raw.remainingFirings,
      target: {
        executorId: target.executorId, projectPath: target.projectPath, agentId: target.agentId,
        ...(modelSpec && { modelSpec }),
        ...(projectSpec && { projectSpec }),
      },
      budget: budget.maxLaunches === undefined ? {} : { maxLaunches: budget.maxLaunches }, inputs: inputs as JsonObject,
    };
  }
  if (raw.type !== 'existing-chat') return null;
  if ('preambleChoice' in raw || 'chatTitleTemplate' in raw) return null;
  const chatId = requiredString(raw.chatId);
  if (!chatId || (raw.busyBehavior !== 'queue' && raw.busyBehavior !== 'skip')) return null;
  const expectedSelection = raw.expectedSelection === undefined
    ? undefined : parseScheduledPromptExecutionSelection(raw.expectedSelection);
  if (expectedSelection === null) return null;
  return { type: 'existing-chat', chatId, busyBehavior: raw.busyBehavior,
    ...(expectedSelection === undefined ? {} : { expectedSelection }) };
}

export function normalizeScheduledPromptSchedule(value: unknown): ScheduledPromptSchedule | null {
  const raw = asRecord(value);
  if (!raw || !isMinuteAlignedIso(raw.nextRunAt)) return null;
  if ('intervalHours' in raw || 'intervalDays' in raw) return null;
  if (raw.type === 'once') return { type: 'once', nextRunAt: raw.nextRunAt };
  if (raw.type !== 'recurring' || !isScheduledPromptIntervalMinutes(raw.intervalMinutes)) return null;
  if (raw.endAt !== null && !isMinuteAlignedIso(raw.endAt)) return null;
  if (typeof raw.endAt === 'string' && raw.endAt < raw.nextRunAt) return null;
  return {
    type: 'recurring',
    intervalMinutes: raw.intervalMinutes,
    nextRunAt: raw.nextRunAt,
    endAt: raw.endAt as string | null,
  };
}

export function normalizeScheduledPrompt(value: unknown): ScheduledPrompt | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const id = requiredString(raw.id);
  const name = normalizeScheduledPromptName(raw.name);
  const prompt = promptSource(raw.prompt);
  const schedule = normalizeScheduledPromptSchedule(raw.schedule);
  const target = normalizeScheduledPromptTarget(raw.target);
  if (
    name === null ||
    (raw.enabled !== undefined && typeof raw.enabled !== 'boolean') ||
    !id ||
    !prompt ||
    prompt.length > SCHEDULED_PROMPT_MAX_LENGTH ||
    !schedule ||
    !target ||
    (target.type === 'published-workflow' && target.remainingFirings === 0 && raw.enabled !== false) ||
    typeof raw.createdAt !== 'string' ||
    Number.isNaN(Date.parse(raw.createdAt)) ||
    typeof raw.updatedAt !== 'string' ||
    Number.isNaN(Date.parse(raw.updatedAt))
  )
    return null;
  return {
    id,
    enabled: raw.enabled !== false,
    ...(name === undefined ? {} : { name }),
    schedule,
    target,
    prompt,
    createdAt: new Date(raw.createdAt).toISOString(),
    updatedAt: new Date(raw.updatedAt).toISOString(),
  };
}

export function normalizeScheduledPromptDefinitionInput(value: unknown): ScheduledPromptDefinitionInput | null {
  const raw = asRecord(value);
  const name = normalizeScheduledPromptName(raw?.name);
  const schedule = asRecord(raw?.schedule);
  const target = normalizeScheduledPromptTarget(raw?.target);
  const prompt = promptSource(raw?.prompt);
  if (
    name === null ||
    !raw ||
    !schedule ||
    'intervalHours' in schedule ||
    'intervalDays' in schedule ||
    !target ||
    target.type === 'published-workflow' ||
    !prompt ||
    prompt.length > SCHEDULED_PROMPT_MAX_LENGTH
  )
    return null;

  let normalizedSchedule: ScheduledPromptScheduleInput | null = null;
  if (schedule.type === 'once' && isMinuteAlignedIso(schedule.runAtUtc)) {
    normalizedSchedule = { type: 'once', runAtUtc: schedule.runAtUtc };
  } else if (
    schedule.type === 'recurring' &&
    isMinuteAlignedIso(schedule.firstRunAtUtc) &&
    isScheduledPromptIntervalMinutes(schedule.intervalMinutes) &&
    (schedule.endAtUtc === null || isMinuteAlignedIso(schedule.endAtUtc)) &&
    (schedule.endAtUtc === null || schedule.endAtUtc >= schedule.firstRunAtUtc)
  ) {
    normalizedSchedule = {
      type: 'recurring',
      firstRunAtUtc: schedule.firstRunAtUtc,
      intervalMinutes: schedule.intervalMinutes,
      endAtUtc: schedule.endAtUtc as string | null,
    };
  }
  return normalizedSchedule
    ? { schedule: normalizedSchedule, target, prompt, ...(name === undefined ? {} : { name }) }
    : null;
}

export function normalizeScheduledPromptsSummary(value: unknown): ScheduledPromptsSummary | null {
  const raw = asRecord(value);
  const groups = asRecord(raw?.byChatId);
  if (!groups || typeof raw?.revision !== 'number' || !Number.isSafeInteger(raw.revision) || raw.revision < 0) return null;
  const entries: [string, ScheduledPromptCounts][] = [];
  let count = 0;
  for (const [id, group] of Object.entries(groups)) {
    const { enabled, total } = asRecord(group) ?? {};
    if (!id || id.length > CHAT_ID_LENGTH ||
        typeof total !== 'number' || !Number.isSafeInteger(total) || total < 1 ||
        typeof enabled !== 'number' || !Number.isSafeInteger(enabled) || enabled < 0 || enabled > total) return null;
    count += total;
    if (count > SCHEDULED_PROMPT_MAX_COUNT) return null;
    entries.push([id, { enabled, total }]);
  }
  return { revision: raw.revision, byChatId: Object.fromEntries(entries) };
}

export function normalizeScheduledPromptsDetails(value: unknown): ScheduledPromptsDetails | null {
  const raw = asRecord(value);
  const snapshot = normalizeScheduledPromptsSnapshot(raw?.snapshot);
  if (!snapshot || !Array.isArray(raw?.workflowPromptIds)) return null;
  const eligible = new Set(snapshot.prompts.filter(p => p.target.type === 'existing-chat').map(p => p.id));
  const workflowPromptIds: string[] = [];
  for (const id of raw.workflowPromptIds) {
    if (typeof id !== 'string' || !eligible.delete(id)) return null;
    workflowPromptIds.push(id);
  }
  return { snapshot, workflowPromptIds };
}

export function normalizeScheduledPromptsSnapshot(value: unknown): ScheduledPromptsSnapshot | null {
  const raw = asRecord(value);
  if (!raw || !Number.isSafeInteger(raw.revision) || (raw.revision as number) < 0) return null;
  if (!Array.isArray(raw.prompts)) return null;
  const prompts = raw.prompts
    .map(normalizeScheduledPrompt)
    .filter((scheduledPrompt): scheduledPrompt is ScheduledPrompt => Boolean(scheduledPrompt));
  if (prompts.length !== raw.prompts.length) return null;
  const runLog = Array.isArray(raw.runLog)
    ? raw.runLog
        .map(normalizeScheduledPromptRunLogEntry)
        .filter((entry): entry is ScheduledPromptRunLogEntry => entry !== null)
        .slice(-SCHEDULED_PROMPT_RUN_LOG_LIMIT)
    : [];
  return { revision: raw.revision as number, prompts, runLog };
}

function isRunLogPromptLabel(value: unknown, scheduledPromptId: string | null): value is string | null {
  if (scheduledPromptId === null) return value === null;
  return typeof value === 'string' && value.length <= SCHEDULED_PROMPT_LABEL_MAX_LENGTH;
}

export function normalizeCreateScheduledPromptResponse(value: unknown): CreateScheduledPromptResponse | null {
  const raw = asRecord(value);
  if (raw?.success !== true) return null;
  const scheduledPrompt = normalizeScheduledPrompt(raw.scheduledPrompt);
  const snapshot = normalizeScheduledPromptsSnapshot(raw.snapshot);
  if (!scheduledPrompt || !snapshot) return null;
  const stored = snapshot.prompts.find((entry) => entry.id === scheduledPrompt.id);
  if (!stored || stableJsonStringify(stored) !== stableJsonStringify(scheduledPrompt)) return null;
  return { success: true, scheduledPrompt, snapshot };
}

function isScheduledPromptRunOutcome(value: unknown): value is ScheduledPromptRunOutcome {
  return typeof value === 'string' && (SCHEDULED_PROMPT_RUN_OUTCOMES as readonly string[]).includes(value);
}

export function normalizeScheduledPromptRunLogEntry(value: unknown): ScheduledPromptRunLogEntry | null {
  const raw = asRecord(value);
  if (!raw || typeof raw.at !== 'string' || Number.isNaN(Date.parse(raw.at))) return null;
  if (!isScheduledPromptRunOutcome(raw.outcome) || typeof raw.message !== 'string') return null;
  const scheduledPromptId = nullableString(raw.scheduledPromptId);
  const chatId = nullableString(raw.chatId);
  if (scheduledPromptId === undefined || chatId === undefined) return null;
  const promptLabel = raw.promptLabel;
  if (!isRunLogPromptLabel(promptLabel, scheduledPromptId)) return null;
  const workflowRunId = raw.outcome === 'started-workflow' ? requiredString(raw.workflowRunId) : undefined;
  if (raw.outcome === 'started-workflow' ? !workflowRunId || chatId !== null : raw.workflowRunId !== undefined) return null;
  return { at: raw.at, scheduledPromptId, promptLabel, outcome: raw.outcome, chatId,
    ...(workflowRunId ? { workflowRunId } : {}), message: raw.message };
}

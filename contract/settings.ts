// Shared remote settings contract. Defines the canonical snapshot shape
// returned by GET /api/v1/app/settings and broadcast via the
// settings-changed WebSocket message.

import type { PermissionMode, ThinkingMode } from './chat-modes';
import {
  DEFAULT_PERMISSION_MODE,
  DEFAULT_THINKING_MODE,
  coerceThinkingMode,
  isPermissionMode,
  normalizePermissionMode,
  normalizeThinkingMode,
} from './chat-modes';
import { parseAgentSettingsById, type AgentSettingsEnvelope } from './agent-integration';
import type { AgentId } from './agents';
import { isAgentId } from './agents';
import type { ApiProtocol } from './api-providers';
import { isRemoteExecutorId, parseExecutorId, LOCAL_EXECUTOR_ID } from './executors.js';
import { GENERATION_PROMPT_TEMPLATE_MAX_LENGTH } from './generation-prompts';
import {
  parseAgentSwitchContextWindowTokens,
  type AgentSwitchContextWindowTokens,
} from './handoff-sizing';
import {
  parseHiddenBashCommandPatterns,
  type HiddenBashCommandPattern,
} from './hidden-bash-command-patterns';

export type PinnedInsertPosition = 'top' | 'bottom';
export const DEFAULT_APP_TITLE = 'Garcon';
export const APP_TITLE_MAX_LENGTH = 120;

export interface GenerationSelectionUiSettings {
  executorId?: string | null;
  agentId?: AgentId;
  model?: string;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
  thinkingMode?: ThinkingMode;
}

export interface ChatTitleUiSettings extends GenerationSelectionUiSettings {
  enabled?: boolean;
}

export interface PromptGenerationUiSettings extends GenerationSelectionUiSettings {
  customPrompt?: string;
}

export interface CommitMessageUiSettings extends PromptGenerationUiSettings {
  useCommonDirPrefix?: boolean;
}

export type PromptRefinementUiSettings = PromptGenerationUiSettings;

export interface TicketChatUiSettings {
  customPrompt?: string;
}

// Names the model that compacts a carried-over transcript when a chat hands off
// to another agent, or continues in a new chat through `/handoff`.
export interface AgentSwitchCompactionUiSettings extends GenerationSelectionUiSettings {
  enabled?: boolean;
  contextWindowTokens?: AgentSwitchContextWindowTokens;
}

export interface TelegramNotificationSettings {
  enabled?: boolean;
}

export interface AppIdentityUiSettings {
  title?: string;
}

export interface RemoteTelegramStatus {
  botTokenAvailable: boolean;
  botUsername: string | null;
  botFirstName: string | null;
  recipientUsername: string | null;
  recipientDisplayName: string | null;
  recipientLinked: boolean;
  pendingLink: boolean;
  linkUrl: string | null;
}

export interface RemoteUiSettings {
  pinnedInsertPosition?: PinnedInsertPosition;
  hiddenBashCommandPatterns?: HiddenBashCommandPattern[];
  chatTitle?: ChatTitleUiSettings;
  agentSwitchCompaction?: AgentSwitchCompactionUiSettings;
  commitMessage?: CommitMessageUiSettings;
  promptRefinement?: PromptRefinementUiSettings;
  ticketChat?: TicketChatUiSettings;
  appIdentity?: AppIdentityUiSettings;
  notifications?: {
    telegram?: TelegramNotificationSettings;
  };
}

export const GENERATION_UI_SETTING_KEYS = [
  'chatTitle',
  'agentSwitchCompaction',
  'commitMessage',
  'promptRefinement',
] as const satisfies readonly (keyof RemoteUiSettings)[];

type EffectiveGenerationSelection = {
  executorId?: string | null;
  apiProviderId?: string | null;
  modelEndpointId?: string | null;
  modelProtocol?: ApiProtocol | null;
};

type EffectivePromptGenerationExtras = EffectiveGenerationSelection & {
  customPrompt?: string;
};

type EffectiveCommitMessageExtras = EffectivePromptGenerationExtras & {
  useCommonDirPrefix?: boolean;
};

export interface RemoteUiEffectiveSettings {
  chatTitle?: Required<Pick<ChatTitleUiSettings, 'enabled' | 'agentId' | 'model' | 'thinkingMode'>> &
    EffectiveGenerationSelection;
  agentSwitchCompaction?: Required<
    Pick<
      AgentSwitchCompactionUiSettings,
      'enabled' | 'agentId' | 'model' | 'thinkingMode' | 'contextWindowTokens'
    >
  > & EffectiveGenerationSelection;
  commitMessage?: Required<Pick<CommitMessageUiSettings, 'agentId' | 'model' | 'thinkingMode'>> &
    EffectiveCommitMessageExtras;
  promptRefinement?: Required<
    Pick<PromptRefinementUiSettings, 'agentId' | 'model' | 'thinkingMode'>
  > & EffectivePromptGenerationExtras;
}

export interface EffectiveGenerationSettingsResponse {
  settingsVersion: number;
  effective: RemoteUiEffectiveSettings;
}

export interface RemotePathSettings {
  pinnedProjectPaths: string[];
  browseStartPath: string;
  recentProjectPaths: string[];
  byExecutor?: Record<string, ExecutorProjectPreferences>;
}

export interface ExecutorProjectPreferences {
  defaultPath?: string;
  recentPaths: string[];
  pinnedPaths: string[];
}

export type ExecutorProjectPreferencesPatch = Partial<Pick<ExecutorProjectPreferences, 'defaultPath' | 'pinnedPaths'>>;

export interface RemotePathSettingsPatch extends Partial<Omit<RemotePathSettings, 'byExecutor'>> {
  byExecutor?: Record<string, ExecutorProjectPreferencesPatch>;
}

export function parseExecutorProjectPreferencesPatch(value: unknown): Record<string, ExecutorProjectPreferencesPatch> | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const patches: Record<string, ExecutorProjectPreferencesPatch> = {};
  for (const [id, candidate] of Object.entries(raw)) {
    const entry = asRecord(candidate);
    if (!isRemoteExecutorId(id) || !entry || Object.keys(entry).some((key) => key !== 'defaultPath' && key !== 'pinnedPaths')) return null;
    const patch: ExecutorProjectPreferencesPatch = {};
    if (entry.defaultPath !== undefined) {
      if (typeof entry.defaultPath !== 'string') return null;
      patch.defaultPath = entry.defaultPath;
    }
    if (entry.pinnedPaths !== undefined) {
      const pinnedPaths = asStringArray(entry.pinnedPaths);
      if (!pinnedPaths) return null;
      patch.pinnedPaths = pinnedPaths;
    }
    patches[id] = patch;
  }
  return patches;
}

export function parseExecutorProjectPreferences(value: unknown): Record<string, ExecutorProjectPreferences> | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const byExecutor: Record<string, ExecutorProjectPreferences> = {};
  for (const [id, candidate] of Object.entries(raw)) {
    const entry = asRecord(candidate);
    if (!isRemoteExecutorId(id) || !entry || (entry.defaultPath !== undefined && typeof entry.defaultPath !== 'string')) return null;
    const recentPaths = asStringArray(entry.recentPaths);
    const pinnedPaths = asStringArray(entry.pinnedPaths);
    if (!recentPaths || !pinnedPaths) return null;
    byExecutor[id] = { ...(typeof entry.defaultPath === 'string' ? { defaultPath: entry.defaultPath } : {}), recentPaths, pinnedPaths };
  }
  return byExecutor;
}

export interface TranscriptSearchFeatureSettings {
  enabled: boolean;
}

export const AGENT_COMMAND_SETTING_KEYS = [
  'enabled',
  'chatIdDiscovery',
  'sendMessage',
  'startAgent',
  'resumeAgent',
  'schedule',
  'tickets',
] as const;

export type AgentCommandSettingKey = typeof AGENT_COMMAND_SETTING_KEYS[number];
export type AgentCommandsFeatureSettings = Record<AgentCommandSettingKey, boolean>;

export interface RemoteFeatureSettings {
  transcriptSearch: TranscriptSearchFeatureSettings;
  agentCommands: AgentCommandsFeatureSettings;
}

export const DEFAULT_REMOTE_FEATURE_SETTINGS: RemoteFeatureSettings = {
  transcriptSearch: { enabled: false },
  agentCommands: {
    enabled: true,
    chatIdDiscovery: true,
    sendMessage: true,
    startAgent: true,
    resumeAgent: true,
    schedule: true,
    tickets: true,
  },
};

export interface RecentAgentSetting {
  executorId?: string | null;
  agentId: AgentId;
  model: string;
  apiProviderId: string | null;
  modelEndpointId: string | null;
  modelProtocol: ApiProtocol | null;
}

export interface ExecutionDefaults {
  permissionMode: PermissionMode;
  thinkingMode: ThinkingMode;
  agentSettingsById: Record<string, AgentSettingsEnvelope>;
}

export interface RemoteExecutionDefaults {
  global: ExecutionDefaults;
  byAgent: Partial<Record<AgentId, Partial<ExecutionDefaults>>>;
}

export interface RemoteSettingsSnapshot {
  version: number;
  features: RemoteFeatureSettings;
  ui: RemoteUiSettings;
  uiEffective: RemoteUiEffectiveSettings;
  paths: RemotePathSettings;
  pinnedChatIds: string[];
  recentAgentSettings: RecentAgentSetting[];
  executionDefaults: RemoteExecutionDefaults;
  projectBasePath: string;
  telegram: RemoteTelegramStatus;
}

export interface UpdateRemoteSettingsInput {
  features?: {
    transcriptSearch?: Partial<TranscriptSearchFeatureSettings>;
    agentCommands?: Partial<AgentCommandsFeatureSettings>;
  };
  ui?: Partial<RemoteUiSettings>;
  paths?: RemotePathSettingsPatch;
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === 'object' && !Array.isArray(value)
    ? value as Record<string, unknown>
    : null;
}

function asString(value: unknown): string | null {
  return typeof value === 'string' ? value : null;
}

function asStringArray(value: unknown): string[] | null {
  if (!Array.isArray(value)) return null;
  if (!value.every((entry) => typeof entry === 'string')) return null;
  return value as string[];
}

function safeOptionalId(value: unknown): string | null {
  return typeof value === 'string' && /^[a-z][a-z0-9_-]{1,63}$/.test(value)
    ? value
    : null;
}

function safeOptionalProtocol(value: unknown): ApiProtocol | null {
  if (value === 'openai-compatible' || value === 'anthropic-messages') return value;
  return null;
}

export function generationSelectionExecutorError(value: unknown): string | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const executorId = parseExecutorId(raw.executorId);
  if (!executorId) return 'Invalid executor ID';
  if (executorId !== LOCAL_EXECUTOR_ID && (
    !isAgentId(raw.agentId) || typeof raw.model !== 'string' || !raw.model.trim()
  )) return 'An explicit executor requires an agent and model';
  return null;
}

function normalizeGenerationSelection(
  value: unknown,
): GenerationSelectionUiSettings | undefined {
  const raw = asRecord(value);
  if (!raw) return undefined;

  const normalized: GenerationSelectionUiSettings = {};
  if (raw.executorId !== undefined) {
    // Retains an invalid explicit target as unavailable rather than converting it to Local.
    normalized.executorId = raw.executorId === null || typeof raw.executorId === 'string' ? raw.executorId : '';
  }
  if (isAgentId(raw.agentId)) normalized.agentId = raw.agentId;
  if (typeof raw.model === 'string') normalized.model = raw.model;
  if (raw.apiProviderId !== undefined) normalized.apiProviderId = safeOptionalId(raw.apiProviderId);
  if (raw.modelEndpointId !== undefined) normalized.modelEndpointId = safeOptionalId(raw.modelEndpointId);
  if (raw.modelProtocol !== undefined) normalized.modelProtocol = safeOptionalProtocol(raw.modelProtocol);
  const thinkingMode = coerceThinkingMode(raw.thinkingMode);
  if (thinkingMode) normalized.thinkingMode = thinkingMode;
  return Object.keys(normalized).length > 0 ? normalized : undefined;
}

export function normalizeChatTitleUiSettings(value: unknown): ChatTitleUiSettings | undefined {
  const raw = asRecord(value);
  if (!raw) return undefined;

  const normalized: ChatTitleUiSettings = {
    ...normalizeGenerationSelection(raw),
  };
  if (typeof raw.enabled === 'boolean') normalized.enabled = raw.enabled;
  return Object.keys(normalized).length > 0 ? normalized : undefined;
}

export function normalizeAgentSwitchCompactionUiSettings(
  value: unknown,
): AgentSwitchCompactionUiSettings | undefined {
  const raw = asRecord(value);
  if (!raw) return undefined;

  const normalized: AgentSwitchCompactionUiSettings = {
    ...normalizeGenerationSelection(raw),
  };
  if (typeof raw.enabled === 'boolean') normalized.enabled = raw.enabled;
  const contextWindowTokens = parseAgentSwitchContextWindowTokens(raw.contextWindowTokens);
  if (contextWindowTokens !== null) normalized.contextWindowTokens = contextWindowTokens;
  return Object.keys(normalized).length > 0 ? normalized : undefined;
}

function normalizeGenerationPromptTemplate(value: unknown): string | undefined {
  if (
    typeof value !== 'string'
    || value.length > GENERATION_PROMPT_TEMPLATE_MAX_LENGTH
  ) {
    return undefined;
  }
  return value;
}

export function normalizeCommitMessageUiSettings(
  value: unknown,
): CommitMessageUiSettings | undefined {
  const raw = asRecord(value);
  if (!raw) return undefined;

  const normalized: CommitMessageUiSettings = {
    ...normalizeGenerationSelection(raw),
  };
  const customPrompt = normalizeGenerationPromptTemplate(raw.customPrompt);
  if (customPrompt !== undefined) normalized.customPrompt = customPrompt;
  if (typeof raw.useCommonDirPrefix === 'boolean') {
    normalized.useCommonDirPrefix = raw.useCommonDirPrefix;
  }
  return Object.keys(normalized).length > 0 ? normalized : undefined;
}

export function normalizePromptRefinementUiSettings(
  value: unknown,
): PromptRefinementUiSettings | undefined {
  const raw = asRecord(value);
  if (!raw) return undefined;

  const normalized: PromptRefinementUiSettings = {
    ...normalizeGenerationSelection(raw),
  };
  const customPrompt = normalizeGenerationPromptTemplate(raw.customPrompt);
  if (customPrompt !== undefined) normalized.customPrompt = customPrompt;
  return Object.keys(normalized).length > 0 ? normalized : undefined;
}

export function normalizeTicketChatUiSettings(
  value: unknown,
): TicketChatUiSettings | undefined {
  const raw = asRecord(value);
  if (!raw || typeof raw.customPrompt !== 'string') return undefined;
  return { customPrompt: raw.customPrompt };
}

function normalizeAppIdentityUiSettings(value: unknown): AppIdentityUiSettings | undefined {
  const raw = asRecord(value);
  if (!raw || typeof raw.title !== 'string') return undefined;

  const title = raw.title.trim();
  if (!title || title.length > APP_TITLE_MAX_LENGTH) return undefined;
  return { title };
}

function normalizeEffectiveGenerationSelection(
  raw: Record<string, unknown>,
  normalized: EffectiveGenerationSelection,
): void {
  if (raw.executorId !== undefined) {
    const executorId = parseExecutorId(raw.executorId);
    if (!executorId) throw new Error('Invalid executor ID');
    normalized.executorId = executorId;
  }
  if (raw.apiProviderId !== undefined) normalized.apiProviderId = safeOptionalId(raw.apiProviderId);
  if (raw.modelEndpointId !== undefined) normalized.modelEndpointId = safeOptionalId(raw.modelEndpointId);
  if (raw.modelProtocol !== undefined) normalized.modelProtocol = safeOptionalProtocol(raw.modelProtocol);
}

function normalizeEffectivePromptGenerationExtras(
  raw: Record<string, unknown>,
  normalized: EffectivePromptGenerationExtras,
): void {
  normalizeEffectiveGenerationSelection(raw, normalized);
  const customPrompt = normalizeGenerationPromptTemplate(raw.customPrompt);
  if (customPrompt !== undefined) normalized.customPrompt = customPrompt;
}

function normalizeEffectiveCommitMessageExtras(
  raw: Record<string, unknown>,
  normalized: EffectiveCommitMessageExtras,
): void {
  normalizeEffectivePromptGenerationExtras(raw, normalized);
  if (typeof raw.useCommonDirPrefix === 'boolean') {
    normalized.useCommonDirPrefix = raw.useCommonDirPrefix;
  }
}

function normalizePromptRefinementUiEffectiveSettings(
  value: unknown,
): RemoteUiEffectiveSettings['promptRefinement'] | undefined {
  const raw = asRecord(value);
  if (!raw) return undefined;
  if (!isAgentId(raw.agentId)) return undefined;
  if (typeof raw.model !== 'string') return undefined;

  const normalized: NonNullable<RemoteUiEffectiveSettings['promptRefinement']> = {
    agentId: raw.agentId,
    model: raw.model,
    thinkingMode: normalizeThinkingMode(raw.thinkingMode),
  };
  normalizeEffectivePromptGenerationExtras(raw, normalized);
  return normalized;
}

function normalizeChatTitleUiEffectiveSettings(
  value: unknown,
): RemoteUiEffectiveSettings['chatTitle'] | undefined {
  const raw = asRecord(value);
  if (!raw) return undefined;
  if (typeof raw.enabled !== 'boolean') return undefined;
  if (!isAgentId(raw.agentId)) return undefined;
  if (typeof raw.model !== 'string') return undefined;

  const normalized: NonNullable<RemoteUiEffectiveSettings['chatTitle']> = {
    enabled: raw.enabled,
    agentId: raw.agentId,
    model: raw.model,
    thinkingMode: normalizeThinkingMode(raw.thinkingMode),
  };
  normalizeEffectiveGenerationSelection(raw, normalized);
  return normalized;
}

function normalizeAgentSwitchCompactionUiEffectiveSettings(
  value: unknown,
): RemoteUiEffectiveSettings['agentSwitchCompaction'] | undefined {
  const raw = asRecord(value);
  if (!raw) return undefined;
  if (typeof raw.enabled !== 'boolean') return undefined;
  if (!isAgentId(raw.agentId)) return undefined;
  if (typeof raw.model !== 'string') return undefined;
  const contextWindowTokens = parseAgentSwitchContextWindowTokens(raw.contextWindowTokens);
  if (contextWindowTokens === null) return undefined;

  const normalized: NonNullable<RemoteUiEffectiveSettings['agentSwitchCompaction']> = {
    enabled: raw.enabled,
    agentId: raw.agentId,
    model: raw.model,
    thinkingMode: normalizeThinkingMode(raw.thinkingMode),
    contextWindowTokens,
  };
  normalizeEffectiveGenerationSelection(raw, normalized);
  return normalized;
}

function normalizeCommitMessageUiEffectiveSettings(
  value: unknown,
): RemoteUiEffectiveSettings['commitMessage'] | undefined {
  const raw = asRecord(value);
  if (!raw) return undefined;
  if (!isAgentId(raw.agentId)) return undefined;
  if (typeof raw.model !== 'string') return undefined;

  const normalized: NonNullable<RemoteUiEffectiveSettings['commitMessage']> = {
    agentId: raw.agentId,
    model: raw.model,
    thinkingMode: normalizeThinkingMode(raw.thinkingMode),
  };
  normalizeEffectiveCommitMessageExtras(raw, normalized);
  return normalized;
}

function normalizeRemoteUiSettings(value: unknown): RemoteUiSettings | null {
  const raw = asRecord(value);
  if (!raw) return null;

  const normalized: RemoteUiSettings = {};
  if (raw.pinnedInsertPosition === 'top' || raw.pinnedInsertPosition === 'bottom') {
    normalized.pinnedInsertPosition = raw.pinnedInsertPosition;
  }

  if ('hiddenBashCommandPatterns' in raw) {
    const patterns = parseHiddenBashCommandPatterns(raw.hiddenBashCommandPatterns);
    if (patterns !== null) normalized.hiddenBashCommandPatterns = patterns;
  }

  const chatTitle = normalizeChatTitleUiSettings(raw.chatTitle);
  if (chatTitle) normalized.chatTitle = chatTitle;

  const agentSwitchCompaction = normalizeAgentSwitchCompactionUiSettings(raw.agentSwitchCompaction);
  if (agentSwitchCompaction) normalized.agentSwitchCompaction = agentSwitchCompaction;

  const commitMessage = normalizeCommitMessageUiSettings(raw.commitMessage);
  if (commitMessage) normalized.commitMessage = commitMessage;

  const promptRefinement = normalizePromptRefinementUiSettings(raw.promptRefinement);
  if (promptRefinement) normalized.promptRefinement = promptRefinement;

  const ticketChat = normalizeTicketChatUiSettings(raw.ticketChat);
  if (ticketChat) normalized.ticketChat = ticketChat;

  const appIdentity = normalizeAppIdentityUiSettings(raw.appIdentity);
  if (appIdentity) normalized.appIdentity = appIdentity;

  const notifications = asRecord(raw.notifications);
  if (notifications) {
    const telegramRaw = asRecord(notifications.telegram);
      if (telegramRaw) {
        const telegramSettings: TelegramNotificationSettings = {};
        if (typeof telegramRaw.enabled === 'boolean') {
          telegramSettings.enabled = telegramRaw.enabled;
        }
        if (Object.keys(telegramSettings).length > 0) {
          normalized.notifications = { telegram: telegramSettings };
        }
    }
  }

  return normalized;
}

function normalizeRemoteUiEffectiveSettings(value: unknown): RemoteUiEffectiveSettings | null {
  const raw = asRecord(value);
  if (!raw) return null;

  const normalized: RemoteUiEffectiveSettings = {};
  const chatTitle = normalizeChatTitleUiEffectiveSettings(raw.chatTitle);
  if (chatTitle) normalized.chatTitle = chatTitle;

  const compaction = normalizeAgentSwitchCompactionUiEffectiveSettings(raw.agentSwitchCompaction);
  if (compaction) normalized.agentSwitchCompaction = compaction;

  const commitMessage = normalizeCommitMessageUiEffectiveSettings(raw.commitMessage);
  if (commitMessage) normalized.commitMessage = commitMessage;

  const promptRefinement = normalizePromptRefinementUiEffectiveSettings(raw.promptRefinement);
  if (promptRefinement) normalized.promptRefinement = promptRefinement;

  return normalized;
}

export function normalizeEffectiveGenerationSettingsResponse(value: unknown): EffectiveGenerationSettingsResponse | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const settingsVersion = normalizeRemoteSettingsVersion(raw.settingsVersion);
  const effective = normalizeRemoteUiEffectiveSettings(raw.effective);
  return settingsVersion === null || !effective ? null : { settingsVersion, effective };
}

function normalizeRemotePathSettings(value: unknown): RemotePathSettings | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const pinnedProjectPaths = asStringArray(raw.pinnedProjectPaths);
  const browseStartPath = asString(raw.browseStartPath);
  const recentProjectPaths = asStringArray(raw.recentProjectPaths);
  if (!pinnedProjectPaths || browseStartPath === null || !recentProjectPaths) return null;
  const byExecutor = raw.byExecutor === undefined ? undefined : parseExecutorProjectPreferences(raw.byExecutor);
  if (byExecutor === null) return null;
  return { pinnedProjectPaths, browseStartPath, recentProjectPaths, ...(byExecutor ? { byExecutor } : {}) };
}

export function normalizeRemoteFeatureSettings(value: unknown): RemoteFeatureSettings {
  const raw = asRecord(value);
  const transcriptSearch = asRecord(raw?.transcriptSearch);
  const agentCommands = asRecord(raw?.agentCommands);
  const legacyChatIdDiscovery = asRecord(raw?.chatIdDiscovery);
  const chatIdDiscoveryEnabled = agentCommands
    ? agentCommands.chatIdDiscovery
    : legacyChatIdDiscovery?.enabled;
  return {
    transcriptSearch: {
      enabled: typeof transcriptSearch?.enabled === 'boolean'
        ? transcriptSearch.enabled
        : false,
    },
    agentCommands: {
      enabled: typeof agentCommands?.enabled === 'boolean'
        ? agentCommands.enabled
        : true,
      chatIdDiscovery: typeof chatIdDiscoveryEnabled === 'boolean'
        ? chatIdDiscoveryEnabled
        : true,
      sendMessage: typeof agentCommands?.sendMessage === 'boolean'
        ? agentCommands.sendMessage
        : true,
      startAgent: typeof agentCommands?.startAgent === 'boolean'
        ? agentCommands.startAgent
        : true,
      resumeAgent: typeof agentCommands?.resumeAgent === 'boolean'
        ? agentCommands.resumeAgent
        : true,
      schedule: typeof agentCommands?.schedule === 'boolean'
        ? agentCommands.schedule
        : true,
      tickets: typeof agentCommands?.tickets === 'boolean'
        ? agentCommands.tickets
        : true,
    },
  };
}

function normalizeRemoteSettingsVersion(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
    ? value
    : null;
}

function normalizeNullableString(value: unknown): string | null {
  return typeof value === 'string' ? value : null;
}

function normalizeRecentAgentSetting(value: unknown): RecentAgentSetting | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const model = asString(raw.model);
  if (!isAgentId(raw.agentId) || model === null || !model.trim()) return null;
  const executorId = parseExecutorId(raw.executorId);
  if (!executorId) return null;
  return {
    ...(raw.executorId === undefined ? {} : { executorId }),
    agentId: raw.agentId,
    model,
    apiProviderId: safeOptionalId(raw.apiProviderId),
    modelEndpointId: safeOptionalId(raw.modelEndpointId),
    modelProtocol: safeOptionalProtocol(raw.modelProtocol),
  };
}

function normalizeRecentAgentSettings(value: unknown): RecentAgentSetting[] | null {
  if (!Array.isArray(value)) return null;
  const normalized: RecentAgentSetting[] = [];
  for (const entry of value) {
    const recent = normalizeRecentAgentSetting(entry);
    if (!recent) return null;
    normalized.push(recent);
  }
  return normalized;
}

function normalizeExecutionDefaults(value: unknown): ExecutionDefaults | null {
  const raw = asRecord(value);
  if (!raw) return null;
  if (!isPermissionMode(raw.permissionMode)) return null;
  const thinkingMode = coerceThinkingMode(raw.thinkingMode);
  if (!thinkingMode) return null;
  const agentSettingsById = normalizeAgentSettingsById(raw.agentSettingsById);
  if (!agentSettingsById) return null;
  return {
    permissionMode: raw.permissionMode,
    thinkingMode,
    agentSettingsById,
  };
}

function normalizeExecutionDefaultsPatch(value: unknown): Partial<ExecutionDefaults> | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const patch: Partial<ExecutionDefaults> = {};
  if (raw.permissionMode !== undefined) {
    if (!isPermissionMode(raw.permissionMode)) return null;
    patch.permissionMode = raw.permissionMode;
  }
  if (raw.thinkingMode !== undefined) {
    const thinkingMode = coerceThinkingMode(raw.thinkingMode);
    if (!thinkingMode) return null;
    patch.thinkingMode = thinkingMode;
  }
  if (raw.agentSettingsById !== undefined) {
    const agentSettingsById = normalizeAgentSettingsById(raw.agentSettingsById);
    if (!agentSettingsById) return null;
    patch.agentSettingsById = agentSettingsById;
  }
  return patch;
}

function normalizeRemoteExecutionDefaults(value: unknown): RemoteExecutionDefaults | null {
  const raw = asRecord(value);
  if (!raw) return null;
  const global = normalizeExecutionDefaults(raw.global);
  const rawByAgent = asRecord(raw.byAgent);
  if (!global || !rawByAgent) return null;

  const byAgent: RemoteExecutionDefaults['byAgent'] = {};
  for (const [agentId, defaults] of Object.entries(rawByAgent)) {
    if (!isAgentId(agentId)) return null;
    const patch = normalizeExecutionDefaultsPatch(defaults);
    if (!patch) return null;
    byAgent[agentId] = patch;
  }

  return { global, byAgent };
}

export function defaultExecutionDefaults(): ExecutionDefaults {
  return {
    permissionMode: normalizePermissionMode(DEFAULT_PERMISSION_MODE),
    thinkingMode: normalizeThinkingMode(DEFAULT_THINKING_MODE),
    agentSettingsById: {},
  };
}

function normalizeAgentSettingsById(value: unknown): Record<string, AgentSettingsEnvelope> | null {
  return parseAgentSettingsById(value);
}

function normalizeRemoteTelegramStatus(value: unknown): RemoteTelegramStatus | null {
  const raw = asRecord(value);
  if (!raw) return null;
  if (typeof raw.botTokenAvailable !== 'boolean') return null;
  if (typeof raw.recipientLinked !== 'boolean') return null;
  if (typeof raw.pendingLink !== 'boolean') return null;

  const botUsername = normalizeNullableString(raw.botUsername);
  const botFirstName = normalizeNullableString(raw.botFirstName);
  const recipientUsername = normalizeNullableString(raw.recipientUsername);
  const recipientDisplayName = normalizeNullableString(raw.recipientDisplayName);
  const linkUrl = normalizeNullableString(raw.linkUrl);

  if (botUsername === null && raw.botUsername !== undefined && raw.botUsername !== null) return null;
  if (botFirstName === null && raw.botFirstName !== undefined && raw.botFirstName !== null) return null;
  if (recipientUsername === null && raw.recipientUsername !== undefined && raw.recipientUsername !== null) return null;
  if (recipientDisplayName === null && raw.recipientDisplayName !== undefined && raw.recipientDisplayName !== null) return null;
  if (linkUrl === null && raw.linkUrl !== undefined && raw.linkUrl !== null) return null;

  return {
    botTokenAvailable: raw.botTokenAvailable,
    botUsername,
    botFirstName,
    recipientUsername,
    recipientDisplayName,
    recipientLinked: raw.recipientLinked,
    pendingLink: raw.pendingLink,
    linkUrl,
  };
}

export function normalizeRemoteSettingsSnapshot(value: unknown): RemoteSettingsSnapshot | null {
  const raw = asRecord(value);
  if (!raw) return null;

  const version = normalizeRemoteSettingsVersion(raw.version);
  const features = normalizeRemoteFeatureSettings(raw.features);
  const ui = normalizeRemoteUiSettings(raw.ui);
  const uiEffective = normalizeRemoteUiEffectiveSettings(raw.uiEffective);
  const paths = normalizeRemotePathSettings(raw.paths);
  const pinnedChatIds = asStringArray(raw.pinnedChatIds);
  const projectBasePath = asString(raw.projectBasePath);
  const recentAgentSettings = normalizeRecentAgentSettings(raw.recentAgentSettings);
  const executionDefaults = normalizeRemoteExecutionDefaults(raw.executionDefaults);
  const telegram = normalizeRemoteTelegramStatus(raw.telegram);

  if (version === null) return null;
  if (!ui || !uiEffective || !paths || !pinnedChatIds) return null;
  if (projectBasePath === null || !recentAgentSettings || !executionDefaults) return null;
  if (!telegram) return null;

  return {
    version,
    features,
    ui,
    uiEffective,
    paths,
    pinnedChatIds,
    recentAgentSettings,
    executionDefaults,
    projectBasePath,
    telegram,
  };
}

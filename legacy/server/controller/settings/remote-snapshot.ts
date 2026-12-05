import {
  DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS,
  parseAgentSwitchContextWindowTokens,
} from '../../../../contract/handoff-sizing.js';
import {
  DEFAULT_REMOTE_FEATURE_SETTINGS,
  parseExecutorProjectPreferences,
  type EffectiveGenerationSettingsResponse,
  type RemoteSettingsSnapshot,
  type RemoteUiEffectiveSettings,
} from '../../../../contract/settings.js';
import type { TelegramPublicStatus, TelegramSettingsStore } from '../notifications/telegram-settings-store.js';
import { resolveSettingsGenerationContexts, type SettingsGenerationDiscovery } from './generation-config-source.ts';
import { resolveEffectiveGenerationUiConfig, resolveGenerationUiSnapshot } from './generation-effective.js';
import { normalizeUiSettings } from './settings-shared.js';
import { sortedPinnedProjectPaths } from './startup-recents.js';
import type { SettingsStore } from './store.js';
import type { UiSettings } from './types.js';

function asPlainObject(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

const emptyTelegramStatus: TelegramPublicStatus = {
  botTokenAvailable: false,
  botUsername: null,
  botFirstName: null,
  recipientUsername: null,
  recipientDisplayName: null,
  recipientLinked: false,
  pendingLink: false,
  linkUrl: null,
};

function resolveUntoggledGenerationUiConfig<
  T extends 'commitMessage' | 'promptRefinement',
>(
  input: Parameters<typeof resolveEffectiveGenerationUiConfig>[0],
): RemoteUiEffectiveSettings[T] {
  const effective = resolveGenerationUiSnapshot(input);
  if (!effective) return undefined;
  const config = { ...effective };
  delete (config as { enabled?: boolean }).enabled;
  return config as NonNullable<RemoteUiEffectiveSettings[T]>;
}

function projectGenerationSettings(
  ui: UiSettings,
  [chatTitleContext, compactionContext, commitMessageContext, promptRefinementContext]:
    Awaited<ReturnType<typeof resolveSettingsGenerationContexts>>,
): RemoteUiEffectiveSettings {
  const persistedCompaction = asPlainObject(ui?.agentSwitchCompaction);
  const effectiveCompaction = resolveGenerationUiSnapshot({
    persisted: persistedCompaction,
    ...compactionContext,
  });
  return {
    chatTitle: resolveGenerationUiSnapshot({
      persisted: asPlainObject(ui?.chatTitle),
      ...chatTitleContext,
    }),
    agentSwitchCompaction: effectiveCompaction ? {
      ...effectiveCompaction,
      enabled: persistedCompaction.enabled === true,
      contextWindowTokens:
        parseAgentSwitchContextWindowTokens(effectiveCompaction.contextWindowTokens)
        ?? DEFAULT_HANDOFF_CONTEXT_WINDOW_TOKENS,
    } : undefined,
    commitMessage: resolveUntoggledGenerationUiConfig<'commitMessage'>({
      persisted: asPlainObject(ui?.commitMessage),
      ...commitMessageContext,
    }),
    promptRefinement: resolveUntoggledGenerationUiConfig<'promptRefinement'>({
      persisted: asPlainObject(ui?.promptRefinement),
      ...promptRefinementContext,
    }),
  };
}

export async function readEffectiveGenerationSettings(
  settings: Pick<SettingsStore, 'getUiSettings' | 'getRemoteSettingsVersion'>,
  agents: SettingsGenerationDiscovery,
): Promise<EffectiveGenerationSettingsResponse> {
  const settingsVersion = settings.getRemoteSettingsVersion();
  const ui = normalizeUiSettings(settings.getUiSettings());
  const contexts = await resolveSettingsGenerationContexts(agents, ui);
  return { settingsVersion, effective: projectGenerationSettings(ui, contexts) };
}

export async function buildRemoteSettingsSnapshot({
  settings,
  agents,
  telegramSettings,
  projectBasePath,
}: {
  settings: SettingsStore;
  agents: SettingsGenerationDiscovery;
  telegramSettings?: TelegramSettingsStore | null;
  projectBasePath: string;
}): Promise<RemoteSettingsSnapshot> {
  const settingsSource = settings.getRemoteSettingsSnapshotSource();
  const version = settingsSource.version;
  const features = settingsSource.features ?? structuredClone(DEFAULT_REMOTE_FEATURE_SETTINGS);
  const ui = normalizeUiSettings(settingsSource.ui);
  const paths = settingsSource.paths;
  const pinnedChatIds = settingsSource.pinnedChatIds;
  const recentAgentSettings = settingsSource.recentAgentSettings;
  const executionDefaults = settingsSource.executionDefaults;
  const contexts = await resolveSettingsGenerationContexts(agents, ui);
  const uiEffective = projectGenerationSettings(ui, contexts);
  return {
    version,
    features,
    ui: asPlainObject(ui),
    uiEffective,
    paths: {
      pinnedProjectPaths: sortedPinnedProjectPaths(paths?.pinnedProjectPaths),
      browseStartPath: typeof paths?.browseStartPath === 'string' ? paths.browseStartPath : '',
      recentProjectPaths: Array.isArray(paths?.recentProjectPaths)
        ? paths.recentProjectPaths.filter((entry): entry is string => typeof entry === 'string')
        : [],
      ...(paths?.byExecutor === undefined ? {} : { byExecutor: parseExecutorProjectPreferences(paths.byExecutor) ?? {} }),
    },
    pinnedChatIds: Array.isArray(pinnedChatIds) ? pinnedChatIds : [],
    recentAgentSettings,
    executionDefaults,
    projectBasePath,
    telegram: telegramSettings?.getPublicStatus?.() ?? emptyTelegramStatus,
  };
}

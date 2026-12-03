import crypto from 'node:crypto';
import { promises as fs } from 'node:fs';
import path from 'node:path';
import type { AgentSettingsEnvelope } from '@garcon/contract/agent-integration';
import type { AgentIntegration, AgentLegacySettingsScope } from '@garcon/server-agent-interface';
import { isRecord, type JsonObject, type JsonValue } from '@garcon/contract/json';
import type { IntegrationRegistry } from '../../runtime/agents/integration-registry.js';
import { normalizeSupportedThinkingMode } from '../../../../contract/execution-defaults.js';
import { GENERATION_UI_SETTING_KEYS } from '../../../../contract/settings.js';
import { createLogger } from '../../common/log.js';
import { parseStoredJson } from '../../common/stored-json.js';

const LEGACY_MIGRATION_ID = 'agent-integration-v1';
const SETTINGS_REFRESH_MIGRATION_ID = 'agent-integration-settings-v2';
const EXECUTION_MODE_REFRESH_MIGRATION_ID = 'agent-execution-mode-settings-v1';
const CHAT_SCHEMA_VERSION = 3;
const logger = createLogger('agents:core-record-migration');
const CORE_RECORD_PATHS = new Set([
  'agent-ownership-journal.json',
  'chats.json',
  'project-settings.json',
  'scheduled-prompts.json',
]);

interface MigrationFile {
  readonly relativePath: string;
  readonly existed: boolean;
  readonly backupSha256: string | null;
  readonly targetSha256: string;
}

interface MigrationManifest {
  readonly id: string;
  readonly state: 'prepared' | 'committing' | 'committed';
  readonly files: readonly MigrationFile[];
}

export async function migrateAgentIntegrationCoreRecords(options: {
  workspaceDir: string;
  integrations: IntegrationRegistry;
  signal?: AbortSignal;
}): Promise<void> {
  await migrateCoreRecords(options, 'legacy');
}

export async function refreshAgentIntegrationCoreRecords(options: {
  workspaceDir: string;
  integrations: IntegrationRegistry;
  signal?: AbortSignal;
}): Promise<void> {
  await migrateCoreRecords(options, 'settings-refresh');
}

export async function refreshAgentExecutionModeCoreRecords(options: {
  workspaceDir: string;
  integrations: IntegrationRegistry;
  signal?: AbortSignal;
}): Promise<void> {
  await migrateCoreRecords(options, 'execution-mode-refresh');
}

async function migrateCoreRecords(
  options: {
    workspaceDir: string;
    integrations: IntegrationRegistry;
    signal?: AbortSignal;
  },
  migrationKind: 'legacy' | 'settings-refresh' | 'execution-mode-refresh',
): Promise<void> {
  const signal = options.signal ?? new AbortController().signal;
  const refreshSettings = migrationKind !== 'legacy';
  const migrationId = migrationKind === 'legacy'
    ? LEGACY_MIGRATION_ID
    : migrationKind === 'settings-refresh'
      ? SETTINGS_REFRESH_MIGRATION_ID
      : EXECUTION_MODE_REFRESH_MIGRATION_ID;
  const journalDir = path.join(options.workspaceDir, 'migration-journals', migrationId);
  await recoverCoreRecordMigration(options.workspaceDir, journalDir, migrationId);
  const targets = await createMigrationTargets(
    options.workspaceDir,
    options.integrations,
    signal,
    refreshSettings,
  );
  if (targets.length === 0) return;

  await fs.mkdir(journalDir, { recursive: true });
  const files: MigrationFile[] = [];
  for (const target of targets) {
    signal.throwIfAborted();
    const backupPath = journalPath(journalDir, 'backup', target.relativePath);
    const stagedPath = journalPath(journalDir, 'target', target.relativePath);
    await fs.mkdir(path.dirname(stagedPath), { recursive: true });
    await fs.mkdir(path.dirname(backupPath), { recursive: true });
    const original = await fs.readFile(path.join(options.workspaceDir, target.relativePath)).catch((error) => {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null;
      throw error;
    });
    if (original) await writeDurable(backupPath, original);
    const encoded = Buffer.from(`${JSON.stringify(target.value, null, 2)}\n`);
    await writeDurable(stagedPath, encoded);
    files.push({
      relativePath: target.relativePath,
      existed: original !== null,
      backupSha256: original ? sha256(original) : null,
      targetSha256: sha256(encoded),
    });
  }
  await fsyncDirectory(journalDir);
  await writeManifest(journalDir, { id: migrationId, state: 'prepared', files });
  await writeManifest(journalDir, { id: migrationId, state: 'committing', files });
  await applyStagedTargets(options.workspaceDir, journalDir, files);
  await writeManifest(journalDir, { id: migrationId, state: 'committed', files });
}

async function recoverCoreRecordMigration(
  workspaceDir: string,
  journalDir: string,
  migrationId: string,
): Promise<void> {
  const manifest = await readManifest(journalDir, migrationId);
  if (!manifest) return;
  if (manifest.state === 'committed') return;
  if (manifest.state === 'prepared') {
    await fs.rm(journalDir, { recursive: true, force: true });
    await fsyncDirectory(path.dirname(journalDir));
    return;
  }
  await applyStagedTargets(workspaceDir, journalDir, manifest.files);
  await writeManifest(journalDir, { ...manifest, state: 'committed' });
}

async function createMigrationTargets(
  workspaceDir: string,
  integrations: IntegrationRegistry,
  signal: AbortSignal,
  refreshSettings: boolean,
): Promise<Array<{ relativePath: string; value: JsonValue }>> {
  const targets: Array<{ relativePath: string; value: JsonValue }> = [];
  const chats = await readJson(path.join(workspaceDir, 'chats.json'));
  if (isRecord(chats) && isRecord(chats.sessions) && (refreshSettings || needsChatMigration(chats))) {
    const sessions: Record<string, JsonValue> = {};
    for (const [chatId, value] of Object.entries(chats.sessions)) {
      signal.throwIfAborted();
      if (!isRecord(value)) throw new Error(`Invalid chat registry entry for ${chatId}`);
      if (value.executorId != null && value.executorId !== 'local') {
        sessions[chatId] = value;
        continue;
      }
      const agentId = stringValue(value.agentId) ?? stringValue(value.provider);
      if (!agentId) throw new Error(`Chat ${chatId} has no integration ID`);
      const integration = integrations.get(agentId);
      if (!integration) {
        logger.warn(
          `Unknown agent integration "${agentId}" in saved chat "${chatId}"; preserving the record.`,
        );
        const agentSettingsById = await migrateInstalledChatSettingsBestEffort(
          integrations,
          chatId,
          agentId,
          value.agentSettingsById,
          signal,
        );
        // Preserves legacy fields through this migration ladder; completed ladders do not rerun automatically.
        sessions[chatId] = {
          ...value,
          agentId,
          agentSessionId: stringValue(value.agentSessionId)
            ?? stringValue(value.providerSessionId),
          nativeSession: value.nativeSession ?? null,
          agentSettingsById,
          agentOwnershipEpoch: stringValue(value.agentOwnershipEpoch) ?? crypto.randomUUID(),
        };
        continue;
      }
      const projectPath = stringValue(value.projectPath) ?? '';
      const model = await integration.migration.translateLegacyModel({
        scope: { kind: 'chat', recordId: chatId, selectedAgentId: agentId },
        model: stringValue(value.model) ?? '',
        signal,
      });
      const agentSessionId = stringValue(value.agentSessionId)
        ?? stringValue(value.providerSessionId);
      const shouldTranslateNativeSession = !refreshSettings && (
        chats.version !== CHAT_SCHEMA_VERSION
        || 'provider' in value
        || 'providerSessionId' in value
        || 'nativePath' in value
      );
      const nativeSession = shouldTranslateNativeSession
        ? await integration.migration.translateLegacyNativeSession({
            chatId,
            projectPath,
            model,
            agentSessionId,
            legacyNativePath: stringValue(value.nativePath),
            legacyValues: value,
            signal,
          })
        : value.nativeSession ?? null;
      assertNativeSessionOwner(agentId, nativeSession);
      const agentSettingsById = await translateSettings(
        integrations,
        { kind: 'chat', recordId: chatId, selectedAgentId: agentId },
        value,
        signal,
      );
      sessions[chatId] = withoutKeys({
        ...value,
        agentId,
        model,
        thinkingMode: normalizeSupportedThinkingMode(
          value.thinkingMode,
          integration.descriptor.supportedThinkingModes,
        ),
        agentSessionId,
        nativeSession: asJsonValue(nativeSession),
        agentSettingsById,
        agentOwnershipEpoch: stringValue(value.agentOwnershipEpoch) ?? crypto.randomUUID(),
      }, [
        'provider',
        'providerSessionId',
        'nativePath',
        'claudeThinkingMode',
        'ampAgentMode',
      ]);
    }
    targets.push({
      relativePath: 'chats.json',
      value: {
        ...chats,
        version: refreshSettings ? chats.version : CHAT_SCHEMA_VERSION,
        sessions,
      },
    });
  }

  const settings = await readJson(path.join(workspaceDir, 'project-settings.json'));
  if (isRecord(settings) && (refreshSettings || needsSettingsMigration(settings))) {
    const executionDefaults = isRecord(settings.executionDefaults) ? settings.executionDefaults : {};
    const global = isRecord(executionDefaults.global) ? executionDefaults.global : {};
    const legacyRootDefaults = legacyRootExecutionDefaults(settings);
    const migratedGlobal = await migrateExecutionDefaults(
      integrations,
      { ...legacyRootDefaults, ...global },
      { kind: 'execution-defaults', recordId: 'global', selectedAgentId: null },
      signal,
    );
    const byAgent: Record<string, JsonValue> = {};
    const rawByAgent = isRecord(executionDefaults.byAgent) ? executionDefaults.byAgent : {};
    const legacyAgentId = stringValue(settings.lastAgentId);
    const agentIds = new Set([
      ...Object.keys(rawByAgent),
      ...(legacyAgentId ? [legacyAgentId] : []),
    ]);
    for (const agentId of agentIds) {
      const value = rawByAgent[agentId];
      if (!isRecord(value)) continue;
      byAgent[agentId] = await migrateExecutionDefaults(
        integrations,
        agentId === legacyAgentId ? { ...legacyRootDefaults, ...value } : value,
        { kind: 'execution-defaults', recordId: agentId, selectedAgentId: agentId },
        signal,
      );
    }
    if (legacyAgentId && !isRecord(rawByAgent[legacyAgentId])) {
      byAgent[legacyAgentId] = await migrateExecutionDefaults(
        integrations,
        legacyRootDefaults,
        { kind: 'execution-defaults', recordId: legacyAgentId, selectedAgentId: legacyAgentId },
        signal,
      );
    }
    const recentAgentSettings = await migrateRecentAgentSettings(
      integrations,
      settings.recentAgentSettings,
      signal,
    );
    const ui = normalizeGenerationUiThinkingModes(integrations, settings.ui);
    targets.push({
      relativePath: 'project-settings.json',
      value: withoutKeys({
        ...settings,
        ...(ui ? { ui } : {}),
        recentAgentSettings,
        executionDefaults: { global: migratedGlobal, byAgent },
      }, [
        'lastPermissionMode',
        'lastThinkingMode',
        'lastClaudeThinkingMode',
        'lastAmpAgentMode',
      ]),
    });
  }

  if (refreshSettings) {
    const ownershipJournal = await readJson(path.join(workspaceDir, 'agent-ownership-journal.json'));
    if (isRecord(ownershipJournal) && Array.isArray(ownershipJournal.ownershipIntents)) {
      const ownershipIntents: JsonValue[] = [];
      for (const candidate of ownershipJournal.ownershipIntents) {
        signal.throwIfAborted();
        if (!isRecord(candidate) || candidate.kind !== 'handoff') {
          ownershipIntents.push(candidate as JsonValue);
          continue;
        }
        ownershipIntents.push(await migrateHandoffIntent(
          integrations,
          candidate as JsonObject,
          signal,
        ));
      }
      targets.push({
        relativePath: 'agent-ownership-journal.json',
        value: { ...ownershipJournal, ownershipIntents },
      });
    }
  }

  const scheduled = await readJson(path.join(workspaceDir, 'scheduled-prompts.json'));
  if (isRecord(scheduled) && Array.isArray(scheduled.prompts)) {
    let changed = false;
    const prompts: JsonValue[] = [];
    const scheduledPrompts: readonly JsonValue[] = scheduled.prompts;
    for (const candidate of scheduledPrompts) {
      if (!isRecord(candidate) || !isRecord(candidate.target) || candidate.target.type !== 'new-chat') {
        prompts.push(candidate as JsonValue);
        continue;
      }
      const target = candidate.target;
      if (target.executorId != null && target.executorId !== 'local') {
        prompts.push(candidate);
        continue;
      }
      const hasLegacySettings = 'claudeThinkingMode' in target || 'ampAgentMode' in target;
      if (!refreshSettings && isRecord(target.agentSettingsById) && !hasLegacySettings) {
        prompts.push(candidate);
        continue;
      }
      const agentId = stringValue(target.agentId);
      if (!agentId) throw new Error(`Scheduled prompt ${String(candidate.id)} has no integration ID`);
      const integration = integrations.get(agentId);
      if (!integration) {
        logger.warn(
          `Unknown agent integration "${agentId}" in scheduled prompt "${String(candidate.id)}"; preserving the record.`,
        );
        if (isRecord(target.agentSettingsById)) {
          prompts.push(candidate);
        } else {
          prompts.push({
            ...candidate,
            target: { ...target, agentSettingsById: {} },
          });
          changed = true;
        }
        continue;
      }
      const model = await integration.migration.translateLegacyModel({
        scope: { kind: 'scheduled-prompt', recordId: String(candidate.id), selectedAgentId: agentId },
        model: stringValue(target.model) ?? '',
        signal,
      });
      const agentSettingsById = await translateSettings(
        integrations,
        { kind: 'scheduled-prompt', recordId: String(candidate.id), selectedAgentId: agentId },
        target,
        signal,
      );
      prompts.push({
        ...candidate,
        target: withoutKeys({
          ...target,
          model,
          thinkingMode: normalizeSupportedThinkingMode(
            target.thinkingMode,
            integration.descriptor.supportedThinkingModes,
          ),
          agentSettingsById,
        }, ['claudeThinkingMode', 'ampAgentMode']),
      });
      changed = true;
    }
    if (changed) targets.push({
      relativePath: 'scheduled-prompts.json',
      value: { ...scheduled, prompts },
    });
  }
  return targets;
}

function normalizeGenerationUiThinkingModes(
  integrations: IntegrationRegistry,
  raw: JsonValue | undefined,
): JsonObject | null {
  if (!isRecord(raw)) return null;
  const ui: Record<string, JsonValue> = { ...raw };
  for (const key of GENERATION_UI_SETTING_KEYS) {
    const selection = raw[key];
    if (!isRecord(selection) || !Object.hasOwn(selection, 'thinkingMode')) continue;
    if (selection.executorId != null && selection.executorId !== 'local') continue;
    const agentId = stringValue(selection.agentId);
    const integration = agentId ? integrations.get(agentId) : null;
    if (!integration) continue;
    ui[key] = {
      ...selection,
      thinkingMode: normalizeSupportedThinkingMode(
        selection.thinkingMode,
        integration.descriptor.supportedThinkingModes,
      ),
    };
  }
  return ui;
}

async function migrateRecentAgentSettings(
  integrations: IntegrationRegistry,
  raw: JsonValue | undefined,
  signal: AbortSignal,
): Promise<JsonValue> {
  if (!Array.isArray(raw)) return raw ?? [];
  const result: JsonValue[] = [];
  for (const [index, candidate] of raw.entries()) {
    signal.throwIfAborted();
    if (!isRecord(candidate)) {
      result.push(candidate as JsonValue);
      continue;
    }
    if (candidate.executorId != null && candidate.executorId !== 'local') {
      result.push(asJsonValue(candidate));
      continue;
    }
    const agentId = stringValue(asJsonValue(candidate.agentId));
    const model = stringValue(asJsonValue(candidate.model));
    const integration = agentId
      ? integrations.list().find((entry) => entry.descriptor.id === agentId)
      : null;
    if (!agentId || model === null || !integration) {
      result.push(asJsonValue(candidate));
      continue;
    }
    result.push({
      ...candidate,
      model: await integration.migration.translateLegacyModel({
        scope: { kind: 'recent-agent-setting', recordId: String(index), selectedAgentId: agentId },
        model,
        signal,
      }),
    });
  }
  return result;
}

async function migrateHandoffIntent(
  integrations: IntegrationRegistry,
  intent: JsonObject,
  signal: AbortSignal,
): Promise<JsonObject> {
  if (!isRecord(intent.target) || !isRecord(intent.target.execution)) {
    throw new Error(`Invalid handoff intent ${String(intent.operationId)}`);
  }
  const execution = intent.target.execution;
  if (execution.executorId != null && execution.executorId !== 'local') return intent;
  const agentId = stringValue(execution.agentId);
  const model = stringValue(execution.model);
  if (!agentId || model === null) {
    throw new Error(`Invalid handoff target ${String(intent.operationId)}`);
  }
  const integration = integrations.get(agentId);
  if (!integration) {
    logger.warn(
      `Unknown agent integration "${agentId}" in handoff intent "${String(intent.operationId)}"; preserving the record.`,
    );
    return intent;
  }
  const migratedSettings = await integration.settings.migrate(
    parseSettingsEnvelope(agentId, asJsonValue(execution.agentSettings)),
  );
  const agentSettings = integration.settings.parse(migratedSettings);
  assertSettingsOwner(agentId, agentSettings);
  return {
    ...intent,
    target: {
      ...intent.target,
      execution: {
        ...execution,
        model: await integration.migration.translateLegacyModel({
          scope: { kind: 'handoff', recordId: String(intent.operationId), selectedAgentId: agentId },
          model,
          signal,
        }),
        thinkingMode: normalizeSupportedThinkingMode(
          execution.thinkingMode,
          integration.descriptor.supportedThinkingModes,
        ),
        agentSettings: asJsonValue(agentSettings),
      },
    },
  };
}

async function migrateExecutionDefaults(
  integrations: IntegrationRegistry,
  raw: JsonObject,
  scope: Parameters<typeof translateSettings>[1],
  signal: AbortSignal,
): Promise<JsonObject> {
  const selectedIntegration = scope.selectedAgentId
    ? integrations.get(scope.selectedAgentId)
    : null;
  if (scope.selectedAgentId && !selectedIntegration) {
    logger.warn(
      `Unknown agent integration "${scope.selectedAgentId}" in saved execution defaults; preserving its settings.`,
    );
  }
  const thinkingModePatch: JsonObject = selectedIntegration && Object.hasOwn(raw, 'thinkingMode')
    ? {
        thinkingMode: normalizeSupportedThinkingMode(
          raw.thinkingMode,
          selectedIntegration.descriptor.supportedThinkingModes,
        ),
      }
    : {};
  return withoutKeys({
    ...raw,
    ...thinkingModePatch,
    agentSettingsById: await translateSettings(integrations, scope, raw, signal),
  }, ['claudeThinkingMode', 'ampAgentMode']);
}

async function translateSettings(
  integrations: IntegrationRegistry,
  scope: AgentLegacySettingsScope,
  legacyValues: JsonObject,
  signal: AbortSignal,
): Promise<JsonObject> {
  const existingById = isRecord(legacyValues.agentSettingsById)
    ? legacyValues.agentSettingsById
    : {};
  const result: Record<string, JsonValue> = {};
  for (const [agentId, value] of Object.entries(existingById)) {
    result[agentId] = asJsonValue(parseSettingsEnvelope(agentId, value));
  }
  for (const integration of integrations.list()) {
    signal.throwIfAborted();
    const agentId = integration.descriptor.id;
    const translated = await integration.migration.translateLegacySettings({ scope, legacyValues, signal });
    const existing = result[agentId];
    if (existing) {
      result[agentId] = await migrateSettingsEnvelope(integration, agentId, existing);
      continue;
    }
    if (!translated) continue;
    const parsed = integration.settings.parse(translated);
    assertSettingsOwner(agentId, parsed);
    result[agentId] = asJsonValue(parsed);
  }
  return result;
}

async function migrateInstalledChatSettingsBestEffort(
  integrations: IntegrationRegistry,
  chatId: string,
  unknownAgentId: string,
  rawSettingsById: JsonValue | undefined,
  signal: AbortSignal,
): Promise<JsonObject> {
  if (!isRecord(rawSettingsById)) return {};
  const result = { ...rawSettingsById };
  for (const integration of integrations.list()) {
    signal.throwIfAborted();
    const agentId = integration.descriptor.id;
    if (!Object.hasOwn(rawSettingsById, agentId)) continue;
    try {
      result[agentId] = await migrateSettingsEnvelope(
        integration,
        agentId,
        asJsonValue(rawSettingsById[agentId]),
      );
    } catch (error) {
      logger.warn(
        `Failed to migrate settings for installed agent integration "${agentId}" in saved chat "${chatId}" owned by unknown integration "${unknownAgentId}"; preserving the original envelope.`,
        error,
      );
    }
  }
  return result;
}

async function migrateSettingsEnvelope(
  integration: AgentIntegration,
  agentId: string,
  existing: JsonValue,
): Promise<JsonValue> {
  const migrated = await integration.settings.migrate(parseSettingsEnvelope(agentId, existing));
  const parsed = integration.settings.parse(migrated);
  assertSettingsOwner(agentId, parsed);
  return asJsonValue(parsed);
}

function parseSettingsEnvelope(agentId: string, value: JsonValue): AgentSettingsEnvelope {
  if (
    !isRecord(value)
    || value.ownerId !== agentId
    || typeof value.schemaVersion !== 'number'
    || !Number.isSafeInteger(value.schemaVersion)
    || value.schemaVersion < 1
    || !isRecord(value.values)
  ) {
    throw new Error(`Invalid settings envelope for integration ${agentId}`);
  }
  return {
    ownerId: value.ownerId,
    schemaVersion: value.schemaVersion,
    values: value.values,
  };
}

function assertSettingsOwner(agentId: string, envelope: AgentSettingsEnvelope): void {
  if (envelope.ownerId !== agentId) {
    throw new Error(`Integration ${agentId} returned settings owned by ${envelope.ownerId}`);
  }
}

function needsSettingsMigration(settings: JsonObject): boolean {
  const execution = isRecord(settings.executionDefaults) ? settings.executionDefaults : {};
  const records = [
    isRecord(execution.global) ? execution.global : {},
    ...Object.values(isRecord(execution.byAgent) ? execution.byAgent : {})
      .filter((value): value is JsonObject => isRecord(value)),
  ];
  return [
    'lastPermissionMode',
    'lastThinkingMode',
    'lastClaudeThinkingMode',
    'lastAmpAgentMode',
  ].some((key) => key in settings) || records.some((record) => (
    !isRecord(record.agentSettingsById)
    || 'claudeThinkingMode' in record
    || 'ampAgentMode' in record
  ));
}

function legacyRootExecutionDefaults(settings: JsonObject): JsonObject {
  const defaults: Record<string, JsonValue> = {};
  const keys = [
    ['lastPermissionMode', 'permissionMode'],
    ['lastThinkingMode', 'thinkingMode'],
    ['lastClaudeThinkingMode', 'claudeThinkingMode'],
    ['lastAmpAgentMode', 'ampAgentMode'],
  ] as const;
  for (const [legacyKey, targetKey] of keys) {
    if (legacyKey in settings) defaults[targetKey] = settings[legacyKey];
  }
  return defaults;
}

function needsChatMigration(chats: JsonObject): boolean {
  if (chats.version !== CHAT_SCHEMA_VERSION || !isRecord(chats.sessions)) return true;
  return Object.values(chats.sessions).some((candidate) => isRecord(candidate) && (
    'provider' in candidate
    || 'providerSessionId' in candidate
    || 'nativePath' in candidate
    || 'claudeThinkingMode' in candidate
    || 'ampAgentMode' in candidate
    || !isRecord(candidate.agentSettingsById)
    || typeof candidate.agentOwnershipEpoch !== 'string'
  ));
}

function assertNativeSessionOwner(agentId: string, value: unknown): void {
  if (value === null) return;
  if (
    !isRecord(value)
    || value.ownerId !== agentId
    || typeof value.schemaVersion !== 'number'
    || !Number.isSafeInteger(value.schemaVersion)
    || value.schemaVersion < 1
    || !isRecord(value.value)
  ) {
    throw new Error(`Integration ${agentId} returned an invalid native session reference`);
  }
}

async function applyStagedTargets(
  workspaceDir: string,
  journalDir: string,
  files: readonly MigrationFile[],
): Promise<void> {
  for (const file of files) {
    const staged = await fs.readFile(journalPath(journalDir, 'target', file.relativePath));
    if (sha256(staged) !== file.targetSha256) {
      throw new Error(`Core migration target checksum mismatch: ${file.relativePath}`);
    }
    await replaceDurable(path.join(workspaceDir, file.relativePath), staged);
  }
}

async function readJson(filePath: string): Promise<JsonValue | null> {
  try {
    return parseStoredJson(await fs.readFile(filePath, 'utf8'), path.basename(filePath)) as JsonValue;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null;
    throw error;
  }
}

function withoutKeys(value: JsonObject, keys: readonly string[]): JsonObject {
  const result = { ...value };
  for (const key of keys) delete result[key];
  return result;
}

function stringValue(value: JsonValue | undefined): string | null {
  return typeof value === 'string' && value ? value : null;
}

function journalPath(journalDir: string, kind: 'backup' | 'target', relativePath: string): string {
  return path.join(journalDir, kind, relativePath);
}

async function writeManifest(journalDir: string, manifest: MigrationManifest): Promise<void> {
  await replaceDurable(
    path.join(journalDir, 'manifest.json'),
    Buffer.from(`${JSON.stringify(manifest, null, 2)}\n`),
  );
}

async function readManifest(journalDir: string, migrationId: string): Promise<MigrationManifest | null> {
  try {
    const value = parseStoredJson(await fs.readFile(path.join(journalDir, 'manifest.json'), 'utf8'), 'Core record migration manifest');
    return parseManifest(value, migrationId);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null;
    throw error;
  }
}

async function writeDurable(filePath: string, contents: Uint8Array): Promise<void> {
  await fs.mkdir(path.dirname(filePath), { recursive: true });
  const handle = await fs.open(filePath, 'w', 0o600);
  try {
    await handle.writeFile(contents);
    await handle.sync();
  } finally {
    await handle.close();
  }
  await fsyncDirectory(path.dirname(filePath));
}

async function replaceDurable(filePath: string, contents: Uint8Array): Promise<void> {
  await fs.mkdir(path.dirname(filePath), { recursive: true });
  const temporary = `${filePath}.${crypto.randomUUID()}.tmp`;
  await writeDurable(temporary, contents);
  await fs.rename(temporary, filePath);
  await fsyncDirectory(path.dirname(filePath));
}

async function fsyncDirectory(directory: string): Promise<void> {
  const handle = await fs.open(directory, 'r');
  try {
    await handle.sync();
  } finally {
    await handle.close();
  }
}

function sha256(value: Uint8Array): string {
  return crypto.createHash('sha256').update(value).digest('hex');
}

function asJsonValue(value: unknown): JsonValue {
  return value as JsonValue;
}

function parseManifest(value: unknown, migrationId: string): MigrationManifest {
  if (!isRecord(value) || value.id !== migrationId || !['prepared', 'committing', 'committed'].includes(String(value.state))) {
    throw new Error('Invalid core migration manifest');
  }
  if (!Array.isArray(value.files)) throw new Error('Invalid core migration manifest');
  const seen = new Set<string>();
  const files: MigrationFile[] = value.files.map((candidate) => {
    if (!isRecord(candidate)) throw new Error('Invalid core migration manifest');
    const relativePath = typeof candidate.relativePath === 'string' ? candidate.relativePath : '';
    if (!CORE_RECORD_PATHS.has(relativePath) || seen.has(relativePath)) {
      throw new Error(`Invalid core migration path: ${relativePath}`);
    }
    seen.add(relativePath);
    const existed = candidate.existed;
    const backupSha256 = candidate.backupSha256;
    const targetSha256 = candidate.targetSha256;
    if (
      typeof existed !== 'boolean'
      || !(backupSha256 === null || isSha256(backupSha256))
      || !isSha256(targetSha256)
      || (existed !== (backupSha256 !== null))
    ) {
      throw new Error(`Invalid core migration metadata: ${relativePath}`);
    }
    return { relativePath, existed, backupSha256, targetSha256 };
  });
  return {
    id: migrationId,
    state: value.state as MigrationManifest['state'],
    files,
  };
}

function isSha256(value: unknown): value is string {
  return typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
}

import { mkdir, readdir, rename, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { AgentSettingsEnvelope } from '../../contract/agent-integration.js';
import type {
  AgentRunCommandRequest,
  StartChatCommandRequest,
} from '../../contract/chat-command-contracts.js';
import type { PermissionMode } from '../../contract/chat-modes.js';
import type { RemoteSettingsSnapshot } from '../../contract/settings.js';
import type { SettingsChangedMessage } from '../../contract/ws-events.js';
import { FakeGeminiModel, FAKE_GEMINI_API_KEY } from './fake-gemini-model.js';
import type { GarconTestClient } from './garcon-client.js';
import type { IntegrationDirectories } from './integration-fixture.js';
import { waitForPersistedNativeSession } from './persisted-chat.js';

export const ANTIGRAVITY_TEST_MODEL = 'gemini-3.1-pro-low';
export const ANTIGRAVITY_TEST_ALTERNATE_MODEL = 'gemini-3.1-pro-high';

const SYSTEM_PATH = '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin';

const ANTIGRAVITY_AGENT_SETTINGS: AgentSettingsEnvelope = {
  ownerId: 'antigravity',
  schemaVersion: 1,
  values: {},
};

export const ANTIGRAVITY_BINARY = process.env.ANTIGRAVITY_BIN ?? '';

export async function waitForScriptedFixtureSettings(client: GarconTestClient): Promise<void> {
  const { version } = await client.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
  await client.waitForEvent((event): event is SettingsChangedMessage =>
    event.type === 'settings-changed' && event.settings.version === version,
  'the scripted fixture settings');
}

export interface ScriptedAntigravityTestEnvironment {
  readonly model: FakeGeminiModel;
  readonly serverEnvironment: Record<string, string>;
  prepareWorkspace(directories: IntegrationDirectories): Promise<void>;
  dispose(): void;
}

const UPDATER_SPAWN_LOG = 'Spawned background update process';

export async function antigravityUpdaterSpawns(directories: IntegrationDirectories): Promise<number> {
  const logDir = join(directories.home, '.gemini', 'antigravity-cli', 'log');
  const names = await readdir(logDir);
  if (!names.length) throw new Error(`No agy logs found in ${logDir}`);
  let spawns = 0;
  for (const name of names) {
    const text = await Bun.file(join(logDir, name)).text();
    spawns += text.split('\n').filter((line) => line.includes(UPDATER_SPAWN_LOG)).length;
  }
  return spawns;
}

export function startScriptedAntigravityTestEnvironment(): ScriptedAntigravityTestEnvironment {
  if (!ANTIGRAVITY_BINARY) throw new Error('ANTIGRAVITY_BIN must point to the pinned Antigravity CLI.');
  const model = FakeGeminiModel.start();
  return {
    model,
    serverEnvironment: {
      GARCON_ANTIGRAVITY_BINARY: ANTIGRAVITY_BINARY,
      GEMINI_API_KEY: FAKE_GEMINI_API_KEY,
      GOOGLE_GEMINI_BASE_URL: model.baseUrl,
      PATH: SYSTEM_PATH,
    },
    async prepareWorkspace(directories) {
      const settingsDir = join(directories.home, '.gemini', 'antigravity-cli');
      await mkdir(settingsDir, { recursive: true });
      await writeFile(join(settingsDir, 'settings.json'), JSON.stringify({ modelProvider: 'gemini' }), { mode: 0o600 });
    },
    dispose: () => model.stop(),
  };
}

export function scriptedAntigravityStartRequest(input: {
  chatId: string;
  projectPath: string;
  command: string;
  model?: string;
  permissionMode?: PermissionMode;
}): StartChatCommandRequest {
  return {
    origin: 'interactive',
    clientRequestId: crypto.randomUUID(),
    clientMessageId: crypto.randomUUID(),
    chatId: input.chatId,
    agentId: 'antigravity',
    projectPath: input.projectPath,
    model: input.model ?? ANTIGRAVITY_TEST_MODEL,
    permissionMode: input.permissionMode ?? 'default',
    thinkingMode: 'none',
    agentSettings: ANTIGRAVITY_AGENT_SETTINGS,
    command: input.command,
  };
}

export function scriptedAntigravityRunRequest(input: {
  chatId: string;
  command: string;
  model?: string;
  permissionMode?: PermissionMode;
}): Omit<AgentRunCommandRequest, 'transcriptViewId'> {
  return {
    clientRequestId: crypto.randomUUID(),
    clientMessageId: crypto.randomUUID(),
    chatId: input.chatId,
    command: input.command,
    permissionMode: input.permissionMode ?? 'default',
    thinkingMode: 'none',
    agentSettings: ANTIGRAVITY_AGENT_SETTINGS,
    model: input.model ?? ANTIGRAVITY_TEST_MODEL,
  };
}

export async function antigravityAgentSessionId(
  fixture: { readonly dirs: IntegrationDirectories },
  chatId: string,
): Promise<string> {
  const chat = await waitForPersistedNativeSession({ directories: fixture.dirs, chatId, agentId: 'antigravity' });
  if (typeof chat.agentSessionId !== 'string' || !chat.agentSessionId) {
    throw new Error(`Chat ${chatId} has no Antigravity session identity.`);
  }
  return chat.agentSessionId;
}

export function antigravityConversationPath(home: string, agentSessionId: string): string {
  return join(home, '.gemini', 'antigravity-cli', 'conversations', `${agentSessionId}.db`);
}

export async function hideAntigravityConversation(home: string, agentSessionId: string): Promise<string> {
  const path = antigravityConversationPath(home, agentSessionId);
  const aside = `${path}.hidden-${crypto.randomUUID()}`;
  await moveAntigravityConversation(path, aside);
  return aside;
}

export async function moveAntigravityConversation(source: string, target: string): Promise<void> {
  await rename(source, target);
  for (const suffix of ['-wal', '-shm']) {
    await rename(`${source}${suffix}`, `${target}${suffix}`).catch(() => undefined);
  }
}

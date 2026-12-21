import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import type { AgentSettingsEnvelope } from '../../contract/agent-integration.js';
import type {
  AgentRunCommandRequest,
  StartChatCommandRequest,
} from '../../contract/chat-command-contracts.js';
import { FX_CLI_RELEASE, fxCliVersion } from '../../scripts/install-fx-cli.js';
import { FakeChatCompletionsModel } from './fake-chat-completions-model.js';
import type {
  IntegrationDirectories,
  IntegrationFixture,
  IntegrationFixtureOptions,
} from './integration-fixture.js';
import { waitForVisibleResponse } from './live-agent.js';
import { waitForPersistedNativeSession } from './persisted-chat.js';

export const FX_TEST_PROVIDER = 'garcon';
export const FX_TEST_MODEL = 'fake-model';
export const FX_TEST_THINKING_MODE = 'none';

export type FxPermissionPreference = 'ask' | 'auto';

const SYSTEM_PATH = '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin';

const FX_AGENT_SETTINGS: AgentSettingsEnvelope = {
  ownerId: 'fx',
  schemaVersion: 1,
  values: {},
};

export const FX_BINARY = process.env.FX_BIN ?? '';

export interface ScriptedFxTestEnvironment {
  readonly model: FakeChatCompletionsModel;
  readonly fixtureOptions: Pick<
    IntegrationFixtureOptions,
    'serverEnvironment' | 'prepareWorkspace' | 'prepareRemoteController' | 'resolveServerEnvironment' | 'extraDiagnostics'
  >;
  dispose(): void;
}

export function fxSettingsPath(directories: IntegrationDirectories): string {
  return join(directories.home, '.fx', 'settings.json');
}

interface FxSettingsOptions {
  permissionMode?: FxPermissionPreference;
  additionalModel?: string;
}

export function fxSettings(
  modelBaseUrl: string,
  options: FxSettingsOptions = {},
) {
  const metadata = {
    context_window: 262_144,
    max_output_tokens: 8192,
    supports_tool_use: true,
  };
  return {
    provider: FX_TEST_PROVIDER,
    auto_upgrade: false,
    permission_mode: options.permissionMode ?? 'ask',
    providers: {
      [FX_TEST_PROVIDER]: {
        protocol: 'openai-chat-completions',
        base_url: `${modelBaseUrl}/v1`,
        auth: { type: 'none' },
        model_metadata: {
          [FX_TEST_MODEL]: metadata,
          ...(options.additionalModel ? { [options.additionalModel]: metadata } : {}),
        },
      },
    },
    models: { [FX_TEST_PROVIDER]: FX_TEST_MODEL },
  };
}

export function scriptedFxFixtureOptions(gatewayBaseUrl: string): ScriptedFxTestEnvironment['fixtureOptions'] {
  return {
    serverEnvironment: {
      GARCON_FX_BINARY: FX_BINARY,
      PATH: SYSTEM_PATH,
      FX_AUTO_UPGRADE: '0',
      FX_DISABLE_KEYCHAIN: '1',
      FX_SOUND: '0',
      FX_GATEWAY_BASE_URL: gatewayBaseUrl,
    },
    resolveServerEnvironment: (directories) => ({ FX_HOME: join(directories.home, '.fx') }),
    async prepareRemoteController(directories) {
      return {
        GARCON_FX_BINARY: join(directories.home, 'missing-fx'),
        FX_HOME: join(directories.home, '.fx'),
      };
    },
  };
}

export function startScriptedFxTestEnvironment(
  options: FxSettingsOptions = {},
): ScriptedFxTestEnvironment {
  if (!FX_BINARY) throw new Error('FX_BIN must point to the pinned fx CLI.');
  const model = FakeChatCompletionsModel.start();
  let pinnedVersion: Promise<void> | null = null;

  const prepareWorkspace = async (directories: IntegrationDirectories): Promise<void> => {
    pinnedVersion ??= fxCliVersion(FX_BINARY, directories.home).then((version) => {
      if (version !== FX_CLI_RELEASE.version) {
        throw new Error(
          `FX_BIN names fx ${version}; the scripted tier is pinned to ${FX_CLI_RELEASE.version} by scripts/install-fx-cli.ts.`,
        );
      }
    });
    await pinnedVersion;
    await mkdir(join(directories.home, '.fx'), { recursive: true, mode: 0o700 });
    await writeFile(fxSettingsPath(directories), JSON.stringify(fxSettings(model.baseUrl, options)), {
      mode: 0o600,
    });
  };

  return {
    model,
    fixtureOptions: {
      ...scriptedFxFixtureOptions(`${model.baseUrl}/unexpected-gateway`),
      prepareWorkspace,
      extraDiagnostics: () => ({
        fx: {
          version: FX_CLI_RELEASE.version,
          modelRequests: model.requests().map((request) => ({
            id: request.id,
            userTexts: request.userTexts,
            toolResults: request.toolResults,
            aborted: request.abortedAt !== null,
          })),
          protocolViolations: model.protocolViolations(),
          otherRequests: model.otherRequests(),
        },
      }),
    },
    dispose() {
      const otherRequests = model.otherRequests();
      model.stop();
      if (otherRequests.length > 0) {
        throw new Error(
          `Fake model received unexpected routes (gateway trap or auxiliary traffic):\n${otherRequests.join('\n')}`,
        );
      }
    },
  };
}

export function setupScriptedFx(afterEach: (cleanup: () => void) => void) {
  let active: ScriptedFxTestEnvironment | undefined;

  afterEach(() => {
    const environment = active;
    active = undefined;
    environment?.dispose();
  });

  return (options?: FxSettingsOptions) => {
    if (active) throw new Error('A scripted fx environment is already running for this test.');
    active = startScriptedFxTestEnvironment(options);
    return active;
  };
}

interface FxTurnInput {
  chatId: string;
  command: string;
  model?: string;
  permissionMode?: AgentRunCommandRequest['permissionMode'];
  thinkingMode?: AgentRunCommandRequest['thinkingMode'];
}

export function scriptedFxStartRequest(input: FxTurnInput & { projectPath: string }): StartChatCommandRequest {
  return {
    origin: 'interactive',
    clientRequestId: crypto.randomUUID(),
    clientMessageId: crypto.randomUUID(),
    chatId: input.chatId,
    agentId: 'fx',
    projectPath: input.projectPath,
    model: input.model ?? FX_TEST_MODEL,
    permissionMode: input.permissionMode ?? 'default',
    thinkingMode: input.thinkingMode ?? FX_TEST_THINKING_MODE,
    agentSettings: FX_AGENT_SETTINGS,
    command: input.command,
  };
}

export function scriptedFxRunRequest(input: FxTurnInput): Omit<AgentRunCommandRequest, 'transcriptViewId'> {
  return {
    clientRequestId: crypto.randomUUID(),
    clientMessageId: crypto.randomUUID(),
    chatId: input.chatId,
    command: input.command,
    permissionMode: input.permissionMode ?? 'default',
    thinkingMode: input.thinkingMode ?? FX_TEST_THINKING_MODE,
    agentSettings: FX_AGENT_SETTINGS,
    model: input.model ?? FX_TEST_MODEL,
  };
}

export async function startFxChatAndWait(
  fixture: IntegrationFixture,
  input: FxTurnInput,
  marker: string,
): Promise<void> {
  const afterIndex = fixture.client.markEvents();
  const { turnId } = await fixture.client.startChat(scriptedFxStartRequest({
    ...input, projectPath: fixture.executionDirs.project,
  }));
  await waitForVisibleResponse({ fixture, chatId: input.chatId, turnId, marker, afterIndex });
}

export async function continueFxChatAndWait(
  fixture: IntegrationFixture,
  input: FxTurnInput,
  marker: string,
): Promise<void> {
  const afterIndex = fixture.client.markEvents();
  const { turnId } = await fixture.client.runChat(scriptedFxRunRequest(input));
  await waitForVisibleResponse({ fixture, chatId: input.chatId, turnId, marker, afterIndex });
}

export interface FxNativeSession {
  readonly agentSessionId: string;
  readonly directory: string;
  readonly logPath: string;
}

export function fxSessionLogPath(home: string, agentSessionId: string): string {
  return join(home, '.fx', 'sessions', 'v2', agentSessionId, 'log.jsonl');
}

export async function fxNativeSession(
  fixture: {
    readonly dirs: IntegrationDirectories;
    readonly executionDirs: IntegrationDirectories;
  },
  chatId: string,
): Promise<FxNativeSession> {
  const chat = await waitForPersistedNativeSession({
    directories: fixture.dirs,
    chatId,
    agentId: 'fx',
  });
  if (!chat.agentSessionId) throw new Error(`Chat ${chatId} has no fx session identity.`);
  const logPath = fxSessionLogPath(fixture.executionDirs.home, chat.agentSessionId);
  const deadline = Date.now() + 5_000;
  while (!(await Bun.file(logPath).exists())) {
    if (Date.now() >= deadline) {
      throw new Error(`fx session ${chat.agentSessionId} did not materialize its native log.`);
    }
    await Bun.sleep(20);
  }
  return {
    agentSessionId: chat.agentSessionId,
    directory: dirname(logPath),
    logPath,
  };
}

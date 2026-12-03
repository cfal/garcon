import { constants } from 'node:fs';
import { access, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import type { AgentSettingsEnvelope } from '../../contract/agent-integration.js';
import type {
  AgentRunCommandRequest,
  ForkRunCommandRequest,
  StartChatCommandRequest,
} from '../../contract/chat-command-contracts.js';
import {
  assertSensitiveValuesNotPersisted,
  type IntegrationDirectories,
} from './integration-fixture.js';
import { withTimeout } from './deferred.js';
import { CODEX_BINARY } from './pinned-agent-binaries.js';

const SCRIPTED_CODEX_MODEL = 'integration-codex-model';
export const LIVE_CODEX_THINKING_MODE = 'low';
export type CodexTestToolMode = 'direct' | 'code_mode' | 'code_mode_only';

const CODEX_AGENT_SETTINGS: AgentSettingsEnvelope = {
  ownerId: 'codex',
  schemaVersion: 1,
  values: {},
};
const SYSTEM_PATH = '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin';
const PROXY_START_TIMEOUT_MS = 10_000;
const PROXY_STOP_TIMEOUT_MS = 5_000;
const LIVE_MODEL_CATALOG = {
  models: [{
    slug: SCRIPTED_CODEX_MODEL,
    prefer_websockets: false,
    support_verbosity: false,
    default_verbosity: null,
    apply_patch_tool_type: 'freeform',
    web_search_tool_type: 'text',
    input_modalities: ['text'],
    supports_image_detail_original: false,
    truncation_policy: { mode: 'tokens', limit: 10_000 },
    supports_parallel_tool_calls: true,
    tool_mode: null,
    multi_agent_version: null,
    use_responses_lite: false,
    include_skills_usage_instructions: false,
    auto_review_model_override: null,
    context_window: 272_000,
    max_context_window: 272_000,
    auto_compact_token_limit: null,
    comp_hash: null,
    reasoning_summary_format: 'experimental',
    default_reasoning_summary: 'none',
    display_name: 'Integration test model',
    description: 'Low-cost model used by Garcon live integration tests.',
    default_reasoning_level: LIVE_CODEX_THINKING_MODE,
    supported_reasoning_levels: [{
      effort: LIVE_CODEX_THINKING_MODE,
      description: 'Lowest supported reasoning effort',
    }],
    shell_type: 'shell_command',
    visibility: 'list',
    supported_in_api: true,
    availability_nux: null,
    upgrade: null,
    priority: 1,
    model_messages: null,
    experimental_supported_tools: [],
    supports_search_tool: false,
    default_service_tier: null,
    service_tiers: [],
    additional_speed_tiers: [],
    supports_reasoning_summaries: false,
    base_instructions: 'You are Codex, a coding agent. Follow the user request exactly.',
  }],
};

export interface LiveCodexTestEnvironment {
  readonly forbiddenPersistedValues: readonly string[];
  readonly proxyBaseUrl: string;
  readonly serverEnvironment: Record<string, string>;
  prepareWorkspace(
    directories: IntegrationDirectories,
    options?: {
      useFixtureModelCatalog?: boolean;
      multiAgentVersion?: 'v2';
    },
  ): Promise<void>;
  dispose(): Promise<void>;
}

interface LiveCodexTestEnvironmentOptions {
  supportedTools?: readonly string[];
  upstreamUrl?: string;
  // Scripted-model environments proxy to a local fake, so any placeholder key works and no
  // credential needs to exist in the environment.
  testingKey?: string;
  gitTransport?: 'file-only';
  toolMode?: CodexTestToolMode;
  model?: string;
}

type CodexProxyProcess = Bun.Subprocess<'pipe', 'ignore', 'ignore'>;

function requiredTestingEnvironment(name: string): string {
  const value = process.env[name]?.trim();
  if (!value) throw new Error(`${name} is required for live Codex integration tests.`);
  return value;
}

export function codexRequestModel(): string {
  return process.env.CODEX_TESTING_MODEL?.trim() || SCRIPTED_CODEX_MODEL;
}

function testingResponsesUrl(): string {
  const baseUrl = requiredTestingEnvironment('CODEX_TESTING_BASE_URL');
  try {
    const url = new URL('responses', baseUrl.endsWith('/') ? baseUrl : `${baseUrl}/`);
    if (url.protocol === 'http:' || url.protocol === 'https:') return url.href;
  } catch { /* Invalid configuration must not expose the private URL. */ }
  throw new Error('CODEX_TESTING_BASE_URL must be an HTTP(S) API base URL.');
}

function proxyEnvironment(root: string): Record<string, string> {
  return {
    HOME: root,
    PATH: process.env.PATH ?? SYSTEM_PATH,
    NO_COLOR: '1',
    ...(process.env.LANG ? { LANG: process.env.LANG } : {}),
    ...(process.env.LC_ALL ? { LC_ALL: process.env.LC_ALL } : {}),
    ...(process.env.TZ ? { TZ: process.env.TZ } : {}),
  };
}

export async function waitForProxyBaseUrl(
  child: Pick<CodexProxyProcess, 'exitCode'>,
  serverInfoPath: string,
): Promise<string> {
  const deadline = Date.now() + PROXY_START_TIMEOUT_MS;
  while (Date.now() < deadline) {
    try {
      const record = await readFile(serverInfoPath, 'utf8');
      // Codex creates the file before writing its newline-terminated record.
      // https://github.com/openai/codex/blob/ff6aec96948b70d94983af2641a6b67c94faeff5/codex-rs/responses-api-proxy/src/lib.rs#L145-L160
      if (record.endsWith('\n')) {
        const parsed = JSON.parse(record) as { port?: unknown } | null;
        if (
          typeof parsed?.port === 'number'
          && Number.isInteger(parsed.port)
          && parsed.port > 0
          && parsed.port <= 65_535
        ) {
          return `http://127.0.0.1:${parsed.port}`;
        }
        throw new Error('Live Codex credential proxy wrote invalid startup metadata.');
      }
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
    if (child.exitCode !== null) {
      throw new Error('Live Codex credential proxy exited before startup.');
    }
    await Bun.sleep(25);
  }
  throw new Error('Timed out waiting for the live Codex credential proxy.');
}

async function stopProxy(child: CodexProxyProcess, proxyBaseUrl: string): Promise<void> {
  if (child.exitCode === null) {
    await fetch(`${proxyBaseUrl}/shutdown`).catch(() => undefined);
  }
  try {
    await withTimeout(
      child.exited,
      PROXY_STOP_TIMEOUT_MS,
      () => 'Timed out stopping the live Codex credential proxy.',
    );
  } catch (error) {
    child.kill('SIGTERM');
    await child.exited;
    throw error;
  }
}

async function removeProxyRoot(root: string, testingKey: string): Promise<void> {
  let scanError: unknown;
  try {
    await assertSensitiveValuesNotPersisted({
      directory: root,
      diagnostics: null,
      values: [testingKey],
    });
  } catch (error) {
    scanError = error;
  }
  await rm(root, { recursive: true, force: true });
  if (scanError) throw scanError;
}

async function assertNoDeniedGitTransport(tracePath: string): Promise<void> {
  const trace = Bun.file(tracePath);
  if (!(await trace.exists())) return;
  const invocations = new Map<string, string[]>();
  for (const line of (await trace.text()).trimEnd().split('\n')) {
    if (!line) continue;
    const event = JSON.parse(line) as { event: string; sid: string; argv?: string[]; fmt?: string };
    if (event.event === 'start' && event.argv) invocations.set(event.sid, event.argv);
    if (event.event === 'error' && event.fmt === "transport '%s' not allowed") {
      const command = invocations.get(event.sid)?.join(' ');
      throw new Error(`Scripted Codex attempted a non-file Git transport${command ? `: ${command}` : '.'}`);
    }
  }
}

export async function startLiveCodexTestEnvironment(
  options: LiveCodexTestEnvironmentOptions = {},
): Promise<LiveCodexTestEnvironment> {
  const testingKey = options.testingKey ?? requiredTestingEnvironment('CODEX_TESTING_KEY');
  const upstreamUrl = options.upstreamUrl ?? testingResponsesUrl();
  const testingModel = options.model ?? requiredTestingEnvironment('CODEX_TESTING_MODEL');
  await access(CODEX_BINARY, constants.X_OK);
  const nodeBinary = Bun.which('node');
  if (!nodeBinary) {
    throw new Error('Node.js is required to launch the pinned Codex package.');
  }

  const root = await mkdtemp(join(tmpdir(), 'garcon-live-codex-proxy-'));
  const serverInfoPath = join(root, 'server-info.json');
  const command = [
    CODEX_BINARY,
    'responses-api-proxy',
    '--http-shutdown',
    '--server-info',
    serverInfoPath,
    '--upstream-url',
    upstreamUrl,
  ];
  let child: CodexProxyProcess | undefined;
  let proxyBaseUrl: string;
  try {
    child = Bun.spawn({
      cmd: command,
      env: proxyEnvironment(root),
      stdin: 'pipe',
      stdout: 'ignore',
      stderr: 'ignore',
    });
    child.stdin.write(`${testingKey}\n`);
    child.stdin.end();
    proxyBaseUrl = await waitForProxyBaseUrl(child, serverInfoPath);
  } catch (error) {
    if (child) {
      child.kill('SIGTERM');
      await child.exited.catch(() => undefined);
    }
    try {
      await removeProxyRoot(root, testingKey);
    } catch (cleanupError) {
      throw new AggregateError(
        [error, cleanupError],
        'Live Codex credential proxy startup and cleanup failed.',
      );
    }
    throw error;
  }

  const gitTracePath = options.gitTransport === 'file-only' ? join(root, 'git-events.jsonl') : undefined;
  const serverEnvironment = {
    GARCON_CODEX_CLI: CODEX_BINARY,
    PATH: `${dirname(nodeBinary)}:${SYSTEM_PATH}`,
    // Trace2 makes transport denials visible even when Codex handles Git's error internally.
    ...(gitTracePath ? {
      GIT_ALLOW_PROTOCOL: 'file',
      GIT_TRACE2_EVENT: gitTracePath,
      GIT_TEXTDOMAINDIR: root,
    } : {}),
  };

  return {
    forbiddenPersistedValues: [testingKey],
    proxyBaseUrl,
    serverEnvironment,
    async prepareWorkspace(directories, workspaceOptions = {}) {
      const codexHome = join(directories.home, '.codex');
      const catalogPath = join(codexHome, 'live-models.json');
      await mkdir(codexHome, { recursive: true, mode: 0o700 });
      const useFixtureModelCatalog = workspaceOptions.useFixtureModelCatalog ?? true;
      if (useFixtureModelCatalog) {
        const modelCatalog = {
          ...LIVE_MODEL_CATALOG,
          models: LIVE_MODEL_CATALOG.models.map((model) => ({
            ...model,
            slug: testingModel,
            tool_mode: options.toolMode ?? model.tool_mode,
            experimental_supported_tools: options.supportedTools ?? model.experimental_supported_tools,
            multi_agent_version: workspaceOptions.multiAgentVersion ?? model.multi_agent_version,
          })),
        };
        await writeFile(catalogPath, JSON.stringify(modelCatalog), { mode: 0o600 });
      }
      await writeFile(join(codexHome, 'config.toml'), [
        'model_provider = "garcon-live-testing"',
        'web_search = "disabled"',
        // Prevents background marketplace fetches from escaping fixture teardown.
        // https://github.com/openai/codex/blob/83086188ae0614bd882818ff1aa23f3194962012/codex-rs/features/src/lib.rs#L1619-L1624
        // https://github.com/openai/codex/blob/83086188ae0614bd882818ff1aa23f3194962012/codex-rs/app-server/src/message_processor.rs#L542-L560
        // https://github.com/openai/codex/blob/83086188ae0614bd882818ff1aa23f3194962012/codex-rs/core-plugins/src/manager.rs#L2824-L2834
        'features.plugins = false',
        ...(useFixtureModelCatalog
          ? [`model_catalog_json = ${JSON.stringify(catalogPath)}`]
          : []),
        '',
        '[model_providers.garcon-live-testing]',
        'name = "Garcon Live Testing"',
        `base_url = ${JSON.stringify(`${proxyBaseUrl}/v1`)}`,
        'wire_api = "responses"',
        '',
      ].join('\n'), { mode: 0o600 });
    },
    async dispose() {
      const errors: unknown[] = [];
      try {
        await stopProxy(child, proxyBaseUrl);
      } catch (error) {
        errors.push(error);
      }
      if (gitTracePath) {
        try {
          await assertNoDeniedGitTransport(gitTracePath);
        } catch (error) {
          errors.push(error);
        }
      }
      try {
        await removeProxyRoot(root, testingKey);
      } catch (error) {
        errors.push(error);
      }
      if (errors.length > 0) {
        throw new AggregateError(errors, 'Live Codex credential proxy cleanup failed.');
      }
    },
  };
}

export function liveCodexStartRequest(input: {
  chatId: string;
  projectPath: string;
  command: string;
  permissionMode?: StartChatCommandRequest['permissionMode'];
}): StartChatCommandRequest {
  return {
    origin: 'interactive',
    clientRequestId: crypto.randomUUID(),
    clientMessageId: crypto.randomUUID(),
    chatId: input.chatId,
    agentId: 'codex',
    projectPath: input.projectPath,
    model: codexRequestModel(),
    permissionMode: input.permissionMode ?? 'default',
    thinkingMode: LIVE_CODEX_THINKING_MODE,
    agentSettings: CODEX_AGENT_SETTINGS,
    command: input.command,
  };
}

export function liveCodexRunRequest(input: {
  chatId: string;
  command: string;
  permissionMode?: AgentRunCommandRequest['permissionMode'];
}): Omit<AgentRunCommandRequest, 'transcriptViewId'> {
  return {
    clientRequestId: crypto.randomUUID(),
    clientMessageId: crypto.randomUUID(),
    chatId: input.chatId,
    command: input.command,
    permissionMode: input.permissionMode ?? 'default',
    thinkingMode: LIVE_CODEX_THINKING_MODE,
    agentSettings: CODEX_AGENT_SETTINGS,
    model: codexRequestModel(),
  };
}

export function liveCodexForkRunRequest(input: {
  sourceChatId: string;
  chatId: string;
  command: string;
  permissionMode?: ForkRunCommandRequest['permissionMode'];
}): ForkRunCommandRequest {
  return {
    clientRequestId: crypto.randomUUID(),
    clientMessageId: crypto.randomUUID(),
    sourceChatId: input.sourceChatId,
    chatId: input.chatId,
    command: input.command,
    permissionMode: input.permissionMode ?? 'default',
    thinkingMode: LIVE_CODEX_THINKING_MODE,
    agentSettings: CODEX_AGENT_SETTINGS,
    model: codexRequestModel(),
  };
}

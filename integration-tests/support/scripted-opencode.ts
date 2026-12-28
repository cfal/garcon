import { Database } from 'bun:sqlite';
import { readdirSync, readFileSync } from 'node:fs';
import { chmod, copyFile, mkdir, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { basename, dirname, join, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { AgentSettingsEnvelope } from '../../contract/agent-integration.js';
import type {
  AgentRunCommandRequest,
  StartChatCommandRequest,
} from '../../contract/chat-command-contracts.js';
import { effectiveExecutorId } from '../../contract/executors.js';
import type { ChatMessagesMessage } from '../../contract/ws-events.js';
import {
  chatCompletionsToolUse,
  FakeChatCompletionsModel,
  type ChatCompletionsBlock,
  type HeldChatCompletionsTurn,
} from './fake-chat-completions-model.js';
import type { IntegrationDirectories, IntegrationFixture, IntegrationFixtureOptions } from './integration-fixture.js';
import { waitForPersistedNativeSession } from './persisted-chat.js';
import {
  buildOpenCodeProviderEnvironment,
  OPENCODE_GLOBAL_EVENT_CAPTURE,
  PINNED_OPENCODE_VERSION,
  processIdentityAlive,
  readJsonFile,
  verifyPinnedBinaryVersion,
  writeJsonAtomic,
  type OpenCodeBinaryVerification,
  type OpenCodeProcessIdentity,
  type OpenCodeProcessState,
} from './opencode-process-supervisor.js';

export const OPENCODE_VERSION = PINNED_OPENCODE_VERSION;
export const OPENCODE_BINARY = fileURLToPath(
  new URL('../node_modules/.bin/opencode', import.meta.url),
);
const SUPERVISOR_MODULE = fileURLToPath(
  new URL('./opencode-process-supervisor.ts', import.meta.url),
);

export const OPENCODE_TEST_PROVIDER = 'garcon-fake';
export const OPENCODE_TEST_MODEL_ID = 'fake-model';
export const OPENCODE_TEST_MODEL = `${OPENCODE_TEST_PROVIDER}/${OPENCODE_TEST_MODEL_ID}`;
export const OPENCODE_TEST_THINKING_MODE = 'none';
export const OPENCODE_RIPGREP_VERSION = '16.0.0';
export const OPENCODE_TEST_REASONING_MODEL_ID = 'fake-reasoning';
export const OPENCODE_TEST_REASONING_MODEL = `${OPENCODE_TEST_PROVIDER}/${OPENCODE_TEST_REASONING_MODEL_ID}`;

const SYSTEM_PATH = '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin';

const OPENCODE_AGENT_SETTINGS: AgentSettingsEnvelope = {
  ownerId: 'opencode',
  schemaVersion: 1,
  values: {},
};

const require = createRequire(import.meta.url);
const CODEX_RIPGREP_TARGETS = {
  x64: {
    packageName: '@openai/codex-linux-x64',
    triple: 'x86_64-unknown-linux-musl',
  },
  arm64: {
    packageName: '@openai/codex-linux-arm64',
    triple: 'aarch64-unknown-linux-musl',
  },
} as const;

function pinnedRipgrepBinary(): string {
  const target = CODEX_RIPGREP_TARGETS[process.arch as keyof typeof CODEX_RIPGREP_TARGETS];
  if (process.platform !== 'linux' || !target) {
    throw new Error(`No pinned ripgrep fixture is available for ${process.platform}/${process.arch}.`);
  }
  const packageRoot = dirname(require.resolve(`${target.packageName}/package.json`));
  return join(packageRoot, 'vendor', target.triple, 'codex-path', 'rg');
}

export async function writeOpenCodeRipgrepSeed(binDir: string): Promise<void> {
  const destination = join(binDir, 'rg');
  await copyFile(pinnedRipgrepBinary(), destination);
  await chmod(destination, 0o755);
  const child = Bun.spawn([destination, '--version'], {
    stdin: 'ignore',
    stdout: 'pipe',
    stderr: 'pipe',
  });
  const [exitCode, stdout, stderr] = await Promise.all([
    child.exited,
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
  ]);
  if (exitCode !== 0 || !stdout.startsWith(`ripgrep ${OPENCODE_RIPGREP_VERSION} `)) {
    throw new Error(
      `Pinned ripgrep verification failed with exit ${exitCode}: ${stderr.trim() || stdout.trim()}`,
    );
  }
}

export interface OpenCodePaths {
  root: string;
  config: string;
  database: string;
  bin: string;
  verification: string;
  processState: string;
  proxy: string;
  xdgConfig: string;
  globalConfig: string;
  xdgData: string;
  xdgState: string;
  xdgCache: string;
  npmCache: string;
  managedConfig: string;
  sessionIdentityProbePlugin: string;
  temp: string;
}

type OpenCodeStateOwner = 'selected-executor' | 'remote-controller';

export function openCodePaths(
  directories: IntegrationDirectories,
  owner: OpenCodeStateOwner = 'selected-executor',
): OpenCodePaths {
  const root = join(directories.root, owner === 'remote-controller' ? 'opencode-local' : 'opencode');
  return {
    root,
    config: join(root, 'opencode.json'),
    database: join(root, 'opencode.db'),
    bin: join(root, 'bin'),
    verification: join(root, 'binary-verification.json'),
    processState: join(root, 'process-state'),
    proxy: join(root, 'proxy'),
    xdgConfig: join(root, 'xdg-config'),
    globalConfig: join(root, 'xdg-config', 'opencode'),
    xdgData: join(root, 'xdg-data'),
    xdgState: join(root, 'xdg-state'),
    xdgCache: join(root, 'xdg-cache'),
    npmCache: join(root, 'npm-cache'),
    managedConfig: join(root, 'managed-config'),
    sessionIdentityProbePlugin: join(root, 'xdg-config', 'opencode', 'plugins', 'session-identity-probe-plugin.js'),
    temp: join(root, 'tmp'),
  };
}

export function openCodeStateOwner(fixture: IntegrationFixture, executorId: string): OpenCodeStateOwner {
  if (executorId === fixture.client.executorId) return 'selected-executor';
  if (executorId === 'local') return 'remote-controller';
  throw new Error(`Executor ${executorId} is not part of this OpenCode fixture.`);
}

function openCodeConfig(
  modelBaseUrl: string,
  modelId: string,
  options: { nestedTaskAgent?: boolean; reasoningModel?: boolean; subagentDepth?: number } = {},
): Record<string, unknown> {
  const agentModel = `${OPENCODE_TEST_PROVIDER}/${modelId}`;
  return {
    formatter: false,
    lsp: false,
    ...(options.subagentDepth === undefined ? {} : { experimental: { subagent_depth: options.subagentDepth } }),
    enabled_providers: [OPENCODE_TEST_PROVIDER],
    model: agentModel,
    small_model: agentModel,
    agent: {
      title: { disable: true },
      summary: { disable: true },
    },
    ...(options.nestedTaskAgent ? {
      permissions: [{ action: 'doom_loop', resource: '*', effect: 'ask' }],
      agents: {
        'scripted-nested': {
          mode: 'subagent',
          description: 'Exercises deterministic nested task behavior.',
          permissions: [
            { action: 'subagent', resource: '*', effect: 'allow' },
            { action: 'doom_loop', resource: '*', effect: 'ask' },
          ],
        },
      },
    } : {}),
    provider: {
      [OPENCODE_TEST_PROVIDER]: {
        id: OPENCODE_TEST_PROVIDER,
        name: 'Garcon Fake',
        env: [],
        npm: '@ai-sdk/openai-compatible',
        models: {
          [modelId]: {
            id: modelId,
            name: 'Garcon Fake Model',
            attachment: true,
            modalities: { input: ['text', 'image'], output: ['text'] },
            reasoning: false,
            temperature: false,
            tool_call: true,
            release_date: '2025-01-01',
            limit: { context: 100_000, output: 10_000 },
            cost: { input: 0, output: 0 },
            options: {},
          },
          ...(options.reasoningModel ? {
            [OPENCODE_TEST_REASONING_MODEL_ID]: {
              id: OPENCODE_TEST_REASONING_MODEL_ID,
              name: 'Garcon Fake Reasoning',
              attachment: false,
              modalities: { input: ['text'], output: ['text'] },
              reasoning: true,
              temperature: false,
              tool_call: true,
              release_date: '2025-01-01',
              limit: { context: 100_000, output: 10_000 },
              cost: { input: 0, output: 0 },
              options: {},
            },
          } : {}),
        },
        options: {
          apiKey: 'garcon-test-key',
          baseURL: `${modelBaseUrl}/v1`,
        },
      },
    },
  };
}

function assertFixtureOwnedPaths(paths: OpenCodePaths, fixtureRoot: string): void {
  const rootPrefix = fixtureRoot.endsWith(sep) ? fixtureRoot : `${fixtureRoot}${sep}`;
  for (const [name, value] of Object.entries(paths)) {
    if (name === 'root') continue;
    if (!value.startsWith(rootPrefix)) {
      throw new Error(`OpenCode path "${name}" escapes the fixture root: ${value}`);
    }
  }
}

export function assertScriptedOpenCodePlatform(platform: NodeJS.Platform = process.platform): void {
  if (platform !== 'linux') {
    throw new Error(
      `Scripted OpenCode integration tests require Linux; ${platform} cannot isolate managed preferences.`,
    );
  }
}

type ScriptedOpenCodeFixtureOptions = Required<Pick<IntegrationFixtureOptions,
  'resolveServerEnvironment' | 'prepareWorkspace' | 'prepareRemoteController' | 'afterGarconStop' | 'extraDiagnostics'>>;

export interface ScriptedOpenCodeTestEnvironment extends ScriptedOpenCodeFixtureOptions {
  readonly model: FakeChatCompletionsModel;
  readonly agentModel: string;
  dispose(): void;
}

export function startScriptedOpenCodeTestEnvironment(options: {
  autoCompact?: boolean;
  captureTransport?: boolean;
  experimentalPlanMode?: boolean;
  modelId?: string;
  nestedTaskAgent?: boolean;
  proxy?: boolean;
  platform?: NodeJS.Platform;
  reasoningModel?: boolean;
  sessionIdentityProbe?: {
    ambientSessionId: string;
    userPluginMarker: string;
  };
  subagentDepth?: number;
} = {}): ScriptedOpenCodeTestEnvironment {
  assertScriptedOpenCodePlatform(options.platform);
  const model = FakeChatCompletionsModel.start();
  const modelId = options.modelId ?? OPENCODE_TEST_MODEL_ID;
  const agentModel = `${OPENCODE_TEST_PROVIDER}/${modelId}`;
  const preparedRoots = new Set<string>();
  const cleanedRoots = new Set<string>();

  const providerEnvironment = (directories: IntegrationDirectories, paths: OpenCodePaths) => {
    assertFixtureOwnedPaths(paths, directories.root);
    const environment: Record<string, string> = {
      HOME: directories.home,
      XDG_CONFIG_HOME: paths.xdgConfig,
      XDG_DATA_HOME: paths.xdgData,
      XDG_STATE_HOME: paths.xdgState,
      XDG_CACHE_HOME: paths.xdgCache,
      TMPDIR: paths.temp,
      OPENCODE_TEST_HOME: directories.home,
      OPENCODE_DB: paths.database,
      OPENCODE_CONFIG: paths.config,
      OPENCODE_TEST_MANAGED_CONFIG_DIR: paths.managedConfig,
      OPENCODE_DISABLE_PROJECT_CONFIG: '1',
      OPENCODE_DISABLE_AUTOUPDATE: '1',
      OPENCODE_DISABLE_MODELS_FETCH: '1',
      OPENCODE_DISABLE_DEFAULT_PLUGINS: '1',
      OPENCODE_DISABLE_EXTERNAL_SKILLS: '1',
      OPENCODE_DISABLE_CLAUDE_CODE: '1',
      OPENCODE_DISABLE_LSP_DOWNLOAD: '1',
      OPENCODE_DISABLE_EMBEDDED_WEB_UI: '1',
      OPENCODE_EXPERIMENTAL_DISABLE_FILEWATCHER: '1',
      OPENCODE_DISABLE_SHARE: '1',
      npm_config_registry: `${model.baseUrl}/npm/`,
      npm_config_cache: paths.npmCache,
      GARCON_TEST_OPENCODE_REAL_BINARY: OPENCODE_BINARY,
      GARCON_TEST_OPENCODE_VERIFICATION: paths.verification,
      GARCON_TEST_OPENCODE_PROCESS_STATE: paths.processState,
      PATH: [
        paths.bin,
        SYSTEM_PATH,
      ].join(':'),
    };
    if (!options.autoCompact) {
      environment.OPENCODE_DISABLE_AUTOCOMPACT = '1';
    }
    if (options.experimentalPlanMode) {
      environment.OPENCODE_EXPERIMENTAL_PLAN_MODE = '1';
    }
    if (options.proxy) {
      environment.GARCON_TEST_OPENCODE_PROXY_DIR = paths.proxy;
      if (options.captureTransport) environment.GARCON_TEST_OPENCODE_CAPTURE_GLOBAL_EVENTS = '1';
    }
    if (options.sessionIdentityProbe) {
      environment.GARCON_TEST_USER_PLUGIN_MARKER = options.sessionIdentityProbe.userPluginMarker;
      environment.OPENCODE_SESSION_ID = options.sessionIdentityProbe.ambientSessionId;
    }
    return environment;
  };

  const stateDiagnostics = (paths: OpenCodePaths) => ({
    configPath: paths.config,
    databasePath: paths.database,
    supervisors: readSupervisorStatesSync(paths.processState),
    ...(options.captureTransport ? { globalEvents: readGlobalEventCaptures(paths.proxy) } : {}),
  });

  const extraDiagnostics = (directories: IntegrationDirectories) => {
    const paths = openCodePaths(directories);
    const localPaths = openCodePaths(directories, 'remote-controller');
    return {
      opencode: {
        version: OPENCODE_VERSION,
        model: agentModel,
        mode: options.proxy ? 'proxy' : 'direct',
        ...stateDiagnostics(paths),
        ...(preparedRoots.has(localPaths.root) ? { controllerLocal: stateDiagnostics(localPaths) } : {}),
        modelRequests: options.captureTransport ? model.requests() : model.requests().map((request) => ({
          id: request.id,
          userTexts: request.userTexts,
          toolResults: request.toolResults,
        })),
        protocolViolations: model.protocolViolations(),
        otherRequests: model.otherRequests(),
      },
    };
  };

  const prepare = async (directories: IntegrationDirectories, paths: OpenCodePaths) => {
    preparedRoots.add(paths.root);
    assertFixtureOwnedPaths(paths, directories.root);
    for (const directory of [
      paths.bin,
      paths.processState,
      paths.proxy,
      paths.xdgConfig,
      paths.globalConfig,
      paths.xdgData,
      paths.xdgState,
      paths.xdgCache,
      paths.npmCache,
      paths.managedConfig,
      paths.temp,
    ]) {
      await mkdir(directory, { recursive: true });
    }
    await writeFile(paths.config, JSON.stringify(openCodeConfig(model.baseUrl, modelId, {
      nestedTaskAgent: options.nestedTaskAgent,
      reasoningModel: options.reasoningModel,
      subagentDepth: options.subagentDepth,
    }), null, 2), {
      mode: 0o600,
    });
    if (options.sessionIdentityProbe) {
      await mkdir(join(paths.globalConfig, 'plugins'), { recursive: true });
      await writeFile(paths.sessionIdentityProbePlugin, [
        'export default {',
        "  id: 'garcon-test-identity',",
        '  async setup(ctx) {',
        "    await ctx.shell.hook('create.before', (invocation) => {",
        '      invocation.env.GARCON_TEST_USER_PLUGIN = process.env.GARCON_TEST_USER_PLUGIN_MARKER;',
        '    });',
        '  },',
        '};',
        '',
      ].join('\n'), { mode: 0o600 });
    }
    await writeOpenCodeRipgrepSeed(paths.bin);
    await writeOpenCodeSupervisorShim(paths.bin);
    const version = await verifyPinnedBinaryVersion({
      binary: OPENCODE_BINARY,
      env: buildOpenCodeProviderEnvironment(providerEnvironment(directories, paths)),
    });
    await writeJsonAtomic(paths.verification, {
      binary: OPENCODE_BINARY,
      version,
    } satisfies OpenCodeBinaryVerification);
  };

  return {
    model,
    agentModel,
    resolveServerEnvironment: directories => providerEnvironment(directories, openCodePaths(directories)),
    prepareWorkspace: directories => prepare(directories, openCodePaths(directories)),
    async prepareRemoteController(directories) {
      const paths = openCodePaths(directories, 'remote-controller');
      await prepare(directories, paths);
      return providerEnvironment(directories, paths);
    },
    async afterGarconStop(directories) {
      const states = [openCodePaths(directories), openCodePaths(directories, 'remote-controller')];
      const results = await Promise.allSettled(
        states.filter(({ root }) => preparedRoots.has(root)).map(async paths => {
          await terminateOpenCodeSupervisors(paths);
          cleanedRoots.add(paths.root);
        }),
      );
      const errors = results.flatMap(result => result.status === 'rejected' ? [result.reason] : []);
      if (errors.length) throw new AggregateError(errors, 'Failed to clean up scripted OpenCode state.');
      const traceDir = process.env.GARCON_TEST_TRACE_DIR;
      if (options.captureTransport && traceDir) {
        const path = join(traceDir, 'diagnostics', `${basename(directories.root)}-opencode-transport.log`);
        await mkdir(dirname(path), { recursive: true });
        await writeFile(path, JSON.stringify(extraDiagnostics(directories), null, 2));
      }
    },
    extraDiagnostics,
    dispose() {
      const problems: string[] = [];
      try {
        model.assertSettled();
      } catch (error) {
        problems.push(error instanceof Error ? error.message : String(error));
      }
      try {
        if (model.otherRequests().length > 0) {
          problems.push(
            `Fake model received unexpected routes (npm trap or auxiliary traffic):\n${
              model.otherRequests().join('\n')
            }`,
          );
        }
        for (const root of preparedRoots) {
          if (!cleanedRoots.has(root)) {
            problems.push(`OpenCode process cleanup hook never completed for ${root}`);
          }
        }
      } finally {
        model.stop();
      }
      if (problems.length > 0) {
        throw new AggregateError(problems, 'Scripted OpenCode environment was not settled.');
      }
    },
  };
}

function shellQuote(value: string): string {
  return `'${value.replaceAll("'", "'\\''")}'`;
}

export async function writeOpenCodeSupervisorShim(binDir: string): Promise<void> {
  const shim = join(binDir, 'opencode');
  await writeFile(shim, [
    '#!/bin/sh',
    `exec ${shellQuote(process.execPath)} ${shellQuote(SUPERVISOR_MODULE)} "$@"`,
    '',
  ].join('\n'), { mode: 0o755 });
  await chmod(shim, 0o755);
}

export async function terminateOrphanedOpenCodeSupervisors(
  directories: IntegrationDirectories,
): Promise<void> {
  const results = await Promise.allSettled([
    terminateOpenCodeSupervisors(openCodePaths(directories)),
    terminateOpenCodeSupervisors(openCodePaths(directories, 'remote-controller')),
  ]);
  const errors = results.flatMap(result => result.status === 'rejected' ? [result.reason] : []);
  if (errors.length) throw new AggregateError(errors, 'Failed to clean up OpenCode state.');
}

async function terminateOpenCodeSupervisors(paths: OpenCodePaths): Promise<void> {
  const failures: string[] = [];
  const deadline = Date.now() + 5_000;
  let records = await readSupervisorStateRecords(paths);
  while (Date.now() < deadline) {
    records = await readSupervisorStateRecords(paths);
    if (!records.flatMap(({ state }) => processIdentities(state)).some(identityAlive)) break;
    await Bun.sleep(20);
  }
  records = await readSupervisorStateRecords(paths);
  for (const record of records) {
    const survivors = processIdentities(record.state).filter(identityAlive);
    if (survivors.length === 0) continue;

    const latest = await readJsonFile<OpenCodeProcessState>(record.path);
    if (
      !latest
      || latest.generationId !== record.state.generationId
    ) {
      failures.push(
        `OpenCode generation ${record.state.generationId} survived without a matching signal-safe record`,
      );
      continue;
    }
    const signalable = processIdentities(latest).filter(identityAlive);
    for (const identity of signalable) {
      try {
        if (identityAlive(identity)) process.kill(identity.pid, 'SIGKILL');
      } catch {
      }
    }
    const signalDeadline = Date.now() + 1_000;
    while (Date.now() < signalDeadline && signalable.some(identityAlive)) {
      await Bun.sleep(10);
    }
    const remaining = signalable.filter(identityAlive).map(({ pid }) => pid);
    failures.push(
      `OpenCode wrapper ${latest.wrapperPid} (provider ${latest.providerPid}, mode ${latest.mode})`
      + ` survived Garcon stop; signaled owned identities ${signalable.map(({ pid }) => pid).join(', ')}`,
      ...remaining.map((pid) => `OpenCode identity ${pid} survived its cleanup SIGKILL`),
    );
  }
  if (failures.length > 0) {
    throw new Error(`OpenCode process cleanup failed for ${paths.root}:\n${failures.join('\n')}`);
  }
}

export async function readExecutionSupervisorStates(fixture: IntegrationFixture): Promise<OpenCodeProcessState[]> {
  return (await readSupervisorStates(fixture.executionDirs))
    .filter(record => fixture.executionProcessIds.has(record.parentPid));
}

export async function readSupervisorStates(
  directories: IntegrationDirectories,
): Promise<OpenCodeProcessState[]> {
  return (await readSupervisorStateRecords(openCodePaths(directories))).map(({ state }) => state);
}

interface OpenCodeSupervisorStateRecord {
  path: string;
  state: OpenCodeProcessState;
}

function processIdentities(state: OpenCodeProcessState): OpenCodeProcessIdentity[] {
  const identities = new Map<string, OpenCodeProcessIdentity>();
  const add = (identity: OpenCodeProcessIdentity) => {
    identities.set(`${identity.pid}:${identity.startTimeTicks}`, identity);
  };
  add({
    pid: state.wrapperPid,
    startTimeTicks: state.wrapperStartTimeTicks,
  });
  if (state.providerPid > 0 && state.providerStartTimeTicks) {
    add({
      pid: state.providerPid,
      startTimeTicks: state.providerStartTimeTicks,
    });
  }
  for (const identity of state.providerOwnedProcesses ?? []) add(identity);
  return [...identities.values()];
}

function identityAlive(identity: OpenCodeProcessIdentity): boolean {
  return processIdentityAlive(identity.pid, identity.startTimeTicks);
}

async function readSupervisorStateRecords(
  paths: OpenCodePaths,
): Promise<OpenCodeSupervisorStateRecord[]> {
  const processStateDir = paths.processState;
  let entries: string[];
  try {
    entries = readdirSync(processStateDir);
  } catch {
    return [];
  }
  const records: OpenCodeSupervisorStateRecord[] = [];
  for (const entry of entries) {
    if (!entry.startsWith('wrapper-') || !entry.endsWith('.json') || entry.includes('.tmp-')) {
      continue;
    }
    const path = join(processStateDir, entry);
    const state = await readJsonFile<OpenCodeProcessState>(path);
    if (state) records.push({ path, state });
  }
  return records;
}

function readSupervisorStatesSync(processStateDir: string): OpenCodeProcessState[] {
  let entries: string[];
  try {
    entries = readdirSync(processStateDir);
  } catch {
    return [];
  }
  const states: OpenCodeProcessState[] = [];
  for (const entry of entries) {
    if (!entry.startsWith('wrapper-') || !entry.endsWith('.json') || entry.includes('.tmp-')) {
      continue;
    }
    try {
      states.push(JSON.parse(readFileSync(join(processStateDir, entry), 'utf8')));
    } catch {
    }
  }
  return states;
}

function readGlobalEventCaptures(proxyDir: string): Record<string, string> {
  let entries: string[];
  try {
    entries = readdirSync(proxyDir);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return {};
    throw error;
  }
  const captures: Record<string, string> = {};
  for (const pid of entries.filter((entry) => /^\d+$/.test(entry))) {
    try {
      captures[pid] = readFileSync(join(proxyDir, pid, OPENCODE_GLOBAL_EVENT_CAPTURE), 'utf8');
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
  }
  return captures;
}

export async function waitForSupervisorExit(
  states: readonly OpenCodeProcessState[],
  timeoutMs = 10_000,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  const identities = states.flatMap(processIdentities);
  while (Date.now() < deadline) {
    if (identities.every((identity) => !identityAlive(identity))) return;
    await Bun.sleep(20);
  }
  const survivors = identities.filter(identityAlive).map(({ pid }) => pid);
  throw new Error(
    `OpenCode supervisor identities still alive after Garcon crash: ${survivors.join(', ')}`,
  );
}

export async function killScriptedOpenCodeProvider(
  state: OpenCodeProcessState,
  signal: NodeJS.Signals = 'SIGKILL',
  timeoutMs = 10_000,
): Promise<void> {
  if (!state.providerPid || !state.providerStartTimeTicks) {
    throw new Error('OpenCode supervisor state has no verified provider process identity.');
  }
  const identity: OpenCodeProcessIdentity = {
    pid: state.providerPid,
    startTimeTicks: state.providerStartTimeTicks,
  };
  if (!identityAlive(identity)) {
    throw new Error('OpenCode provider process exited before the test could kill it.');
  }
  process.kill(identity.pid, signal);
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (!identityAlive(identity)) return;
    await Bun.sleep(20);
  }
  throw new Error(`OpenCode provider process ${identity.pid} survived ${signal}.`);
}

export function scriptedOpenCodeStartRequest(input: {
  chatId: string;
  projectPath: string;
  command: string;
  permissionMode?: StartChatCommandRequest['permissionMode'];
  images?: StartChatCommandRequest['images'];
  model?: StartChatCommandRequest['model'];
  thinkingMode?: StartChatCommandRequest['thinkingMode'];
}): StartChatCommandRequest {
  return {
    origin: 'interactive',
    clientRequestId: crypto.randomUUID(),
    clientMessageId: crypto.randomUUID(),
    chatId: input.chatId,
    agentId: 'opencode',
    projectPath: input.projectPath,
    model: input.model ?? OPENCODE_TEST_MODEL,
    permissionMode: input.permissionMode ?? 'bypassPermissions',
    thinkingMode: input.thinkingMode ?? OPENCODE_TEST_THINKING_MODE,
    agentSettings: OPENCODE_AGENT_SETTINGS,
    command: input.command,
    ...(input.images ? { images: input.images } : {}),
  };
}

export function scriptedOpenCodeRunRequest(input: {
  chatId: string;
  command: string;
  permissionMode?: AgentRunCommandRequest['permissionMode'];
  model?: AgentRunCommandRequest['model'];
  thinkingMode?: AgentRunCommandRequest['thinkingMode'];
}): Omit<AgentRunCommandRequest, 'transcriptViewId'> {
  return {
    clientRequestId: crypto.randomUUID(),
    clientMessageId: crypto.randomUUID(),
    chatId: input.chatId,
    command: input.command,
    permissionMode: input.permissionMode ?? 'bypassPermissions',
    thinkingMode: input.thinkingMode ?? OPENCODE_TEST_THINKING_MODE,
    agentSettings: OPENCODE_AGENT_SETTINGS,
    model: input.model ?? OPENCODE_TEST_MODEL,
  };
}

export async function nativeServiceHeaders(fixture: IntegrationFixture): Promise<HeadersInit> {
  const file = join(openCodePaths(fixture.executionDirs).xdgState, 'opencode', 'service.json');
  const { password } = await Bun.file(file).json() as { password: string };
  return { authorization: `Basic ${btoa('opencode:' + password)}`, 'content-type': 'application/json' };
}

export interface OpenCodeNativeSession {
  agentSessionId: string;
  artificialPath: string;
  databasePath: string;
}

export async function openCodeNativeSession(
  fixture: IntegrationFixture,
  chatId: string,
): Promise<OpenCodeNativeSession> {
  const chat = await waitForPersistedNativeSession({
    directories: fixture.dirs,
    chatId,
    agentId: 'opencode',
  });
  const agentSessionId = typeof chat.agentSessionId === 'string' ? chat.agentSessionId : '';
  const nativeSession = chat.nativeSession && typeof chat.nativeSession === 'object'
    ? chat.nativeSession as Record<string, unknown>
    : null;
  const value = nativeSession?.value && typeof nativeSession.value === 'object'
    ? nativeSession.value as Record<string, unknown>
    : null;
  const artificialPath = typeof value?.path === 'string' ? value.path : '';
  if (!agentSessionId || artificialPath !== `!opencode:${agentSessionId}`) {
    throw new Error(`Chat ${chatId} has an invalid OpenCode native identity.`);
  }
  const executorId = effectiveExecutorId(typeof chat.executorId === 'string' ? chat.executorId : null);
  return {
    agentSessionId,
    artificialPath,
    databasePath: openCodePaths(fixture.executionDirs, openCodeStateOwner(fixture, executorId)).database,
  };
}

export interface OpenCodeSessionRows {
  messages: Array<{ id: string; time_created: number; data: Record<string, unknown> }>;
  parts: Array<{
    id: string;
    message_id: string;
    time_created: number;
    data: Record<string, unknown>;
  }>;
}

export function readOpenCodeSessionRows(native: OpenCodeNativeSession): OpenCodeSessionRows {
  const database = new Database(native.databasePath, { readonly: true, strict: true });
  try {
    const messages = database.query(`
      SELECT id, json_set(data, '$.type', type) AS data, time_created
      FROM session_message
      WHERE session_id = ?
      ORDER BY seq
    `).all(native.agentSessionId) as Array<{
      id: string;
      data: string;
      time_created: number;
    }>;
    const parts = database.query(`
      SELECT message_id || '/' || type || '/' || coalesce(call_id, ordinal) AS id,
        message_id, json_set(data, '$.type', type) AS data, time_created
      FROM session_part
      WHERE session_id = ?
      ORDER BY time_created, ordinal
    `).all(native.agentSessionId) as Array<{
      id: string;
      message_id: string;
      data: string;
      time_created: number;
    }>;
    return {
      messages: messages.map((row) => ({
        id: row.id,
        time_created: row.time_created,
        data: JSON.parse(row.data) as Record<string, unknown>,
      })),
      parts: parts.map((row) => ({
        id: row.id,
        message_id: row.message_id,
        time_created: row.time_created,
        data: JSON.parse(row.data) as Record<string, unknown>,
      })),
    };
  } finally {
    database.close();
  }
}

export function holdOpenCodeTurnAfterTool(
  fixture: IntegrationFixture,
  model: FakeChatCompletionsModel,
  reply: ChatCompletionsBlock[],
  chatId?: string,
): HeldChatCompletionsTurn {
  const toolId = `opencode-ready-${crypto.randomUUID()}`;
  const afterIndex = fixture.client.markEvents();
  model.scriptTurn([chatCompletionsToolUse(toolId, 'shell', { command: 'printf ready' })]);
  const held = model.scriptHeldTurn(reply);
  return {
    requested: held.requested.then(async (request) => {
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages'
          && (chatId === undefined || event.chatId === chatId)
          && event.messages.some(({ message }) => message.type === 'bash-tool-use' && message.toolId === toolId),
        'OpenCode prompt delivered',
        { afterIndex },
      );
      return request;
    }),
    release: () => held.release(),
  };
}

export async function waitForOpenCodeSteer(
  fixture: IntegrationFixture,
  chatId: string,
  text: string,
): Promise<void> {
  const native = await openCodeNativeSession(fixture, chatId);
  const database = new Database(native.databasePath, { readonly: true, strict: true });
  try {
    const pending = database.query(`
      SELECT 1 FROM session_inbox
      WHERE session_id = ? AND type = 'user' AND delivery = 'steer' AND json_extract(payload, '$.text') = ?
    `);
    const deadline = Date.now() + 10_000;
    while (!pending.get(native.agentSessionId, text)) {
      if (Date.now() >= deadline) throw new Error('OpenCode did not persist the steer at the active tool boundary');
      await Bun.sleep(10);
    }
  } finally {
    database.close();
  }
}

export function readOpenCodeSessionCount(databasePath: string): number {
  const database = new Database(databasePath, { readonly: true, strict: true });
  try {
    const row = database.query('SELECT COUNT(*) AS count FROM session_v2').get() as {
      count: number;
    } | null;
    return row?.count ?? 0;
  } finally {
    database.close();
  }
}

export function readOpenCodeSessionDirectory(native: OpenCodeNativeSession): string | null {
  const database = new Database(native.databasePath, { readonly: true, strict: true });
  try {
    const row = database.query('SELECT directory FROM session_v2 WHERE id = ?')
      .get(native.agentSessionId) as { directory: string } | null;
    return row?.directory ?? null;
  } finally {
    database.close();
  }
}

export function readOpenCodeSessionPermission(
  native: OpenCodeNativeSession,
): Array<{ action: string; resource: string; effect: string }> | undefined {
  const database = new Database(native.databasePath, { readonly: true, strict: true });
  try {
    const row = database.query('SELECT permission FROM session_v2 WHERE id = ?')
      .get(native.agentSessionId) as { permission: string | null } | null;
    if (!row?.permission) return undefined;
    return JSON.parse(row.permission) as Array<{
      action: string;
      resource: string;
      effect: string;
    }>;
  } finally {
    database.close();
  }
}

import {
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  rm,
  utimes,
  writeFile,
} from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { OpenCodeProcessState } from './opencode-process-supervisor.js';
import { hasNodeErrorCode } from './filesystem-fixture.js';
import {
  DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID,
  DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
  DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID,
  type AgentId,
} from '../../contract/agents.js';
import type { SettingsChangedMessage } from '../../contract/ws-events.js';
import { FakeAnthropicServer } from './fake-anthropic-server.js';
import { FakeOpenAiServer } from './fake-openai-server.js';
import { FakeOpenAiResponsesServer } from './fake-openai-responses-server.js';
import {
  GarconApiError,
  GarconTestClient,
  httpFailureIdentity,
  type GarconTestClientOptions,
  type ConfiguredDirectTestAgent,
  type ConfiguredTestProvider,
  type DirectTestAgents,
} from './garcon-client.js';
import { startupPreferencesFailureMessages } from './startup-preferences-observer.js';
import {
  classifyStrays,
  configDirMarker,
  failingStrays,
  linuxUptimeTicks,
  reapFixtureStrays,
  recordStrays,
  strayLine,
  suiteStraySinks,
} from './fixture-strays.js';
import { GarconProcess, isolatedEnvironment, type FixtureStop, type GarconProcessOptions } from './garcon-process.js';
import { ExecutionBackendFixture, executionBackend, type ExecutionBackend, type ExecutorReadiness } from './execution-backend.js';

const REPO_ROOT = fileURLToPath(new URL('../..', import.meta.url));
const ARTIFACT_ROOT = join(REPO_ROOT, 'integration-tests', 'artifacts', 'server');
let chatIdSequence = 0;

async function settleSearchStartup(garcon: GarconProcess, client: GarconTestClient): Promise<void> {
  const status = await client.waitForSearchPhase(['disabled', 'ready'], { timeoutMs: 60_000, trace: 'omit' });
  if (status.phase !== 'disabled') return;
  const remaining = garcon.startedAt + 300 - performance.now();
  if (remaining > 0) await Bun.sleep(remaining);
}

function directAgent(
  agentId: AgentId,
  provider: ConfiguredTestProvider,
): ConfiguredDirectTestAgent {
  return {
    agentId,
    provider,
    agentSettings: { ownerId: agentId, schemaVersion: 1, values: {} },
  };
}

export interface IntegrationDirectories {
  root: string;
  config: string;
  workspace: string;
  project: string;
  home: string;
}

export interface GarconRestartTimings {
  closeMs: number;
  seedMs: number;
  listenMs: number;
  reconnectMs: number;
}

export interface IntegrationFixtureOptions {
  executionBackend?: ExecutionBackend;
  windowsFinalTeardown?: FixtureStop;
  executorReadiness?: ExecutorReadiness;
  remoteExecutorBinary?: string;
  observeStartupEvents?: boolean;
  interceptExecutorConnection?: (url: URL) => Promise<string>;
  projectRoots?: 'shared' | 'separate';
  projectBase?: 'project' | 'fixture-root';
  sharedConfigRoot?: boolean;
  chatTitleEnabled?: boolean;
  chatTitleAgent?: keyof DirectTestAgents;
  forbiddenPersistedValues?: readonly string[];
  prepareWorkspace?: (directories: IntegrationDirectories) => Promise<void>;
  prepareControllerWorkspace?: (directories: IntegrationDirectories) => Promise<void>;
  prepareRemoteController?: (directories: IntegrationDirectories) => Promise<Record<string, string>>;
  afterGarconStop?: (directories: IntegrationDirectories) => Promise<void>;
  extraDiagnostics?: (directories: IntegrationDirectories) => Record<string, unknown>;
  resolveServerEnvironment?: (
    directories: IntegrationDirectories,
  ) => Record<string, string>;
  redactSensitiveDiagnostics?: boolean;
  serverEnvironment?: Record<string, string>;
  controllerEnvironment?: Record<string, string>;
  executorEnvironment?: Record<string, string>;
  namedWorkspace?: string;
  controllerBinary?: string;
}

const OPENCODE_STATE_PATH_VARIABLES = [
  'OPENCODE_DB',
  'OPENCODE_CONFIG',
  'OPENCODE_TEST_MANAGED_CONFIG_DIR',
  'XDG_CONFIG_HOME',
  'XDG_DATA_HOME',
  'XDG_STATE_HOME',
  'XDG_CACHE_HOME',
  'TMPDIR',
  'npm_config_cache',
  'GARCON_TEST_OPENCODE_PROCESS_STATE',
  'GARCON_TEST_OPENCODE_PROXY_DIR',
] as const;

function assertDistinctOpenCodeStatePaths(
  controllerEnvironment: Record<string, string>,
  executionEnvironment: Record<string, string>,
): void {
  for (const key of OPENCODE_STATE_PATH_VARIABLES) {
    const controller = controllerEnvironment[key];
    const worker = executionEnvironment[key];
    if (controller && worker && resolve(REPO_ROOT, controller) === resolve(REPO_ROOT, worker)) {
      throw new Error(`Remote integration fixture requires distinct controller and worker ${key} paths.`);
    }
  }
}

const SENSITIVE_ENVIRONMENT_NAME =
  /(?:api[_-]?key|auth[_-]?token|credential|password|secret|token)/i;

function sensitiveEnvironmentValues(environment: Record<string, string>): string[] {
  return [...new Set(Object.entries(environment)
    .filter(([name, value]) => SENSITIVE_ENVIRONMENT_NAME.test(name) && value.length > 0)
    .map(([, value]) => value))];
}

async function directoryContainsAnyValue(
  directory: string,
  values: readonly Buffer[],
): Promise<boolean> {
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name);
    try {
      if (entry.isDirectory()) {
        if (await directoryContainsAnyValue(path, values)) return true;
        continue;
      }
      if (!entry.isFile()) continue;
      const contents = await readFile(path);
      if (values.some((value) => contents.indexOf(value) >= 0)) return true;
    } catch (error) {
      if (!hasNodeErrorCode(error, 'ENOENT')) throw error;
    }
  }
  return false;
}

export async function assertSensitiveValuesNotPersisted(input: {
  directory: string;
  diagnostics: unknown;
  values: readonly string[];
}): Promise<void> {
  const values = [...new Set(input.values.filter((value) => value.length > 0))];
  if (values.length === 0) return;
  const diagnostics = JSON.stringify(input.diagnostics) ?? '';
  if (
    values.some((value) => diagnostics.includes(value))
    || await directoryContainsAnyValue(
      input.directory,
      values.map((value) => Buffer.from(value)),
    )
  ) {
    throw new Error('A sensitive integration credential was persisted by the test workflow.');
  }
}

interface IntegrationProcessRunDiagnostics {
  serverLogs: readonly string[];
  clients: Array<{
    name: string;
    httpExchanges: ReturnType<GarconTestClient['exchanges']>;
    websocketEvents: ReturnType<GarconTestClient['eventRecords']>;
  }>;
}

export interface IntegrationDiagnostics {
  directories: IntegrationDirectories;
  processRuns: readonly IntegrationProcessRunDiagnostics[];
  executionBackend: ExecutionBackend;
  workerLogs: readonly string[];
  providers: {
    openAi: {
      requests: ReturnType<FakeOpenAiServer['requests']>;
      protocolViolations: ReturnType<FakeOpenAiServer['protocolViolations']>;
    };
    openAiResponses: {
      requests: ReturnType<FakeOpenAiResponsesServer['diagnosticRequests']>;
      protocolViolations: ReturnType<FakeOpenAiResponsesServer['protocolViolations']>;
    };
    anthropic: {
      requests: ReturnType<FakeAnthropicServer['diagnosticRequests']>;
      protocolViolations: ReturnType<FakeAnthropicServer['protocolViolations']>;
    };
  };
}

function redactedErrorDetails(error: unknown): unknown {
  if (!(error instanceof Error)) return error === undefined ? null : '[REDACTED]';
  const stackFrames = error.stack
    ?.split('\n')
    .slice(1)
    .filter((line) => line.trimStart().startsWith('at '))
    .join('\n');
  return {
    name: error.name,
    message: '[REDACTED]',
    ...(error instanceof GarconApiError ? httpFailureIdentity(error.status, error.body) : undefined),
    ...(stackFrames ? { stack: `[REDACTED]\n${stackFrames}` } : {}),
  };
}

function redactedFailure(error: unknown, artifact: string | null, diagnostics: string): Error {
  const original = error instanceof Error ? error : new Error(String(error));
  const http = original instanceof GarconApiError
    ? httpFailureIdentity(original.status, original.body)
    : undefined;
  const stackFrames = original.stack
    ?.split('\n')
    .slice(1)
    .filter((line) => line.trimStart().startsWith('at '))
    .join('\n');
  const result = new Error([
    'Credential-backed integration test failed; sensitive failure content was redacted.',
    ...(http ? [`HTTP failure: ${http.status}${http.errorCode ? ` (${http.errorCode})` : ''}`] : []),
    ...(artifact ? [`Integration diagnostics: ${artifact}`] : []),
    diagnostics,
  ].join('\n'));
  result.name = original.name;
  if (stackFrames) result.stack = `${result.name}: ${result.message}\n${stackFrames}`;
  return result;
}

type SetupPhase =
  | 'directories'
  | 'fake-providers'
  | 'workspace'
  | 'backend'
  | 'connect'
  | 'ping'
  | 'openai-provider'
  | 'openai-responses-provider'
  | 'anthropic-provider'
  | 'update-settings'
  | 'settings-event';

function setupFailure(error: unknown) {
  if (error instanceof GarconApiError) {
    return { kind: 'http', ...httpFailureIdentity(error.status, error.body) };
  }
  const timeout = error instanceof Error
    && /^POST \/api\/v1\/api-providers did not respond within (\d+) ms$/.exec(error.message);
  return timeout ? { kind: 'timeout', timeoutMs: Number(timeout[1]) } : { kind: 'error' };
}

function validProcessIdentity(pid: number, ticks: string | null): boolean {
  return Number.isSafeInteger(pid) && pid > 0 && typeof ticks === 'string' && /^[0-9]{1,20}$/.test(ticks);
}

async function supervisorOwnership(root: string) {
  const supervisors = [];
  for (const owner of ['opencode', 'opencode-local']) {
    const directory = join(root, owner, 'process-state');
    const entries = await readdir(directory, { withFileTypes: true }).catch(() => []);
    for (const entry of entries) {
      if (!entry.isFile() || !/^wrapper-[0-9]+\.json$/.test(entry.name)) continue;
      try {
        const record: OpenCodeProcessState = JSON.parse(await readFile(join(directory, entry.name), 'utf8'));
        const { generationId, wrapperPid, wrapperStartTimeTicks, providerPid, providerStartTimeTicks } = record;
        if (typeof generationId !== 'string' ||
          !/^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i.test(generationId) ||
          !validProcessIdentity(wrapperPid, wrapperStartTimeTicks) || entry.name !== `wrapper-${wrapperPid}.json`) continue;
        const providerOwnedProcesses = Array.isArray(record.providerOwnedProcesses)
          ? record.providerOwnedProcesses.flatMap((identity) =>
            identity && validProcessIdentity(identity.pid, identity.startTimeTicks)
              ? [{ pid: identity.pid, startTimeTicks: identity.startTimeTicks }] : [])
          : [];
        supervisors.push({
          owner, generationId, wrapperPid, wrapperStartTimeTicks,
          ...(validProcessIdentity(providerPid, providerStartTimeTicks) ? { providerPid, providerStartTimeTicks } : {}),
          providerOwnedProcesses,
        });
      } catch {
        continue;
      }
    }
  }
  return supervisors;
}

class FixtureSetupDiagnostics {
  readonly #id = crypto.randomUUID();
  readonly #phases: Array<{ phase: SetupPhase; startedAt: number }> = [];

  async reportStopFailure(root: string): Promise<void> {
    const path = join(ARTIFACT_ROOT, `fixture-cleanup-${this.#id}.json`);
    const diagnostic = { failedHook: 'afterGarconStop', supervisors: await supervisorOwnership(root) };
    await mkdir(ARTIFACT_ROOT, { recursive: true });
    await writeFile(path, JSON.stringify(diagnostic, null, 2));
    console.error(`Integration cleanup diagnostics: ${path}`);
  }

  begin(phase: SetupPhase): void {
    this.#phases.push({ phase, startedAt: performance.now() });
  }

  async report(
    error: unknown,
    executionBackend: ExecutionBackend,
    backend: ExecutionBackendFixture | null,
    controller: GarconProcess | null,
    client: GarconTestClient | null,
  ): Promise<void> {
    const failedAt = performance.now();
    const phases = this.#phases.map(({ phase, startedAt }, index) => ({
      phase,
      elapsedMs: (this.#phases[index + 1]?.startedAt ?? failedAt) - startedAt,
    }));
    const diagnostic = {
      executionBackend,
      failedPhase: phases.at(-1)?.phase,
      failure: setupFailure(error),
      phases,
      controller: controller && {
        running: controller.isRunning,
        logLineCount: controller.diagnosticLogs.length,
      },
      workerLogLineCount: backend?.diagnosticLogs.length,
      client: client && {
        httpStatuses: client.exchanges().map(({ status }) => status),
        websocketEventCount: client.markEvents(),
      },
    };
    const path = join(ARTIFACT_ROOT, `fixture-setup-${this.#id}.json`);
    await mkdir(ARTIFACT_ROOT, { recursive: true });
    await writeFile(path, JSON.stringify(diagnostic, null, 2));
    console.error(`Integration diagnostics: ${path}`);
  }
}

export class IntegrationFixture {
  readonly dirs: IntegrationDirectories;
  readonly executionDirs: IntegrationDirectories;
  readonly #backend: ExecutionBackendFixture;
  readonly #executorReadiness: ExecutorReadiness;
  readonly #settleSearchStartup: boolean;
  readonly fakeProviders: {
    openAi: FakeOpenAiServer;
    openAiResponses: FakeOpenAiResponsesServer;
    anthropic: FakeAnthropicServer;
  };
  readonly directAgents: DirectTestAgents;
  readonly setupSettingsVersion: number;
  readonly #forbiddenPersistedValues: readonly string[];
  readonly #redactSensitiveDiagnostics: boolean;
  readonly #serverEnvironment: Record<string, string>;
  readonly #controllerBinary: string | undefined;
  readonly #workspaceName: string | undefined;
  readonly #windowsFinalTeardown: FixtureStop | undefined;
  readonly #afterGarconStop?: (directories: IntegrationDirectories) => Promise<void>;
  readonly #extraDiagnostics?: (directories: IntegrationDirectories) => Record<string, unknown>;
  garcon: GarconProcess;
  client: GarconTestClient;
  readonly #clients = new Map<string, GarconTestClient>();
  readonly #completedRuns: IntegrationProcessRunDiagnostics[] = [];
  #disposed = false;
  #controllerCrashTicks: number | null = null;
  #workerCrashTicks: number | null = null;

  private constructor(input: {
    dirs: IntegrationDirectories;
    executionDirs: IntegrationDirectories;
    backend: ExecutionBackendFixture;
    executorReadiness: ExecutorReadiness;
    settleSearchStartup: boolean;
    fakeProviders: IntegrationFixture['fakeProviders'];
    garcon: GarconProcess;
    client: GarconTestClient;
    directAgents: DirectTestAgents;
    setupSettingsVersion: number;
    forbiddenPersistedValues?: readonly string[];
    redactSensitiveDiagnostics?: boolean;
    serverEnvironment?: Record<string, string>;
    controllerBinary?: string;
    workspaceName?: string;
    windowsFinalTeardown?: FixtureStop;
    afterGarconStop?: (directories: IntegrationDirectories) => Promise<void>;
    extraDiagnostics?: (directories: IntegrationDirectories) => Record<string, unknown>;
  }) {
    this.dirs = input.dirs;
    this.executionDirs = input.executionDirs;
    this.#backend = input.backend;
    this.#executorReadiness = input.executorReadiness;
    this.#settleSearchStartup = input.settleSearchStartup;
    this.fakeProviders = input.fakeProviders;
    this.garcon = input.garcon;
    this.client = input.client;
    this.#clients.set('primary', input.client);
    this.directAgents = input.directAgents;
    this.setupSettingsVersion = input.setupSettingsVersion;
    this.#forbiddenPersistedValues = [...(input.forbiddenPersistedValues ?? [])];
    this.#redactSensitiveDiagnostics = input.redactSensitiveDiagnostics === true;
    this.#serverEnvironment = { ...(input.serverEnvironment ?? {}) };
    this.#controllerBinary = input.controllerBinary;
    this.#workspaceName = input.workspaceName;
    this.#windowsFinalTeardown = process.platform === 'win32' ? input.windowsFinalTeardown : undefined;
    this.#afterGarconStop = input.afterGarconStop;
    this.#extraDiagnostics = input.extraDiagnostics;
  }

  static async create(options: IntegrationFixtureOptions = {}): Promise<IntegrationFixture> {
    const backendKind = options.executionBackend ?? executionBackend();
    const setupDiagnostics = new FixtureSetupDiagnostics();
    const cleanup: Array<() => void | Promise<void>> = [];
    let garcon: GarconProcess | null = null;
    let client: GarconTestClient | null = null;
    let backend: ExecutionBackendFixture | null = null;
    try {
      setupDiagnostics.begin('directories');
      const root = await mkdtemp(join(tmpdir(), 'garcon-integration-'));
      cleanup.push(() => rm(root, { recursive: true, force: true }));
      const configDir = join(root, 'config');
      const dirs: IntegrationDirectories = {
        root,
        config: configDir,
        workspace: options.namedWorkspace
          ? join(configDir, `workspace-${options.namedWorkspace}`)
          : join(root, 'workspace'),
        project: options.projectBase === 'fixture-root' ? root : join(root, 'project'),
        home: join(root, 'home'),
      };
      const executorReadiness = options.executorReadiness ?? (options.observeStartupEvents ? 'primary' : 'primary-and-bulk');
      const waitForSearchStartup = !options.observeStartupEvents && !!process.env.GARCON_TEST_TRACE_DIR;
      const workerConfigDir = options.sharedConfigRoot ? configDir : join(root, 'worker-config');
      const executionDirs: IntegrationDirectories = backendKind === 'local' ? dirs : {
        ...dirs,
        project: options.projectRoots === 'separate' ? join(root, 'worker-project') : dirs.project,
        config: workerConfigDir,
        workspace: join(workerConfigDir, 'executor'),
        home: join(root, 'worker-home'),
      };
      const directories = new Set([...Object.values(dirs), ...Object.values(executionDirs)]);
      const created = await Promise.allSettled([...directories].map(directory => mkdir(directory, { recursive: true })));
      for (const result of created) {
        if (result.status === 'rejected') throw result.reason;
      }
      const afterStop = options.afterGarconStop;
      if (afterStop) cleanup.push(async () => {
        try {
          await afterStop(executionDirs);
        } catch {
          await setupDiagnostics.reportStopFailure(root).catch(() => {
            console.error('Integration fixture afterGarconStop failed and cleanup diagnostics could not be written.');
          });
        }
      });

      setupDiagnostics.begin('fake-providers');
      const openAi = FakeOpenAiServer.start();
      cleanup.push(() => openAi.stop());
      const openAiResponses = FakeOpenAiResponsesServer.start();
      cleanup.push(() => openAiResponses.stop());
      const anthropic = FakeAnthropicServer.start();
      cleanup.push(() => anthropic.stop());
      const fakeProviders = { openAi, openAiResponses, anthropic };

      setupDiagnostics.begin('workspace');
      const resolvedEnvironment = options.resolveServerEnvironment?.(executionDirs) ?? {};
      await options.prepareControllerWorkspace?.(dirs);
      await options.prepareWorkspace?.(executionDirs);
      const serverEnvironment = {
        ...(options.serverEnvironment ?? {}),
        ...resolvedEnvironment,
      };
      const executionEnvironment = { ...serverEnvironment, ...options.executorEnvironment };
      let controllerEnvironment = backendKind === 'local' ? executionEnvironment : serverEnvironment;
      if (backendKind !== 'local') {
        if (options.prepareRemoteController) {
          controllerEnvironment = {
            ...options.serverEnvironment,
            ...await options.prepareRemoteController(dirs),
          };
        }
      }
      controllerEnvironment = { ...controllerEnvironment, ...options.controllerEnvironment };
      if (backendKind !== 'local') {
        assertDistinctOpenCodeStatePaths(
          isolatedEnvironment(dirs.home, controllerEnvironment),
          isolatedEnvironment(executionDirs.home, executionEnvironment),
        );
      }
      setupDiagnostics.begin('backend');
      backend = new ExecutionBackendFixture(
        backendKind, executionDirs, executionEnvironment, options.interceptExecutorConnection, options.remoteExecutorBinary,
      );
      cleanup.push(() => backend?.stop());
      const started = await backend.start({
        repoRoot: REPO_ROOT,
        configDir: dirs.config,
        workspaceDir: dirs.workspace,
        controllerBinary: options.controllerBinary,
        workspaceName: options.namedWorkspace,
        projectDir: dirs.project,
        homeDir: dirs.home,
        environment: controllerEnvironment,
        redactEnvironmentValues: options.redactSensitiveDiagnostics,
      }, executorReadiness);
      garcon = started;
      cleanup.push(() => started.stop());
      setupDiagnostics.begin('connect');
      client = await GarconTestClient.connect(garcon.baseUrl, {
        authToken: garcon.authToken,
        executorId: backend.executorId,
        redactSensitiveDiagnostics: options.redactSensitiveDiagnostics,
        beforeConnect: waitForSearchStartup ? (client) => settleSearchStartup(started, client) : undefined,
      });
      cleanup.push(() => client?.close());
      setupDiagnostics.begin('ping');
      await client.ping();
      setupDiagnostics.begin('openai-provider');
      const openAiProvider = await client.createOpenAiProvider(fakeProviders.openAi.baseUrl);
      setupDiagnostics.begin('openai-responses-provider');
      const openAiResponsesProvider = await client.createOpenAiResponsesProvider(
        fakeProviders.openAiResponses.baseUrl,
      );
      setupDiagnostics.begin('anthropic-provider');
      const anthropicProvider = await client.createAnthropicProvider(fakeProviders.anthropic.baseUrl);
      const directAgents = {
        openAi: directAgent(
          DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
          openAiProvider,
        ),
        openAiResponses: directAgent(
          DIRECT_OPENAI_RESPONSES_COMPATIBLE_AGENT_ID,
          openAiResponsesProvider,
        ),
        anthropic: directAgent(
          DIRECT_ANTHROPIC_COMPATIBLE_AGENT_ID,
          anthropicProvider,
        ),
      } satisfies DirectTestAgents;
      const titleAgent = directAgents[options.chatTitleAgent ?? 'openAi'];
      const hasExplicitTitleAgent = options.chatTitleAgent !== undefined;
      const setupCursor = client.markEvents();
      setupDiagnostics.begin('update-settings');
      const setup = await client.updateSettings({
        ui: {
          chatTitle: options.chatTitleEnabled || hasExplicitTitleAgent ? {
            executorId: backend.executorId,
            enabled: options.chatTitleEnabled === true,
            agentId: titleAgent.agentId,
            model: titleAgent.provider.model,
            apiProviderId: titleAgent.provider.providerId,
            modelEndpointId: titleAgent.provider.endpointId,
            modelProtocol: titleAgent.provider.protocol,
            thinkingMode: 'none',
          } : { enabled: false },
        },
      });
      setupDiagnostics.begin('settings-event');
      await client.waitForEvent(
        (event): event is SettingsChangedMessage => event.type === 'settings-changed'
          && event.settings.version === setup.settings.version,
        `fixture setup settings revision ${setup.settings.version} on the primary socket`,
        { afterIndex: setupCursor },
      );
      return new IntegrationFixture({
        dirs,
        executionDirs,
        backend,
        executorReadiness,
        settleSearchStartup: waitForSearchStartup,
        fakeProviders,
        garcon,
        client,
        directAgents,
        setupSettingsVersion: setup.settings.version,
        forbiddenPersistedValues: [
          ...(options.forbiddenPersistedValues ?? []), ...sensitiveEnvironmentValues(executionEnvironment),
        ],
        redactSensitiveDiagnostics: options.redactSensitiveDiagnostics,
        serverEnvironment: controllerEnvironment,
        controllerBinary: options.controllerBinary,
        workspaceName: options.namedWorkspace,
        afterGarconStop: options.afterGarconStop ? () => options.afterGarconStop!(executionDirs) : undefined,
        windowsFinalTeardown: options.windowsFinalTeardown,
        extraDiagnostics: options.extraDiagnostics ? () => options.extraDiagnostics!(executionDirs) : undefined,
      });
    } catch (error) {
      await setupDiagnostics.report(error, backendKind, backend, garcon, client).catch(() => {
        console.error('Could not write integration fixture setup diagnostics.');
      });
      for (const release of cleanup.reverse()) {
        try {
          await release();
        } catch {
          console.error('Integration fixture setup cleanup failed.');
        }
      }
      throw error;
    }
  }

  newChatId(): string {
    chatIdSequence = (chatIdSequence + 1) % 1_000;
    return String(Date.now() * 1_000 + chatIdSequence);
  }

  get executionProcessIds(): ReadonlySet<number> { return this.#backend.executionProcessIds; }

  get hasRestartedController(): boolean { return this.#completedRuns.length > 0; }

  get executionLogs(): readonly string[] {
    return this.#backend.backend === 'local' ? this.garcon.logs : this.#backend.logs;
  }

  async connectObserver(
    name: string,
    options: Pick<GarconTestClientOptions, 'requestTimeoutMs'> = {},
  ): Promise<GarconTestClient> {
    const normalizedName = name.trim();
    if (!normalizedName || normalizedName === 'primary') {
      throw new Error('Observer name must be non-empty and cannot be "primary".');
    }
    if (this.#clients.has(normalizedName)) {
      throw new Error(`Integration client already exists: ${normalizedName}`);
    }
    const observer = await GarconTestClient.connect(this.garcon.baseUrl, {
      authToken: this.garcon.authToken,
      executorId: this.#backend.executorId,
      redactSensitiveDiagnostics: this.#redactSensitiveDiagnostics,
      requestTimeoutMs: options.requestTimeoutMs,
    });
    try {
      await observer.ping();
      this.#clients.set(normalizedName, observer);
      return observer;
    } catch (error) {
      await observer.close().catch(() => undefined);
      throw error;
    }
  }

  async restartGarcon(options: {
    beforeStart?: () => Promise<void>;
    beforeConnect?: GarconTestClientOptions['beforeConnect'];
    preserveExecutorWorker?: boolean;
    observeStartupEvents?: boolean;
    onTimings?: (timings: GarconRestartTimings) => void;
    onListenerReady?: GarconProcessOptions['onListenerReady'];
  } = {}): Promise<void> {
    const closeStarted = performance.now();
    await this.#closeClients();
    await this.garcon.stop();
    this.#noteControllerCrash();
    if (!options.preserveExecutorWorker) await this.#backend.stop();
    this.#archiveCurrentRun();
    this.#clients.clear();
    const seedStarted = performance.now();
    await options.beforeStart?.();
    const seededAt = performance.now();
    await this.#startReplacementGarcon(
      undefined, options.beforeConnect, options.observeStartupEvents, options.onTimings !== undefined, options.onListenerReady,
    );
    if (options.onTimings) {
      const timing = this.garcon.listenerTiming;
      if (!timing) throw new Error('Missing replacement listener timing.');
      options.onTimings({
        closeMs: seedStarted - closeStarted,
        seedMs: seededAt - seedStarted,
        listenMs: timing.probedAt - timing.spawnedAt,
        reconnectMs: performance.now() - timing.probedAt,
      });
    }
  }

  async crashAndRestartGarcon(options: {
    reusePort?: boolean;
    beforeStart?: () => Promise<void>;
    preserveExecutorWorker?: boolean;
    onListenerReady?: GarconProcessOptions['onListenerReady'];
  } = {}): Promise<void> {
    const previousPort = Number(new URL(this.garcon.baseUrl).port);
    await this.#closeClients();
    await this.garcon.crash();
    this.#noteControllerCrash();
    if (!options.preserveExecutorWorker) await this.#backend.stop();
    const expiredAt = new Date(Date.now() - 60_000);
    for (const directory of new Set([this.dirs.config, this.dirs.workspace])) {
      await utimes(join(directory, '.garcon-workspace.lock'), expiredAt, expiredAt);
    }
    this.#archiveCurrentRun();
    this.#clients.clear();
    await options.beforeStart?.();
    await this.#startReplacementGarcon(
      options.reusePort ? previousPort : undefined, undefined, undefined, undefined, options.onListenerReady,
    );
  }

  async stopExecutorWorker(): Promise<void> {
    await this.#backend.stop();
  }

  async crashAndRestartExecutorWorker(projectBasePath?: string): Promise<void> {
    this.#workerCrashTicks = linuxUptimeTicks();
    await this.#backend.crashAndRestartWorker(projectBasePath);
  }

  async directOpenAiNativePath(chatId: string): Promise<string> {
    const registry = JSON.parse(
      await readFile(join(this.dirs.workspace, 'chats.json'), 'utf8'),
    ) as { sessions?: Record<string, Record<string, unknown>> };
    const chat = registry.sessions?.[chatId];
    if (!chat) throw new Error(`Chat ${chatId} was not persisted before restart.`);
    if (chat.agentId !== DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID) {
      throw new Error(`Chat ${chatId} is not a direct OpenAI-compatible chat.`);
    }
    const nativeSession = chat.nativeSession && typeof chat.nativeSession === 'object'
      ? chat.nativeSession as Record<string, unknown>
      : null;
    const nativeValue = nativeSession?.value && typeof nativeSession.value === 'object'
      ? nativeSession.value as Record<string, unknown>
      : null;
    const sessionId = typeof chat.agentSessionId === 'string' ? chat.agentSessionId : '';
    if (
      nativeSession?.ownerId !== DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID
      || nativeSession.schemaVersion !== 1
      || nativeValue?.sessionId !== sessionId
      || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(sessionId)
    ) {
      throw new Error(`Chat ${chatId} has an unexpected native session reference.`);
    }
    return resolve(
      this.executionDirs.workspace, 'agent-data', DIRECT_OPENAI_CHAT_COMPLETIONS_COMPATIBLE_AGENT_ID,
      'direct-sessions-v1', `${sessionId}.jsonl`,
    );
  }

  diagnostics(): IntegrationDiagnostics {
    return {
      directories: this.dirs,
      executionBackend: this.#backend.backend,
      workerLogs: this.#backend.diagnosticLogs,
      processRuns: [...this.#completedRuns, this.#currentRunDiagnostics()],
      providers: {
        openAi: {
          requests: this.fakeProviders.openAi.requests(),
          protocolViolations: this.fakeProviders.openAi.protocolViolations(),
        },
        openAiResponses: {
          requests: this.fakeProviders.openAiResponses.diagnosticRequests(),
          protocolViolations: this.fakeProviders.openAiResponses.protocolViolations(),
        },
        anthropic: {
          requests: this.fakeProviders.anthropic.diagnosticRequests(),
          protocolViolations: this.fakeProviders.anthropic.protocolViolations(),
        },
      },
    };
  }

  async writeDiagnostics(testName: string, error?: unknown): Promise<string> {
    const safeName = testName.replace(/[^a-z0-9_-]+/gi, '-').replace(/^-|-$/g, '').toLowerCase();
    const path = join(ARTIFACT_ROOT, `${safeName || 'integration'}-${Date.now()}.json`);
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, JSON.stringify({
      testName,
      error: this.#redactSensitiveDiagnostics
        ? redactedErrorDetails(error)
        : error instanceof Error
          ? { name: error.name, message: error.message, stack: error.stack }
          : error === undefined ? null : String(error),
      ...this.#diagnosticsForOutput(),
    }, null, 2));
    return path;
  }

  describe(): string {
    if (this.#redactSensitiveDiagnostics) {
      return JSON.stringify(this.#diagnosticsForOutput(), null, 2);
    }
    return [
      `Directories: ${JSON.stringify(this.dirs, null, 2)}`,
      `Process runs:\n${JSON.stringify(this.diagnostics().processRuns, null, 2)}`,
      `OpenAI requests:\n${this.fakeProviders.openAi.describeRequests()}`,
      `Responses requests:\n${this.fakeProviders.openAiResponses.describeRequests()}`,
      `Anthropic requests:\n${this.fakeProviders.anthropic.describeRequests()}`,
    ].join('\n\n');
  }

  async dispose(): Promise<void> {
    if (this.#disposed) return;
    this.#disposed = true;
    const errors: unknown[] = [];
    try {
      await this.#closeClients();
    } catch (error) {
      errors.push(error);
    }
    try {
      await this.garcon.stop(this.#windowsFinalTeardown);
    } catch (error) {
      errors.push(error);
    }
    try {
      await this.#backend.stop(this.#windowsFinalTeardown);
    } catch (error) {
      errors.push(error);
    }
    try {
      this.fakeProviders.openAi.assertNoProtocolViolations();
      this.fakeProviders.openAiResponses.assertNoProtocolViolations();
      this.fakeProviders.anthropic.assertNoProtocolViolations();
      this.garcon.assertNoUnexpectedExit();
    } catch (error) {
      errors.push(error);
    }
    if (this.#afterGarconStop) {
      try {
        await this.#afterGarconStop(this.dirs);
      } catch (error) {
        errors.push(error);
      }
    }
    this.#noteControllerCrash();
    try {
      await this.#reapStrays();
    } catch (error) {
      errors.push(error);
    }
    const forbiddenPersistedValues = [
      ...sensitiveEnvironmentValues(this.#serverEnvironment),
      ...this.#forbiddenPersistedValues,
    ];
    if (forbiddenPersistedValues.length > 0) {
      try {
        await assertSensitiveValuesNotPersisted({
          directory: this.dirs.root,
          diagnostics: this.diagnostics(),
          values: forbiddenPersistedValues,
        });
      } catch (error) {
        errors.push(error);
      }
    }
    this.fakeProviders.openAi.stop();
    this.fakeProviders.openAiResponses.stop();
    this.fakeProviders.anthropic.stop();

    if (
      this.#redactSensitiveDiagnostics
      || (errors.length === 0 && process.env.KEEP_INTEGRATION_ARTIFACTS !== '1')
    ) {
      await rm(this.dirs.root, { recursive: true, force: true });
    }
    if (errors.length > 0) {
      const details = ['Integration fixture cleanup failed.', ...errors.flatMap(startupPreferencesFailureMessages), this.describe()].join('\n');
      if (this.#redactSensitiveDiagnostics) {
        throw new Error(details);
      }
      throw new AggregateError(errors, details);
    }
  }

  async #reapStrays(): Promise<void> {
    const controllerMarker = configDirMarker(this.dirs.config);
    const workerMarker = configDirMarker(this.executionDirs.config);
    const reaped = await reapFixtureStrays([...new Set([controllerMarker, workerMarker])]);
    if (reaped.length === 0) return;
    const strays = classifyStrays(reaped, {
      controllerMarker,
      workerMarker,
      local: this.#backend.backend === 'local',
      controllerRust: (process.env.GARCON_TEST_CONTROLLER ?? 'rust') === 'rust',
      workerRust: (process.env.GARCON_TEST_WORKER ?? 'rust') === 'rust',
      controllerCrashTicks: this.#controllerCrashTicks,
      workerCrashTicks: this.#workerCrashTicks,
    });
    const lines = strays.map(strayLine);
    console.warn(`Integration fixture ${this.dirs.root} left processes behind:\n${lines.join('\n')}`);
    await recordStrays(lines, suiteStraySinks());
    const failing = failingStrays(strays);
    if (failing.length > 0) {
      throw new Error(`A Rust side left processes behind after a graceful stop:\n${failing.map(strayLine).join('\n')}`);
    }
  }

  #noteControllerCrash(): void {
    const crashed = this.garcon.crashedAtTicks;
    if (crashed !== null) this.#controllerCrashTicks = Math.max(this.#controllerCrashTicks ?? crashed, crashed);
  }

  async #startReplacementGarcon(
    port?: number,
    beforeConnect?: GarconTestClientOptions['beforeConnect'],
    observeStartupEvents = false,
    probeListener = false,
    onListenerReady?: GarconProcessOptions['onListenerReady'],
  ): Promise<void> {
    const started = await this.#backend.start({
      repoRoot: REPO_ROOT,
      configDir: this.dirs.config,
      workspaceDir: this.dirs.workspace,
      controllerBinary: this.#controllerBinary,
      workspaceName: this.#workspaceName,
      projectDir: this.dirs.project,
      homeDir: this.dirs.home,
      environment: this.#serverEnvironment,
      redactEnvironmentValues: this.#redactSensitiveDiagnostics,
      port,
      probeListener,
      onListenerReady,
    }, this.#executorReadiness);
    this.garcon = started;
    this.client = await GarconTestClient.connect(started.baseUrl, {
      authToken: started.authToken,
      executorId: this.#backend.executorId,
      redactSensitiveDiagnostics: this.#redactSensitiveDiagnostics,
      beforeConnect: this.#settleSearchStartup && !observeStartupEvents ? async (client) => {
        await beforeConnect?.(client);
        await settleSearchStartup(started, client);
      } : beforeConnect,
    });
    this.#clients.set('primary', this.client);
    try {
      await this.client.ping();
    } catch (error) {
      await this.client.close().catch(() => undefined);
      throw error;
    }
  }

  #archiveCurrentRun(): void {
    this.garcon.assertNoUnexpectedExit();
    this.#completedRuns.push(this.#currentRunDiagnostics());
  }

  #currentRunDiagnostics(): IntegrationProcessRunDiagnostics {
    return {
      serverLogs: this.garcon.diagnosticLogs,
      clients: [...this.#clients].map(([name, client]) => ({
        name,
        httpExchanges: client.exchanges(),
        websocketEvents: client.eventRecords(),
      })),
    };
  }

  #diagnosticsForOutput(): Record<string, unknown> {
    const diagnostics = this.diagnostics();
    if (!this.#redactSensitiveDiagnostics) {
      return {
        ...diagnostics as unknown as Record<string, unknown>,
        extensions: this.#safeExtraDiagnostics(),
      };
    }
    return {
      directories: '[REDACTED]',
      processRuns: diagnostics.processRuns.map((run) => ({
        serverLogLineCount: run.serverLogs.length,
        clients: run.clients,
      })),
      providers: Object.fromEntries(
        Object.entries(diagnostics.providers).map(([name, provider]) => [
          name,
          {
            requestCount: provider.requests.length,
            protocolViolationCount: provider.protocolViolations.length,
          },
        ]),
      ),
    };
  }

  #safeExtraDiagnostics(): Record<string, unknown> | null {
    if (!this.#extraDiagnostics) return null;
    try {
      return this.#extraDiagnostics(this.dirs);
    } catch (error) {
      return { diagnosticError: error instanceof Error ? error.message : String(error) };
    }
  }

  async #closeClients(): Promise<void> {
    const clients = [...this.#clients.values()];
    const preparations = clients.flatMap(client => {
      const pending = client.prepareSocketClose();
      return pending ? [pending] : [];
    });
    if (preparations.length) await Promise.allSettled(preparations);
    const results = await Promise.allSettled(
      clients.map(client => client.close()),
    );
    const errors = results
      .filter((result): result is PromiseRejectedResult => result.status === 'rejected')
      .map((result) => result.reason);
    if (errors.length > 0) {
      throw new AggregateError(errors, ['Failed to close integration clients.', ...errors.flatMap(startupPreferencesFailureMessages)].join('\n'));
    }
  }
}

export function createIntegrationFixture(
  options: IntegrationFixtureOptions = {},
): Promise<IntegrationFixture> {
  return IntegrationFixture.create(options);
}

export async function withIntegrationFixture<T>(
  testName: string,
  run: (fixture: IntegrationFixture) => Promise<T>,
  options: IntegrationFixtureOptions = {},
): Promise<T> {
  const fixture = await createIntegrationFixture(options);
  const reportFailure = async (error: unknown): Promise<never> => {
    const artifact = await fixture.writeDiagnostics(testName, error).catch(() => null);
    if (options.redactSensitiveDiagnostics) {
      throw redactedFailure(error, artifact, fixture.describe());
    }
    if (artifact && error instanceof Error) {
      error.message = `${error.message}\nIntegration diagnostics: ${artifact}\n${fixture.describe()}`;
    }
    throw error;
  };
  let scenarioFailed = false;
  try {
    return await run(fixture);
  } catch (error) {
    scenarioFailed = true;
    return await reportFailure(error);
  } finally {
    try {
      await fixture.dispose();
    } catch (disposeError) {
      if (!scenarioFailed) await reportFailure(disposeError);
      console.error(disposeError);
    }
  }
}

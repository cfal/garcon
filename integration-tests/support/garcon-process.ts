import { mkdir } from 'node:fs/promises';
import { createConnection } from 'node:net';
import { delimiter, join } from 'node:path';
import { BoundedLog } from './bounded-log.js';
import { Deferred, withTimeout } from './deferred.js';
import { fixtureAuthToken, prepareFixtureAuth } from './fixture-auth.js';
import { linuxUptimeTicks } from './fixture-strays.js';
import { binDirectory as pinnedAgentBinDirectory } from './pinned-agent-binaries.js';
import { managedLocalWorkers } from './process-probes.js';
import { recordSuiteLaunch } from './suite-launch-evidence.js';
import { requireRustTestBinary } from './rust-test-binary.js';

const SERVER_READY_PATTERN = /Started at (http:\/\/[^\s]+)/;
const LOG_CAPACITY = 2_000;

export interface GarconProcessOptions {
  repoRoot: string;
  controllerBinary?: string;
  configDir: string;
  workspaceDir: string;
  workspaceName?: string;
  projectDir: string;
  homeDir: string;
  startupTimeoutMs?: number;
  environment?: Record<string, string>;
  redactEnvironmentValues?: boolean;
  authentication?: 'existing';
  port?: number;
  probeListener?: boolean;
  onListenerReady?: (baseUrl: string) => void;
  requestShutdown?: () => Promise<void>;
  launchPrefix?: readonly string[];
  onLogLine?: (line: string) => void;
}

type GarconChild = Bun.Subprocess<'ignore', 'pipe', 'pipe'>;
export type FixtureStop = 'windows-ipc-forced';
export interface ProcessLogLine {
  text: string;
  receivedAt: number;
}

export class ProcessLog {
  readonly #recent = new BoundedLog<ProcessLogLine>(LOG_CAPACITY);
  readonly #browserPhases = new BoundedLog<ProcessLogLine>(128);

  push(line: ProcessLogLine): void {
    this.#recent.push(line);
    if (/^\[stdout\] \[browser-(controller|worker)\] phase=/.test(line.text)) this.#browserPhases.push(line);
  }

  values(): readonly ProcessLogLine[] {
    const recent = this.#recent.values();
    const phases = this.#browserPhases.values();
    if (!phases.length) return recent;
    const included = new Set(recent);
    return [...phases.filter(line => !included.has(line)), ...recent];
  }
}

export function formatProcessLogs(lines: readonly ProcessLogLine[]): string[] {
  return lines.map(({ text, receivedAt }) => `[recv ${new Date(receivedAt).toISOString()}] ${text}`);
}

const SENSITIVE_ENVIRONMENT_NAME =
  /(?:api[_-]?key|auth[_-]?token|credential|password|secret|token)/i;

export function redactSensitiveEnvironmentText(
  text: string,
  environment: Record<string, string> = {},
): string {
  const values = Object.entries(environment)
    .filter(([name, value]) => SENSITIVE_ENVIRONMENT_NAME.test(name) && value.length > 0)
    .map(([, value]) => value)
    .sort((left, right) => right.length - left.length);
  return values.reduce(
    (redacted, value) => redacted.replaceAll(value, '[REDACTED]'),
    text,
  );
}

export function isolatedEnvironment(
  homeDir: string,
  overrides: Record<string, string> = {},
): Record<string, string> {
  return {
    HOME: homeDir,
    XDG_CONFIG_HOME: `${homeDir}/.config`,
    XDG_DATA_HOME: `${homeDir}/.local/share`,
    TMPDIR: join(homeDir, 'tmp'),
    NO_COLOR: '1',
    ...(process.env.LANG ? { LANG: process.env.LANG } : {}),
    ...(process.env.LC_ALL ? { LC_ALL: process.env.LC_ALL } : {}),
    ...(process.env.TZ ? { TZ: process.env.TZ } : {}),
    ...overrides,
    PATH: overrides.PATH?.split(delimiter).filter(entry => entry !== pinnedAgentBinDirectory).join(delimiter)
      ?? '/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin',
  };
}

export async function pumpLines(
  stream: ReadableStream<Uint8Array>,
  channel: 'stdout' | 'stderr',
  onText: (text: string) => void,
  onLine: (line: string, receivedAt: number) => void,
): Promise<void> {
  const reader = stream.getReader();
  const decoder = new TextDecoder();
  let pending = '';
  let receivedAt = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      receivedAt = Date.now();
      const text = decoder.decode(value, { stream: true });
      onText(text);
      pending += text;
      let newline = pending.indexOf('\n');
      while (newline >= 0) {
        const line = pending.slice(0, newline).replace(/\r$/, '');
        onLine(`[${channel}] ${line}`, receivedAt);
        pending = pending.slice(newline + 1);
        newline = pending.indexOf('\n');
      }
    }
    pending += decoder.decode();
    if (pending) onLine(`[${channel}] ${pending.replace(/\r$/, '')}`, receivedAt);
  } finally {
    reader.releaseLock();
  }
}

export async function forceWindowsIpcTeardown(
  child: GarconChild, role: 'controller' | 'executor', configDir: string, expectExit: () => void,
): Promise<void> {
  try {
    await verifyWindowsIpcTeardown(child, role, configDir, expectExit);
  } finally {
    if (child.exitCode === null && child.signalCode === null) {
      expectExit();
      child.kill();
      await withTimeout(child.exited, 10_000, () => `Windows ${role} remained after emergency fixture cleanup`);
    }
  }
}

async function verifyWindowsIpcTeardown(
  child: GarconChild, role: 'controller' | 'executor', configDir: string, expectExit: () => void,
): Promise<void> {
  const probe = process.env.GARCON_TEST_RUST_CLI_PROBE;
  if (!probe) throw new Error('Windows IPC forced teardown requires GARCON_TEST_RUST_CLI_PROBE');
  if (child.exitCode !== null || child.signalCode !== null) {
    throw new Error(`${role} PID ${child.pid} exited before Windows IPC forced teardown`);
  }
  const watcher = Bun.spawn([probe, 'windows-forced-teardown', String(child.pid), configDir, role], {
    stdin: 'pipe', stdout: 'pipe', stderr: 'pipe',
  });
  const ready = new Deferred<void>();
  let verified = false;
  const output = pumpLines(watcher.stdout, 'stdout', () => {}, line => {
    const event = JSON.parse(line.slice('[stdout] '.length));
    if (event.pid !== child.pid || (event.phase !== 'ready' && event.phase !== 'released')) {
      throw new Error(`Unexpected Windows IPC teardown observation: ${line}`);
    }
    if (event.phase === 'ready') ready.resolve(undefined);
    else verified = event.descendantsRemaining === 0 && typeof event.oldGeneration === 'string'
      && typeof event.newGeneration === 'string' && event.oldGeneration !== event.newGeneration;
    console.log(`Windows ${role} IPC forced teardown ${JSON.stringify(event)}`);
  });
  const settled = Promise.all([watcher.exited, new Response(watcher.stderr).text(), output]).then(([status, stderr]) => {
    if (status !== 0 || !verified) throw new Error(`Windows ${role} IPC forced teardown could not verify exit and rebind (${status}): ${stderr}`);
  });
  try {
    await withTimeout(Promise.race([ready.promise, settled.then(() => {
      throw new Error(`Windows ${role} IPC teardown watcher finished before observing the live process`);
    })]), 10_000, () => `Windows ${role} IPC teardown watcher did not observe the live process`);
    if (child.exitCode !== null || child.signalCode !== null) {
      throw new Error(`${role} PID ${child.pid} exited before Windows IPC termination was requested`);
    }
    expectExit();
    watcher.stdin.write('terminate\n');
    watcher.stdin.end();
    const exited = child.exited.then(status => console.log(`Windows ${role} IPC forced teardown PID ${child.pid} exited with status ${status}`));
    await withTimeout(Promise.all([exited, settled]), 20_000, () => `Windows ${role} IPC forced teardown timed out`);
  } finally {
    if (watcher.exitCode === null && watcher.signalCode === null) watcher.kill();
    await withTimeout(watcher.exited, 10_000, () => `Windows ${role} IPC teardown watcher did not exit`);
  }
}

export function controllerLaunch(repoRoot: string, binary = process.env.GARCON_TEST_RUST_CONTROLLER_BINARY) {
  const controller = process.env.GARCON_TEST_CONTROLLER ?? 'rust';
  if (controller !== 'rust') throw new Error(`Unknown controller: ${controller}`);
  return {
    controller,
    command: [requireRustTestBinary(repoRoot, binary, 'garcon-controller')],
  };
}

export class GarconProcess {
  readonly #child: GarconChild;
  readonly #logs = new ProcessLog();
  readonly #stdoutPump: Promise<void>;
  readonly #stderrPump: Promise<void>;
  #baseUrl = '';
  #startedAt = 0;
  #listenerTiming: { spawnedAt: number; probedAt: number } | undefined;
  #authToken: string | null = null;
  #credentials: { username: string; password: string } | null = null;
  #expectedExit = false;
  #unexpectedExit: string | null = null;
  #exitCode: number | null = null;
  #crashedAtTicks: number | null = null;
  #localWorkerPids: readonly number[] = [];

  private constructor(
    child: GarconChild,
    ready: Deferred<{ baseUrl: string; startedAt: number }>,
    redactedEnvironment: Record<string, string>,
    private readonly configDir: string,
    private readonly requestShutdown: (() => Promise<void>) | undefined,
    onLogLine?: (line: string) => void,
  ) {
    this.#child = child;
    let readinessText = '';
    const inspectText = (text: string) => {
      readinessText = `${readinessText}${text}`.slice(-2_000);
      const match = SERVER_READY_PATTERN.exec(readinessText);
      if (match) {
        const clientUrl = new URL(match[1]);
        clientUrl.hostname = '127.0.0.1';
        ready.resolve({ baseUrl: clientUrl.href.replace(/\/$/, ''), startedAt: performance.now() });
      }
    };
    const captureLine = (line: string, receivedAt: number) => {
      const safeLine = redactSensitiveEnvironmentText(line, redactedEnvironment);
      this.#logs.push({ text: safeLine, receivedAt });
      onLogLine?.(safeLine);
    };
    this.#stdoutPump = pumpLines(child.stdout, 'stdout', inspectText, captureLine);
    this.#stderrPump = pumpLines(child.stderr, 'stderr', inspectText, captureLine);
    void child.exited.then((exitCode) => {
      this.#exitCode = exitCode;
      if (!this.#expectedExit) {
        this.#unexpectedExit = `Garcon exited unexpectedly with code ${exitCode}`;
        ready.reject(new Error(`${this.#unexpectedExit}\n${this.describeLogs()}`));
      }
    });
  }

  static async start(options: GarconProcessOptions): Promise<GarconProcess> {
    const ready = new Deferred<{ baseUrl: string; startedAt: number }>();
    const launch = controllerLaunch(options.repoRoot, options.controllerBinary);
    const environment = isolatedEnvironment(options.homeDir, options.environment);
    await mkdir(environment.TMPDIR, { recursive: true });
    const credentials = options.authentication === 'existing' ? null : await prepareFixtureAuth(options.configDir);
    const workspaceArguments = options.workspaceName
      ? ['--workspace', options.workspaceName]
      : ['--workspace-dir', options.workspaceDir];
    const spawnedAt = performance.now();
    const child = Bun.spawn({
      cmd: [
        ...(options.launchPrefix ?? []),
        ...launch.command,
        '--port',
        String(options.port ?? 0),
        '--bind-address',
        '127.0.0.1',
        '--config-dir',
        options.configDir,
        ...workspaceArguments,
        '--project-base-dir',
        options.projectDir,
      ],
      cwd: options.repoRoot,
      env: environment,
      stdin: 'ignore',
      stdout: 'pipe',
      stderr: 'pipe',
    });
    const instance = new GarconProcess(
      child,
      ready,
      options.redactEnvironmentValues ? options.environment ?? {} : {},
      options.configDir,
      options.requestShutdown,
      options.onLogLine,
    );

    try {
      await recordSuiteLaunch('controller', launch.controller);
      const started = await withTimeout(
        ready.promise,
        options.startupTimeoutMs ?? 20_000,
        () => `Timed out waiting for Garcon startup.\n${instance.describeLogs()}`,
      );
      instance.#baseUrl = started.baseUrl;
      instance.#startedAt = started.startedAt;
      if (options.probeListener) {
        const { hostname, port } = new URL(started.baseUrl);
        const socket = createConnection({ host: hostname, port: Number(port) || 80 });
        try {
          await withTimeout(new Promise<void>((resolve, reject) => {
            socket.once('connect', resolve);
            socket.once('error', reject);
          }), options.startupTimeoutMs ?? 20_000, () => 'Timed out probing the Garcon listener.');
          instance.#listenerTiming = { spawnedAt, probedAt: performance.now() };
        } finally {
          socket.destroy();
        }
      }
      if (credentials) instance.#authToken = await fixtureAuthToken(instance.#baseUrl, credentials);
      instance.#credentials = credentials;
      if (process.platform === 'linux') instance.#localWorkerPids = await managedLocalWorkers(child.pid);
      return instance;
    } catch (error) {
      await instance.#terminateAfterStartupFailure();
      throw error;
    }
  }

  get baseUrl(): string {
    return this.#baseUrl;
  }

  get startedAt(): number {
    return this.#startedAt;
  }

  get listenerTiming() {
    return this.#listenerTiming;
  }

  get authToken(): string | null {
    return this.#authToken;
  }

  get credentials(): { username: string; password: string } | null { return this.#credentials; }

  get pid(): number | null {
    return this.#exitCode === null ? this.#child.pid : null;
  }

  get localWorkerPids(): readonly number[] {
    return this.#localWorkerPids;
  }

  get localWorkerPid(): number {
    if (process.platform !== 'linux') throw new Error('Managed Local worker PIDs are only found through /proc on Linux');
    const [pid, ...others] = this.#localWorkerPids;
    if (pid === undefined || others.length > 0) {
      throw new Error(`Expected one managed Local worker, found ${this.#localWorkerPids.length}`);
    }
    return pid;
  }

  get logs(): readonly string[] {
    return this.#logs.values().map(({ text }) => text);
  }

  get diagnosticLogs(): readonly string[] {
    return formatProcessLogs(this.#logs.values());
  }

  get crashedAtTicks(): number | null {
    return this.#crashedAtTicks;
  }

  get isRunning(): boolean {
    return this.#exitCode === null;
  }

  async stop(mode?: FixtureStop): Promise<void> {
    if (mode === 'windows-ipc-forced') {
      this.assertNoUnexpectedExit();
      await forceWindowsIpcTeardown(this.#child, 'controller', this.configDir, () => { this.#expectedExit = true; });
      await withTimeout(this.#finishPumps(), 5_000, () => 'Windows controller log pipes remained open after forced teardown');
      return;
    }
    if (this.#exitCode !== null) return;
    this.#expectedExit = true;
    let exitCode: number;
    try {
      if (this.requestShutdown) await this.requestShutdown();
      else this.#child.kill('SIGTERM');
      exitCode = await withTimeout(
        this.#child.exited,
        15_000,
        () => `Garcon did not stop gracefully.\n${this.describeLogs()}`,
      );
    } catch (gracefulError) {
      this.#child.kill('SIGKILL');
      await withTimeout(
        this.#child.exited,
        10_000,
        () => `Garcon did not exit after forced teardown.\n${this.describeLogs()}`,
      );
      await this.#finishPumps();
      throw gracefulError;
    }
    await this.#finishPumps();
    if (exitCode !== 0) {
      throw new Error(`Garcon graceful shutdown exited with code ${exitCode}.\n${this.describeLogs()}`);
    }
  }

  async crash(): Promise<void> {
    if (this.#exitCode !== null) return;
    this.#expectedExit = true;
    this.#crashedAtTicks = linuxUptimeTicks();
    this.#child.kill('SIGKILL');
    await withTimeout(
      this.#child.exited,
      10_000,
      () => `Garcon did not exit after SIGKILL.\n${this.describeLogs()}`,
    );
    await this.#finishPumps();
  }

  assertNoUnexpectedExit(): void {
    if (this.#unexpectedExit) {
      throw new Error(`${this.#unexpectedExit}\n${this.describeLogs()}`);
    }
  }

  describeLogs(): string {
    const logs = this.diagnosticLogs;
    return logs.length > 0 ? logs.join('\n') : '(no Garcon logs captured)';
  }

  capturedOutput(): string {
    return this.logs.join('\n');
  }

  async #terminateAfterStartupFailure(): Promise<void> {
    if (this.#exitCode === null) {
      this.#expectedExit = true;
      this.#child.kill('SIGKILL');
      await this.#child.exited;
    }
    await this.#finishPumps();
  }

  async #finishPumps(): Promise<void> {
    await Promise.allSettled([this.#stdoutPump, this.#stderrPump]);
  }
}

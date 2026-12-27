import { mkdir, mkdtemp, readFile, rm, utimes } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { createServer } from 'node:net';
import { join } from 'node:path';
import {
  GarconProcess, ProcessLog, forceWindowsIpcTeardown, formatProcessLogs, isolatedEnvironment, pumpLines,
  type FixtureStop, type GarconProcessOptions, type ProcessLogLine,
} from './garcon-process.js';
import { withTimeout } from './deferred.js';
import type { IntegrationDirectories } from './integration-fixture.js';
import { parseExecutors } from '../../contract/executors.js';
import { cliEnvironment } from './cli-environment.js';
import { recordSuiteLaunch } from './suite-launch-evidence.js';
import { requireRustTestBinary } from './rust-test-binary.js';

export type ExecutionBackend = 'local' | 'remote-controller-dials' | 'remote-executor-dials';
export type ExecutorReadiness = 'primary' | 'primary-and-bulk';

export function executionBackend(value = process.env.GARCON_TEST_EXECUTION_BACKEND ?? 'local'): ExecutionBackend {
  if (value !== 'local' && value !== 'remote-controller-dials' && value !== 'remote-executor-dials') {
    throw new Error(`Unknown execution backend: ${value}`);
  }
  return value;
}

export function remoteBackendsForTrace(env = process.env): readonly Exclude<ExecutionBackend, 'local'>[] {
  const traced = env.GARCON_TEST_TRACE_DIR && executionBackend(env.GARCON_TEST_EXECUTION_BACKEND ?? 'local');
  return !traced || traced === 'local' ? ['remote-controller-dials', 'remote-executor-dials'] : [traced];
}

export function remoteLaneBackends(env = process.env): readonly Exclude<ExecutionBackend, 'local'>[] {
  const lane = executionBackend(env.GARCON_TEST_EXECUTION_BACKEND ?? 'local');
  return lane === 'local' ? [] : [lane];
}

export function backendsForTrace<const T extends ExecutionBackend>(choices: readonly T[], env = process.env): readonly T[] {
  if (!env.GARCON_TEST_TRACE_DIR) return choices;
  const selected = executionBackend(env.GARCON_TEST_EXECUTION_BACKEND ?? 'local');
  return choices.filter(backend => backend === selected);
}

export function executorLaunch(repoRoot: string, binary = process.env.GARCON_TEST_RUST_EXECUTOR_BINARY) {
  const worker = process.env.GARCON_TEST_WORKER ?? 'rust';
  if (worker !== 'rust') throw new Error(`Unknown worker: ${worker}`);
  const command = [requireRustTestBinary(repoRoot, binary, 'garcon-executor')];
  return { worker, command };
}

const WORKER_PORT_SPAN = 10_000;

async function ephemeralPortFloor(): Promise<number> {
  try {
    const [floor] = (await readFile('/proc/sys/net/ipv4/ip_local_port_range', 'utf8')).trim().split(/\s+/);
    if (Number.isInteger(Number(floor))) return Number(floor);
  } catch { }
  return 49_152;
}

function canListen(port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const server = createServer();
    server.once('error', () => resolve(false));
    server.listen(port, '127.0.0.1', () => server.close(() => resolve(true)));
  });
}

export async function reusableListenPort(): Promise<number> {
  const floor = await ephemeralPortFloor();
  for (let attempt = 0; attempt < 20; attempt++) {
    const port = floor - 1 - Math.floor(Math.random() * WORKER_PORT_SPAN);
    if (port >= 1024 && await canListen(port)) return port;
  }
  throw new Error(`No free worker port below the ephemeral range at ${floor}`);
}

function addressInUse(error: unknown): boolean {
  return error instanceof Error
    && ['Address already in use (os error 98)', 'Address already in use (os error 48)', 'os error 10048']
      .some(message => error.message.includes(message));
}

export class ExecutorProcess {
  readonly #logs = new ProcessLog();
  readonly #connected = Promise.withResolvers<void>();
  readonly #listening = Promise.withResolvers<string>();
  readonly #pumps: Promise<void>[];
  #stopping = false;
  #unexpectedExit: Error | null = null;

  private constructor(readonly child: Bun.Subprocess<'ignore', 'pipe', 'pipe'>,
    private readonly launch: ReturnType<typeof executorLaunch> & { repoRoot: string; configDir: string }) {
    void this.#connected.promise.catch(() => undefined);
    void this.#listening.promise.catch(() => undefined);
    const capture = (line: string, receivedAt: number) => {
      const raw = line.replace(/^\[(stdout|stderr)\] /, '');
      if (!raw.startsWith('{')) { this.#logs.push({ text: line, receivedAt }); return; }
      try {
        const frame = JSON.parse(raw);
        if (frame.type === 'executor-listening') {
          this.#listening.resolve(frame.url);
          this.#logs.push({ text: JSON.stringify({ type: frame.type, url: frame.url }), receivedAt });
          return;
        }
        if (frame.type === 'executor-connected') this.#connected.resolve();
      } catch { }
      this.#logs.push({ text: line, receivedAt });
    };
    this.#pumps = [pumpLines(child.stdout, 'stdout', () => {}, capture), pumpLines(child.stderr, 'stderr', () => {}, capture)];
    void child.exited.then(async (code) => {
      if (this.#stopping) return;
      await Promise.allSettled(this.#pumps);
      if (this.#stopping) return;
      const error = new Error(`Execution worker exited (${code})\n${this.#describeLogs()}`);
      this.#unexpectedExit = error;
      this.#connected.reject(error); this.#listening.reject(error);
    });
  }

  static async start(input: {
    readonly repoRoot: string;
    readonly executorBinary?: string;
    readonly directories: IntegrationDirectories;
    readonly environment: Record<string, string>;
    readonly connection: { readonly kind: 'listen'; readonly port: number; readonly bindAddress?: string } | { readonly kind: 'dial'; readonly url: string };
  }): Promise<ExecutorProcess> {
    const launch = executorLaunch(input.repoRoot, input.executorBinary);
    const env = isolatedEnvironment(input.directories.home, input.environment);
    await mkdir(env.TMPDIR, { recursive: true });
    const child = Bun.spawn({
      cmd: [...launch.command,
        ...(input.connection.kind === 'listen'
          ? ['--listen', String(input.connection.port), '--bind-address', input.connection.bindAddress ?? '127.0.0.1'] : []),
        '--no-tls', '--config-dir', input.directories.config,
        '--project-base-dir', input.directories.project],
      cwd: input.repoRoot, env: { ...env, GARCON_CONTROLLER_URL: input.connection.kind === 'dial' ? input.connection.url : '' },
      stdin: 'ignore', stdout: 'pipe', stderr: 'pipe',
    });
    const worker = new ExecutorProcess(child, { ...launch, repoRoot: input.repoRoot, configDir: input.directories.config });
    try {
      await recordSuiteLaunch('worker', launch.worker);
      return worker;
    } catch (error) {
      await worker.stop().catch(() => undefined);
      throw error;
    }
  }

  get logs(): readonly string[] { return this.logEntries.map(({ text }) => text); }
  get logEntries(): readonly ProcessLogLine[] { return this.#logs.values(); }
  #describeLogs(): string { return formatProcessLogs(this.logEntries).join('\n'); }
  listening(): Promise<string> { return withTimeout(this.#listening.promise, 20_000, () => `Worker did not listen\n${this.#describeLogs()}`); }
  async connectionUrl(reported?: string): Promise<string> {
    const address = new URL(reported ?? await this.listening());
    if (address.hostname === '0.0.0.0' || address.hostname === '[::]') address.hostname = '127.0.0.1';
    const reveal = Bun.spawn([...this.launch.command, 'connection-url',
      '--config-dir', this.launch.configDir, '--advertise-url', address.href, '--no-tls'],
    { cwd: this.launch.repoRoot, env: process.env, stdin: 'ignore', stdout: 'pipe', stderr: 'pipe' });
    const result = (await new Response(reveal.stdout).text()).trim();
    if (await reveal.exited !== 0) throw new Error('Worker credential reveal failed');
    return result;
  }
  connected(): Promise<void> { return withTimeout(this.#connected.promise, 20_000, () => `Worker did not connect\n${this.#describeLogs()}`); }

  async stop(mode?: FixtureStop): Promise<void> {
    if (mode === 'windows-ipc-forced') {
      this.assertNoUnexpectedExit();
      await forceWindowsIpcTeardown(this.child, 'executor', this.launch.configDir, () => { this.#stopping = true; });
      await withTimeout(Promise.allSettled(this.#pumps), 5_000, () => 'Windows executor log pipes remained open after forced teardown');
      return;
    }
    if (!this.#stopping && this.child.exitCode === null) {
      this.#stopping = true;
      this.child.kill('SIGTERM');
    }
    try {
      await withTimeout(this.child.exited, 15_000, () => `Worker did not stop\n${this.#describeLogs()}`);
    } catch (error) {
      this.child.kill('SIGKILL');
      await this.child.exited;
      throw error;
    } finally { await Promise.allSettled(this.#pumps); }
    this.assertNoUnexpectedExit();
  }

  async crash(): Promise<void> {
    if (this.child.exitCode === null) {
      this.#stopping = true;
      this.child.kill('SIGKILL');
    }
    await this.child.exited;
    await Promise.allSettled(this.#pumps);
    this.assertNoUnexpectedExit();
  }

  addressInUse(error: unknown): boolean {
    return this.#unexpectedExit !== null && addressInUse(error);
  }

  assertNoUnexpectedExit(): void {
    if (this.#unexpectedExit) throw this.#unexpectedExit;
  }
}

export async function exportControllerConnection(
  options: Pick<GarconProcessOptions, 'repoRoot' | 'configDir' | 'homeDir'>, executorId: string,
): Promise<string> {
  const directory = await mkdtemp(join(tmpdir(), 'garcon-connection-'));
  const output = join(directory, 'connection.txt');
  try {
    const child = Bun.spawn([
      requireRustTestBinary(options.repoRoot, process.env.GARCON_TEST_RUST_CLI_BINARY, 'garcon-cli'),
      '--config-dir', options.configDir, '--runtime', 'controller',
      'executor', 'connection', executorId, '--output', output,
    ], {
      cwd: options.repoRoot, env: cliEnvironment({ HOME: options.homeDir }),
      stdin: 'ignore', stdout: 'pipe', stderr: 'pipe',
    });
    const [code, stderr] = await Promise.all([child.exited, new Response(child.stderr).text()]);
    if (code !== 0) throw new Error(`Executor connection export failed (${code}): ${stderr}`);
    return (await readFile(output, 'utf8')).trim();
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}

export class ExecutionBackendFixture {
  #worker: ExecutorProcess | null = null;
  readonly #completedLogs: ProcessLogLine[] = [];
  #workerLaunch: Parameters<typeof ExecutorProcess.start>[0] | null = null;
  #executorId: string | null = null;
  #controllerUrl: string | null = null;
  #controllerAuthToken: string | null = null;
  readonly executionProcessIds = new Set<number>();

  constructor(
    readonly backend: ExecutionBackend,
    readonly directories: IntegrationDirectories,
    readonly environment: Record<string, string>,
    private readonly interceptConnection?: (url: URL) => Promise<string>,
    private readonly executorBinary?: string,
  ) {}

  get #logEntries(): readonly ProcessLogLine[] { return [...this.#completedLogs, ...(this.#worker?.logEntries ?? [])]; }
  get logs(): readonly string[] { return this.#logEntries.map(({ text }) => text); }
  get diagnosticLogs(): readonly string[] { return formatProcessLogs(this.#logEntries); }
  get executorId(): string { return this.#executorId ?? 'local'; }

  async start(options: GarconProcessOptions, readiness: ExecutorReadiness = 'primary'): Promise<GarconProcess> {
    const workerConnection = this.#workerLaunch?.connection;
    const port = this.backend === 'remote-executor-dials' && this.#controllerUrl
      ? Number(new URL(this.#controllerUrl).port)
      : options.port ?? 0;
    let workerUrl: URL | null = null;
    if (this.backend === 'local') {
      const controller = await GarconProcess.start({ ...options, port });
      try {
        options.onListenerReady?.(controller.baseUrl);
      } catch (error) {
        await controller.stop().catch(() => undefined);
        throw error;
      }
      for (const worker of controller.localWorkerPids) this.executionProcessIds.add(worker);
      return controller;
    }
    const launchWorker = (connection: Parameters<typeof ExecutorProcess.start>[0]['connection']) =>
      this.#startWorker({
        repoRoot: options.repoRoot, directories: this.directories, environment: this.environment,
        executorBinary: this.executorBinary,
        connection,
      });
    let controller: GarconProcess | null = null;
    try {
      if (this.backend === 'remote-controller-dials' && this.#executorId && !this.#worker
        && !this.interceptConnection && workerConnection?.kind === 'listen') {
        workerUrl = await launchWorker(workerConnection);
      }
      controller = await GarconProcess.start({ ...options, port });
      options.onListenerReady?.(controller.baseUrl);
      this.#controllerUrl = controller.baseUrl;
      this.#controllerAuthToken = controller.authToken;
      if (this.backend === 'remote-controller-dials') {
        if (!this.#worker) {
          workerUrl = await launchWorker(this.#workerLaunch?.connection ?? { kind: 'listen', port: 0 });
        }
        if (!this.#executorId) {
          const url = new URL(await this.#worker!.connectionUrl());
          url.hostname = '127.0.0.1';
          const created = await this.#request<{ id: string }>('/api/v1/executors', 'POST', {
            label: 'Integration worker', direction: 'controller-connects',
            connectionUrl: await this.interceptConnection?.(url) ?? url.href, noTls: true,
          });
          this.#executorId = created.id;
        }
      } else {
        if (!this.#executorId) {
          const created = await this.#request<{ id: string }>('/api/v1/executors', 'POST', {
            label: 'Integration worker', direction: 'executor-connects', noTls: true,
          });
          this.#executorId = created.id;
          const url = new URL(await exportControllerConnection(options, created.id));
          const controllerUrl = new URL(controller.baseUrl);
          url.protocol = 'ws:';
          url.host = controllerUrl.host;
          url.pathname = `${controllerUrl.pathname.replace(/\/$/, '')}/executor/${created.id}`;
          const connectionUrl = await this.interceptConnection?.(url) ?? url.href;
          await this.#request(`/api/v1/executors/${this.#executorId}`, 'PATCH', {
            connection: { direction: 'executor-connects', connectionUrl, noTls: true },
          });
          this.#workerLaunch = {
            repoRoot: options.repoRoot, directories: this.directories, environment: this.environment,
            executorBinary: this.executorBinary,
            connection: { kind: 'dial', url: connectionUrl },
          };
        }
        if (!this.#worker) await launchWorker(this.#workerLaunch!.connection);
      }
      if (this.#executorId && workerUrl && workerConnection?.kind === 'listen'
        && workerConnection.port !== Number(workerUrl.port)) {
        await this.#updateWorkerConnection(workerUrl);
      }
      if (!this.#worker) throw new Error('Remote lane did not launch a worker');
      await this.#worker!.connected();
      await this.#waitReady(readiness);
      if (this.#worker.child.pid === controller.pid) throw new Error('Remote lane reused the controller process');
      return controller;
    } catch (error) {
      await controller?.stop().catch(() => undefined);
      await this.stop().catch(() => undefined);
      const controllerLogs = controller
        ? `\nController logs (${controller.baseUrl}):\n${controller.describeLogs()}`
        : '';
      throw new Error(`${error instanceof Error ? error.message : String(error)}${controllerLogs}\nWorker logs:\n${this.diagnosticLogs.join('\n')}`);
    }
  }

  async #startWorker(input: Parameters<typeof ExecutorProcess.start>[0]): Promise<URL | null> {
    let connection = input.connection;
    for (;;) {
      this.#workerLaunch = { ...input, connection };
      this.#worker = await ExecutorProcess.start(this.#workerLaunch);
      if (connection.kind === 'dial') {
        this.executionProcessIds.add(this.#worker.child.pid);
        return null;
      }
      try {
        const listening = new URL(await this.#worker.listening());
        this.executionProcessIds.add(this.#worker.child.pid);
        this.#workerLaunch = {
          ...this.#workerLaunch,
          connection: { ...connection, port: Number(listening.port) },
        };
        const url = new URL(await this.#worker.connectionUrl(listening.href));
        url.hostname = '127.0.0.1';
        return url;
      } catch (error) {
        if (connection.port === 0 || !this.#worker.addressInUse(error)) throw error;
        const worker = this.#worker;
        this.#completedLogs.push(...worker.logEntries);
        await worker.stop().catch(() => undefined);
        this.#worker = null;
        connection = { ...connection, port: 0 };
      }
    }
  }

  async #updateWorkerConnection(url: URL): Promise<void> {
    await this.#request(`/api/v1/executors/${this.#executorId}`, 'PATCH', {
      connection: {
        direction: 'controller-connects',
        connectionUrl: await this.interceptConnection?.(url) ?? url.href,
        noTls: true,
      },
    });
  }

  async crashAndRestartWorker(projectBasePath?: string): Promise<void> {
    if (!this.#worker || !this.#workerLaunch) throw new Error('No remote execution worker is running');
    await this.#worker.crash();
    const expiredAt = new Date(Date.now() - 60_000);
    await utimes(join(this.directories.workspace, '.garcon-workspace.lock'), expiredAt, expiredAt);
    this.#completedLogs.push(...this.#worker.logEntries);
    if (projectBasePath !== undefined) {
      this.#workerLaunch = { ...this.#workerLaunch, directories: { ...this.#workerLaunch.directories, project: projectBasePath } };
    }
    const launch = this.#workerLaunch;
    const url = await this.#startWorker(launch);
    if (this.#executorId && url && launch.connection.kind === 'listen'
      && launch.connection.port !== Number(url.port)) {
      await this.#updateWorkerConnection(url);
    }
    await this.#worker!.connected();
    await this.#waitReady();
  }

  async #request<T>(path: string, method = 'GET', body?: unknown): Promise<T> {
    const response = await fetch(`${this.#controllerUrl}${path}`, {
      method, headers: { 'Content-Type': 'application/json',
        ...(this.#controllerAuthToken ? { Authorization: `Bearer ${this.#controllerAuthToken}` } : {}),
      }, body: body === undefined ? undefined : JSON.stringify(body),
    });
    if (!response.ok) throw new Error(`Executor fixture request failed (${response.status})`);
    return response.json() as Promise<T>;
  }

  async #waitReady(readiness: ExecutorReadiness = 'primary'): Promise<void> {
    const deadline = Date.now() + 20_000;
    while (Date.now() < deadline) {
      this.#worker?.assertNoUnexpectedExit();
      const result = await this.#request<{ executors: unknown }>('/api/v1/executors');
      const executors = parseExecutors(result.executors);
      if (!executors) throw new Error('Invalid executor snapshot');
      if (executors.some((executor) => executor.id === this.#executorId && executor.availability === 'ready'
        && (readiness === 'primary' || executor.bulk?.availability === 'ready'))) return;
      await Bun.sleep(50);
    }
    throw new Error(`Controller did not initialize execution worker (${readiness})\n${this.diagnosticLogs.join('\n')}`);
  }

  async stop(mode?: FixtureStop): Promise<void> {
    const worker = this.#worker;
    this.#worker = null;
    if (worker) {
      try { await worker.stop(mode); }
      finally { this.#completedLogs.push(...worker.logEntries); }
    }
  }
}

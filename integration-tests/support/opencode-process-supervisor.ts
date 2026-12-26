import { createServer, request as httpRequest, type Server } from 'node:http';
import { appendFileSync, readdirSync, readFileSync } from 'node:fs';
import { access, mkdir, readFile, rename, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { probeTranscriptLedger, type ProbedTranscriptRow } from './transcript-ledger-probe.js';

export const PINNED_OPENCODE_VERSION = '2.6.4';
export const OPENCODE_GLOBAL_EVENT_CAPTURE = 'global-event.jsonl';
const PROVIDER_OWNER_ENV = 'GARCON_TEST_OPENCODE_OWNER_GENERATION';

export interface OpenCodeProcessIdentity {
  pid: number;
  startTimeTicks: string;
}

export interface OpenCodeProcessState {
  generationId: string;
  wrapperPid: number;
  wrapperStartTimeTicks: string;
  providerPid: number;
  providerStartTimeTicks: string | null;
  providerProcessGroupId: number | null;
  providerOwnedProcesses: OpenCodeProcessIdentity[];
  parentPid: number;
  parentStartTimeTicks: string;
  mode: 'direct' | 'proxy';
  status: 'running' | 'stopping' | 'stopped';
  backendUrl?: string;
  reason?: 'signal' | 'parent-exited' | 'provider-exited' | 'startup-failed';
  version?: string;
}

export interface OpenCodeBinaryVerification {
  binary: string;
  version: string;
}

export interface SupervisedChild {
  readonly exited: Promise<number>;
  kill(signal?: NodeJS.Signals): void;
}

export interface BackendReadinessProcess {
  readonly exited: Promise<number>;
  readonly stdout: ReadableStream<Uint8Array>;
}

export interface OpenCodePermissionReplyIdentity {
  sessionID: string;
  requestID: string;
}

export interface TransportDirective {
  seq: number;
  action: 'hold' | 'hold-through-markers' | 'release' | 'reset'
    | 'hold-response' | 'release-response' | 'drop-response' | 'refuse-post' | 'refuse-patch' | 'drop-patch' | 'stall-post' | 'release-post';
  connectionId?: number;
  responseId?: number;
  path?: string;
  beforeHeaders?: boolean;
  startMarker?: string;
  endMarker?: string;
  refusal?: string;
  omitPermissionReply?: OpenCodePermissionReplyIdentity;
  replacementStatus?: 500;
}

interface TransportDirectives {
  directives: TransportDirective[];
}

export interface GlobalConnectionObservation {
  id: number;
  path: string;
  held: boolean;
  released: boolean;
  markerHeld: boolean;
  endMarkerObserved: boolean;
  reset: boolean;
  closed: boolean;
  omittedPermissionReplies?: number;
}

export interface HeldResponseObservation {
  id: number;
  path: string;
  held: boolean;
  released: boolean;
  closed: boolean;
  status: number;
  replacementStatus?: 500;
}

interface GlobalConnectionRuntime {
  observation: GlobalConnectionObservation;
  holdsConnectedFrame: boolean;
  markerHold: {
    startMarker: string;
    endMarker: string;
    observedText: string;
  } | null;
  buffered: Buffer[];
  holdThroughMarkers(startMarker: string, endMarker: string): void;
  release(omitPermissionReply?: OpenCodePermissionReplyIdentity): void;
  reset(): void;
}

interface HeldResponseRuntime {
  observation: HeldResponseObservation;
  release(replacementStatus?: 500): void;
  drop(): void;
}

export interface OpenCodeRequestObservation {
  method: string;
  path: string;
  refused?: true;
  ledger?: { rows: ProbedTranscriptRow[] } | { error: string };
}

export interface TransportObservations {
  appliedSeq: number;
  requests: OpenCodeRequestObservation[];
  connections: GlobalConnectionObservation[];
  responses: HeldResponseObservation[];
}

const MAX_OBSERVED_REQUESTS = 500;
const DIRECTIVE_POLL_MS = 15;
const PARENT_WATCH_MS = 25;
const PROVIDER_PROCESS_WATCH_MS = 50;
const PROVIDER_STOP_GRACE_MS = 250;
const SERVICE_STOP_GRACE_MS = 1_000;
const SHUTDOWN_KILL_GRACE_MS = 100;

export async function writeJsonAtomic(path: string, value: unknown): Promise<void> {
  const temporary = `${path}.tmp-${process.pid}-${crypto.randomUUID()}`;
  await writeFile(temporary, JSON.stringify(value, null, 2));
  await rename(temporary, path);
}

export async function readJsonFile<T>(path: string): Promise<T | null> {
  try {
    return JSON.parse(await readFile(path, 'utf8')) as T;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null;
    throw error;
  }
}

export async function stopChildWithEscalation(
  child: SupervisedChild,
  graceMs: number = PROVIDER_STOP_GRACE_MS,
): Promise<number> {
  const exit = child.exited;
  child.kill('SIGTERM');
  const graceful = await Promise.race([
    exit.then(() => true),
    Bun.sleep(graceMs).then(() => false),
  ]);
  if (!graceful) child.kill('SIGKILL');
  return await exit;
}

async function stopProviderProcesses(input: {
  provider: Bun.Subprocess;
  state: OpenCodeProcessState;
  refreshMembers: () => void;
}): Promise<number> {
  const termSignaled = new Set<string>();
  const signalNewMembers = (signal: NodeJS.Signals, signaled?: Set<string>) => {
    input.refreshMembers();
    for (const identity of input.state.providerOwnedProcesses) {
      const key = `${identity.pid}:${identity.startTimeTicks}`;
      if (signaled?.has(key)) continue;
      signalProcessIdentity(identity, signal);
      signaled?.add(key);
    }
  };

  const termDeadline = Date.now() + SERVICE_STOP_GRACE_MS;
  while (Date.now() < termDeadline) {
    signalNewMembers('SIGTERM', termSignaled);
    if (!input.state.providerOwnedProcesses.some((identity) =>
      processIdentityAlive(identity.pid, identity.startTimeTicks)
    )) break;
    await Bun.sleep(10);
  }

  const killDeadline = Date.now() + SHUTDOWN_KILL_GRACE_MS;
  while (Date.now() < killDeadline) {
    signalNewMembers('SIGKILL');
    if (!input.state.providerOwnedProcesses.some((identity) =>
      processIdentityAlive(identity.pid, identity.startTimeTicks)
    )) break;
    await Bun.sleep(10);
  }
  return await input.provider.exited;
}

export async function verifyPinnedBinaryVersion(input: {
  binary: string;
  env: Record<string, string>;
  expectedVersion?: string;
  timeoutMs?: number;
}): Promise<string> {
  const expected = input.expectedVersion ?? PINNED_OPENCODE_VERSION;
  const child = Bun.spawn([input.binary, '--version'], {
    env: input.env,
    stdin: 'ignore',
    stdout: 'pipe',
    stderr: 'pipe',
  });
  let timeout: ReturnType<typeof setTimeout> | null = null;
  const completion = Promise.all([
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
    child.exited,
  ]);
  const timedOut = new Promise<never>((_, reject) => {
    timeout = setTimeout(() => {
      void stopChildWithEscalation(child).finally(() => {
        reject(new Error(`Pinned OpenCode version check timed out after ${input.timeoutMs ?? 15_000}ms.`));
      });
    }, input.timeoutMs ?? 15_000);
    timeout.unref?.();
  });
  const [stdout, stderr, exitCode] = await Promise.race([completion, timedOut]).finally(() => {
    if (timeout) clearTimeout(timeout);
  });
  const version = stdout.trim().replace(/^opencode v/, '');
  if (exitCode !== 0 || version !== expected) {
    throw new Error(
      `Pinned OpenCode binary reported "${version}" (exit ${exitCode}), expected "${expected}".`
      + (stderr.trim() ? ` stderr: ${stderr.trim()}` : ''),
    );
  }
  return version;
}

export function buildOpenCodeProviderEnvironment(
  source: NodeJS.ProcessEnv | Record<string, string>,
): Record<string, string> {
  const env: Record<string, string> = {};
  for (const [name, value] of Object.entries(source)) {
    if (value === undefined) continue;
    if (name.startsWith('GARCON_TEST_OPENCODE_')) continue;
    env[name] = value;
  }
  env.OPENCODE_AUTH_CONTENT = '{}';
  return env;
}

interface LinuxProcessStat {
  parentProcessId: number;
  processGroupId: number;
  startTimeTicks: string;
}

function linuxProcessStat(pid: number): LinuxProcessStat | null {
  try {
    const stat = readFileSync(`/proc/${pid}/stat`, 'utf8');
    const commandEnd = stat.lastIndexOf(') ');
    if (commandEnd < 0) return null;
    const fields = stat.slice(commandEnd + 2).trim().split(/\s+/);
    const parentProcessId = Number(fields[1]);
    const processGroupId = Number(fields[2]);
    const startTimeTicks = fields[19];
    if (!Number.isInteger(parentProcessId) || !Number.isInteger(processGroupId) || !startTimeTicks) {
      return null;
    }
    return { parentProcessId, processGroupId, startTimeTicks };
  } catch {
    return null;
  }
}

export function linuxProcessStartTimeTicks(pid: number): string | null {
  return linuxProcessStat(pid)?.startTimeTicks ?? null;
}

export function linuxProcessGroupId(pid: number): number | null {
  return linuxProcessStat(pid)?.processGroupId ?? null;
}

function linuxProviderOwnedProcesses(
  roots: readonly OpenCodeProcessIdentity[],
  ownerGeneration: string,
): OpenCodeProcessIdentity[] {
  let entries: string[];
  try {
    entries = readdirSync('/proc');
  } catch {
    return [];
  }
  const stats = new Map<number, LinuxProcessStat>();
  const ownerMarker = `${PROVIDER_OWNER_ENV}=${ownerGeneration}`;
  const ownerRoots: OpenCodeProcessIdentity[] = [];
  for (const entry of entries) {
    if (!/^\d+$/.test(entry)) continue;
    const pid = Number(entry);
    const stat = linuxProcessStat(pid);
    if (!stat) continue;
    stats.set(pid, stat);
    try {
      if (readFileSync(`/proc/${pid}/environ`, 'utf8').split('\0').includes(ownerMarker)) {
        ownerRoots.push({ pid, startTimeTicks: stat.startTimeTicks });
      }
    } catch {
    }
  }
  const children = new Map<number, number[]>();
  for (const [pid, stat] of stats) {
    const siblings = children.get(stat.parentProcessId) ?? [];
    siblings.push(pid);
    children.set(stat.parentProcessId, siblings);
  }
  const members = new Map<string, OpenCodeProcessIdentity>();
  const pending = [
    ...roots.filter((root) => stats.get(root.pid)?.startTimeTicks === root.startTimeTicks),
    ...ownerRoots,
  ];
  for (let index = 0; index < pending.length; index += 1) {
    const identity = pending[index];
    const key = `${identity.pid}:${identity.startTimeTicks}`;
    if (members.has(key)) continue;
    members.set(key, identity);
    for (const childPid of children.get(identity.pid) ?? []) {
      const child = stats.get(childPid);
      if (child) pending.push({ pid: childPid, startTimeTicks: child.startTimeTicks });
    }
  }
  return [...members.values()].sort((left, right) => left.pid - right.pid);
}

export function processIdentityAlive(pid: number, startTimeTicks: string | null): boolean {
  return startTimeTicks !== null && linuxProcessStartTimeTicks(pid) === startTimeTicks;
}

function mergeProcessIdentities(
  previous: readonly OpenCodeProcessIdentity[],
  current: readonly OpenCodeProcessIdentity[],
): OpenCodeProcessIdentity[] {
  const identities = new Map(previous.map((identity) => [
    `${identity.pid}:${identity.startTimeTicks}`,
    identity,
  ]));
  for (const identity of current) {
    identities.set(`${identity.pid}:${identity.startTimeTicks}`, identity);
  }
  return [...identities.values()].sort((left, right) => left.pid - right.pid);
}

function signalProcessIdentity(identity: OpenCodeProcessIdentity, signal: NodeJS.Signals): void {
  if (!processIdentityAlive(identity.pid, identity.startTimeTicks)) return;
  try {
    process.kill(identity.pid, signal);
  } catch {
  }
}

interface FixtureRegistration {
  id: string;
  pid: number;
  url: string;
  version: string;
  password: string;
}

async function runServiceCommand(args: string[], binary: string, root: string): Promise<number> {
  const command = args.join(' ');
  const directory = join(root, 'client');
  if (command === 'debug paths state') {
    console.log(directory);
    return 0;
  }
  if (command === 'service start') throw new Error('Shared service must never be replaced');
  return Bun.spawn([binary, ...args], {
    env: buildOpenCodeProviderEnvironment(process.env),
    stdin: 'ignore', stdout: 'inherit', stderr: 'inherit',
  }).exited;
}

async function waitForProviderStartGate(
  path: string | undefined,
  isStopping: () => boolean,
): Promise<void> {
  if (!path) return;
  while (!isStopping()) {
    try {
      await access(path);
      return;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error;
    }
    await Bun.sleep(10);
  }
}

export async function runOpenCodeProcessSupervisor(argv: string[]): Promise<number> {
  const worker = argv.join(' ') === 'serve --service';
  const parentPid = process.ppid;
  const parentStartTimeTicks = linuxProcessStartTimeTicks(parentPid);
  const binary = process.env.GARCON_TEST_OPENCODE_REAL_BINARY;
  const processStateDir = process.env.GARCON_TEST_OPENCODE_PROCESS_STATE;
  const verificationPath = process.env.GARCON_TEST_OPENCODE_VERIFICATION;
  const proxyRoot = process.env.GARCON_TEST_OPENCODE_PROXY_DIR;
  const proxyDir = proxyRoot ? join(proxyRoot, String(parentPid)) : null;
  if (!binary || !processStateDir || !verificationPath || !parentStartTimeTicks) {
    process.stderr.write(
      'OpenCode supervisor requires its binary, verification, process state, and original parent identity.\n',
    );
    return 2;
  }
  if (!worker && argv.length) return runServiceCommand(argv, binary, processStateDir);
  await mkdir(join(processStateDir, 'client'), { recursive: true, mode: 0o700 });
  const mode: OpenCodeProcessState['mode'] = proxyDir ? 'proxy' : 'direct';
  const generationId = crypto.randomUUID();
  const childEnv = buildOpenCodeProviderEnvironment(process.env);
  childEnv[PROVIDER_OWNER_ENV] = generationId;
  const wrapperStartTimeTicks = linuxProcessStartTimeTicks(process.pid);
  if (!wrapperStartTimeTicks) {
    process.stderr.write('OpenCode supervisor could not establish its Linux process identity.\n');
    return 2;
  }

  const statePath = join(processStateDir, `wrapper-${process.pid}.json`);
  const state: OpenCodeProcessState = {
    generationId,
    wrapperPid: process.pid,
    wrapperStartTimeTicks,
    providerPid: 0,
    providerStartTimeTicks: null,
    providerProcessGroupId: null,
    providerOwnedProcesses: [],
    parentPid,
    parentStartTimeTicks,
    mode,
    status: 'running',
  };
  let stateWriteTail = Promise.resolve();
  const writeState = (): Promise<void> => {
    const snapshot = {
      ...state,
      providerOwnedProcesses: [...state.providerOwnedProcesses],
    };
    const write = stateWriteTail.then(async () => {
      await mkdir(processStateDir, { recursive: true });
      await writeJsonAtomic(statePath, snapshot);
    });
    stateWriteTail = write.catch(() => undefined);
    return write;
  };

  let stopping = false;
  let exitCode = 0;
  let provider: Bun.Subprocess | null = null;
  let frontend: Server | null = null;
  let shutdownPromise: Promise<void> | null = null;
  let parentWatcher: ReturnType<typeof setInterval> | null = null;
  let providerProcessWatcher: ReturnType<typeof setInterval> | null = null;
  const refreshProviderProcesses = (): boolean => {
    if (!state.providerPid || !state.providerStartTimeTicks) return false;
    const roots = mergeProcessIdentities(state.providerOwnedProcesses, [{
      pid: state.providerPid,
      startTimeTicks: state.providerStartTimeTicks,
    }]);
    const members = mergeProcessIdentities(
      state.providerOwnedProcesses,
      linuxProviderOwnedProcesses(roots, state.generationId),
    );
    const changed = members.length !== state.providerOwnedProcesses.length
      || members.some((member, index) => {
        const previous = state.providerOwnedProcesses[index];
        return previous?.pid !== member.pid || previous.startTimeTicks !== member.startTimeTicks;
      });
    if (changed) state.providerOwnedProcesses = members;
    return changed;
  };
  let announceShutdown!: () => void;
  const shutdownStarted = new Promise<void>((resolve) => {
    announceShutdown = resolve;
  });
  const shutdown = (reason: NonNullable<OpenCodeProcessState['reason']>): void => {
    if (shutdownPromise) return;
    stopping = true;
    announceShutdown();
    if (parentWatcher) clearInterval(parentWatcher);
    if (providerProcessWatcher) clearInterval(providerProcessWatcher);
    refreshProviderProcesses();
    state.backendUrl = undefined;
    state.status = 'stopping';
    state.reason = reason;
    shutdownPromise = (async () => {
      if (provider) {
        exitCode = await stopProviderProcesses({
          provider,
          state,
          refreshMembers: refreshProviderProcesses,
        }).catch(() => 1);
      }
      refreshProviderProcesses();
      frontend?.closeAllConnections?.();
      frontend?.close();
      state.status = 'stopped';
      await writeState().catch(() => undefined);
    })();
  };

  parentWatcher = setInterval(() => {
    if (
      (!worker && process.ppid !== parentPid)
      || !processIdentityAlive(parentPid, parentStartTimeTicks)
    ) {
      shutdown('parent-exited');
    }
  }, PARENT_WATCH_MS);
  parentWatcher.unref?.();

  process.on('SIGTERM', () => shutdown('signal'));
  process.on('SIGINT', () => shutdown('signal'));

  try {
    await mkdir(processStateDir, { recursive: true });
    if (proxyDir) await mkdir(proxyDir, { recursive: true });
    if (stopping) {
      await shutdownPromise;
      return exitCode;
    }

    const verification = await readJsonFile<OpenCodeBinaryVerification>(verificationPath);
    if (
      verification?.binary !== binary
      || verification.version !== PINNED_OPENCODE_VERSION
    ) {
      throw new Error('Pinned OpenCode binary was not verified during fixture preparation.');
    }
    state.version = verification.version;
    await writeState();
    if (
      stopping
      || (!worker && process.ppid !== parentPid)
      || !processIdentityAlive(parentPid, parentStartTimeTicks)
    ) {
      shutdown('parent-exited');
      await shutdownPromise;
      return exitCode;
    }

    const setsidBinary = Bun.which('setsid');
    if (!setsidBinary) {
      throw new Error('Scripted OpenCode tests require the Linux setsid utility.');
    }

    const registerProvider = async (child: Bun.Subprocess): Promise<void> => {
      provider = child;
      state.providerPid = child.pid ?? 0;
      state.providerStartTimeTicks = linuxProcessStartTimeTicks(state.providerPid);
      if (!state.providerPid || !state.providerStartTimeTicks) {
        throw new Error('OpenCode supervisor could not establish the provider process identity.');
      }
      refreshProviderProcesses();
      void child.exited.then(() => {
        if (!stopping) shutdown('provider-exited');
      });
      const groupDeadline = Date.now() + 1_000;
      while (!stopping && Date.now() < groupDeadline) {
        if (linuxProcessGroupId(state.providerPid) === state.providerPid) {
          state.providerProcessGroupId = state.providerPid;
          refreshProviderProcesses();
          providerProcessWatcher = setInterval(() => {
            if (refreshProviderProcesses()) void writeState().catch(() => undefined);
          }, PROVIDER_PROCESS_WATCH_MS);
          providerProcessWatcher.unref?.();
          return;
        }
        await Bun.sleep(5);
      }
      if (stopping) return;
      throw new Error('OpenCode supervisor could not establish the provider process group.');
    };

    await waitForProviderStartGate(
      process.env.GARCON_TEST_OPENCODE_START_GATE,
      () => stopping,
    );
    if (stopping) {
      await shutdownPromise;
      return exitCode;
    }
    const backend = Bun.spawn([
      setsidBinary, binary, 'serve', '--service', '--hostname=0.0.0.0', '--port=0',
    ], {
      env: childEnv,
      stdin: 'ignore',
      stdout: 'pipe',
      stderr: 'inherit',
    });
    await registerProvider(backend);
    await writeState();
    const backendUrl = (await waitForBackendReady(backend)).replace('0.0.0.0', '127.0.0.1');
    if (stopping) {
      await shutdownPromise;
      return exitCode;
    }
    state.backendUrl = backendUrl;
    await writeState();
    let url = backendUrl;
    if (proxyDir) {
      const serve = { hostname: '0.0.0.0', port: 0 };
      frontend = startTransportProxy({
        backendUrl, listen: serve, proxyDir,
        captureGlobalEvents: process.env.GARCON_TEST_OPENCODE_CAPTURE_GLOBAL_EVENTS === '1',
      });
      const listening = new Promise<void>((resolve, reject) => {
        frontend!.once('error', reject);
        frontend!.listen(serve.port, serve.hostname, () => resolve());
      });
      await Promise.race([listening, shutdownStarted]);
      if (stopping) {
        await shutdownPromise;
        return exitCode;
      }
      const address = frontend.address();
      if (!address || typeof address !== 'object') throw new Error('Missing OpenCode proxy address.');
      url = `http://127.0.0.1:${address.port}`;
    }
    const file = join(childEnv.XDG_STATE_HOME, 'opencode', 'service.json');
    const registration = await readJsonFile<FixtureRegistration>(file);
    if (!registration || registration.pid !== backend.pid || registration.version !== PINNED_OPENCODE_VERSION) {
      throw new Error('Unexpected OpenCode service registration.');
    }
    await writeJsonAtomic(join(processStateDir, 'client', 'service.json'), { ...registration, url });
  } catch (error) {
    if (!stopping) {
      shutdown('startup-failed');
      await shutdownPromise;
      throw error;
    }
  }

  while (!shutdownPromise) {
    await Bun.sleep(25);
  }
  await shutdownPromise;
  return exitCode;
}

export function waitForBackendReady(backend: BackendReadinessProcess): Promise<string> {
  return new Promise<string>((resolve, reject) => {
    let output = '';
    let pendingLine = '';
    let settled = false;
    let timeout: ReturnType<typeof setTimeout> | null = null;
    const succeed = (url: string) => {
      if (settled) return;
      settled = true;
      if (timeout) clearTimeout(timeout);
      resolve(url);
    };
    const fail = (error: Error) => {
      if (settled) return;
      settled = true;
      if (timeout) clearTimeout(timeout);
      reject(error);
    };
    const consume = (text: string, flush: boolean): void => {
      pendingLine += text;
      const lines = pendingLine.split('\n');
      pendingLine = flush ? '' : lines.pop() ?? '';
      for (const line of lines) {
        const match = /^server listening on\s+(https?:\/\/[^\s]+)/.exec(line.trim());
        if (match) {
          succeed(match[1]);
        } else if (line.trim()) {
          process.stdout.write(`${line}\n`);
        }
      }
    };
    timeout = setTimeout(() => {
      fail(new Error(`Pinned OpenCode backend never listened.\n${output}`));
    }, 15_000);
    timeout.unref();
    void backend.exited.then((code) => {
      fail(new Error(`Pinned OpenCode backend exited with code ${code} before readiness.\n${output}`));
    });
    void (async () => {
      const decoder = new TextDecoder();
      for await (const chunk of backend.stdout) {
        const text = decoder.decode(chunk, { stream: true });
        output += text;
        consume(text, false);
      }
      const tail = decoder.decode();
      output += tail;
      consume(tail, true);
    })().catch(fail);
  });
}

function omitBufferedPermissionReply(
  buffered: Buffer[],
  identity: OpenCodePermissionReplyIdentity,
  write: (bytes: Buffer) => void,
): number {
  const bytes = Buffer.concat(buffered);
  const delimiters = /\r?\n\r?\n/g;
  const framed = bytes.toString('latin1');
  let offset = 0;
  let omitted = 0;
  for (let match = delimiters.exec(framed); match; match = delimiters.exec(framed)) {
    const frame = bytes.subarray(offset, delimiters.lastIndex);
    const data = frame.toString('utf8').split(/\r?\n/)
      .filter(line => line.startsWith('data:')).map(line => line.slice(5).trimStart()).join('\n');
    const payload = data.includes('"permission.replied"') ? (JSON.parse(data) as {
      type: string; data?: Partial<OpenCodePermissionReplyIdentity>;
    }) : undefined;
    if (payload?.type === 'permission.replied'
      && payload.data?.sessionID === identity.sessionID
      && payload.data.requestID === identity.requestID) {
      omitted++;
    } else {
      write(frame);
    }
    offset = delimiters.lastIndex;
  }
  write(bytes.subarray(offset));
  return omitted;
}

function startTransportProxy(input: {
  backendUrl: string;
  listen: { hostname: string; port: number };
  proxyDir: string;
  captureGlobalEvents: boolean;
}): Server {
  const directivesPath = join(input.proxyDir, 'directives.json');
  const observationsPath = join(input.proxyDir, 'observations.json');
  const ledgerAddressPath = join(input.proxyDir, 'ledger-address');
  const capturePath = join(input.proxyDir, OPENCODE_GLOBAL_EVENT_CAPTURE);
  const capture = (connectionId: number, event:
    | { kind: 'upstream'; held: boolean; data: string }
    | { kind: 'release' | 'reset' | 'end' },
  ) => {
    if (input.captureGlobalEvents) {
      appendFileSync(capturePath, `${JSON.stringify({ at: Date.now(), connectionId, ...event })}\n`);
    }
  };
  const backend = new URL(input.backendUrl);
  const observations: TransportObservations = {
    appliedSeq: 0,
    requests: [],
    connections: [],
    responses: [],
  };
  const runtimes = new Map<number, GlobalConnectionRuntime>();
  const responseRuntimes = new Map<number, HeldResponseRuntime>();
  const heldResponsePaths = new Map<string, boolean>();
  let nextConnectionId = 0;
  let nextResponseId = 0;
  let lastAppliedSeq = 0;
  let holdArmed = false;
  let releasePost: (() => void) | undefined;
  let stalledPost: string | undefined;
  const droppedPatches = new Set<string>();
  const refusals = new Map<string, string>();
  let observationsDirty = false;
  let writingObservations = false;

  const markObservationsDirty = () => {
    observationsDirty = true;
  };
  const flushObservations = async () => {
    if (writingObservations || !observationsDirty) return;
    writingObservations = true;
    observationsDirty = false;
    try {
      await writeJsonAtomic(observationsPath, observations);
    } catch {
    } finally {
      writingObservations = false;
      if (observationsDirty) await flushObservations();
    }
  };
  const observationPump = setInterval(() => void flushObservations(), 25);
  observationPump.unref?.();

  const applyDirectives = async () => {
    let parsed: TransportDirectives | null = null;
    try {
      parsed = await readJsonFile<TransportDirectives>(directivesPath);
    } catch {
      return;
    }
    if (!parsed || !Array.isArray(parsed.directives)) return;
    for (const directive of parsed.directives) {
      if (directive.seq <= lastAppliedSeq) continue;
      lastAppliedSeq = directive.seq;
      if (directive.action === 'hold') {
        holdArmed = true;
      } else if (directive.action === 'stall-post') {
        stalledPost = directive.path;
      } else if (directive.action === 'release-post') {
        releasePost?.();
        releasePost = undefined;
      } else if (directive.action === 'drop-patch' && directive.path) {
        droppedPatches.add(directive.path);
      } else if ((directive.action === 'refuse-post' || directive.action === 'refuse-patch') && directive.path && typeof directive.refusal === 'string') {
        const method = directive.action === 'refuse-post' ? 'POST' : 'PATCH';
        refusals.set(`${method} ${directive.path}`, directive.refusal);
      } else if (directive.action === 'hold-response' && typeof directive.path === 'string') {
        heldResponsePaths.set(directive.path, directive.beforeHeaders === true);
      } else if (directive.action === 'release-response') {
        responseRuntimes.get(directive.responseId ?? -1)?.release(directive.replacementStatus);
      } else if (directive.action === 'drop-response') {
        responseRuntimes.get(directive.responseId ?? -1)?.drop();
      } else {
        const runtime = runtimes.get(directive.connectionId ?? -1);
        if (runtime) {
          if (
            directive.action === 'hold-through-markers'
            && typeof directive.startMarker === 'string'
            && typeof directive.endMarker === 'string'
          ) runtime.holdThroughMarkers(directive.startMarker, directive.endMarker);
          if (directive.action === 'release') runtime.release(directive.omitPermissionReply);
          if (directive.action === 'reset') runtime.reset();
        }
      }
      observations.appliedSeq = lastAppliedSeq;
      markObservationsDirty();
    }
  };
  const directivePump = setInterval(() => void applyDirectives(), DIRECTIVE_POLL_MS);
  directivePump.unref?.();

  const recordRequest = (method: string, path: string, refusal?: string) => {
    const observation: OpenCodeRequestObservation = { method, path, ...(refusal === undefined ? {} : { refused: true }) };
    if (method === 'POST' && /^\/session(?:\/[^/]+\/prompt)?$/.test(path)) {
      try {
        const ledgerPath = readFileSync(ledgerAddressPath, 'utf8');
        try {
          observation.ledger = { rows: probeTranscriptLedger(ledgerPath) };
        } catch (error) {
          observation.ledger = { error: String(error) };
        }
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'ENOENT') {
          observation.ledger = { error: String(error) };
        }
      }
    }
    observations.requests.push(observation);
    if (observations.requests.length > MAX_OBSERVED_REQUESTS) {
      observations.requests.splice(0, observations.requests.length - MAX_OBSERVED_REQUESTS);
    }
    markObservationsDirty();
  };

  return createServer(async (request, response) => {
    const path = (request.url ?? '/').split('?')[0].replace(/^\/api\//, '/');
    const method = request.method ?? 'GET';
    const refusal = refusals.get(`${method} ${path}`);
    recordRequest(method, path, refusal);
    if (method === 'POST' && stalledPost && path.startsWith(stalledPost)) {
      stalledPost = undefined;
      await new Promise<void>(resolve => { releasePost = resolve; });
    }
    if (method === 'PATCH' && droppedPatches.delete(path)) {
      request.destroy();
      return;
    }
    if (refusal !== undefined) {
      refusals.delete(`${method} ${path}`);
      request.resume();
      response.writeHead(400, { 'content-type': 'application/json' });
      response.end(JSON.stringify({ name: 'UnknownError', data: { message: refusal } }));
      return;
    }
    const beforeHeaders = heldResponsePaths.get(path);
    const holdResponse = heldResponsePaths.delete(path);
    const upstream = httpRequest({
      hostname: backend.hostname,
      port: backend.port,
      path: request.url ?? '/',
      method,
      headers: { ...request.headers, host: backend.host },
    }, (backendResponse) => {
      if (!beforeHeaders) response.writeHead(backendResponse.statusCode ?? 502, backendResponse.headers);
      if (path !== '/event') {
        if (!holdResponse) {
          backendResponse.pipe(response);
          return;
        }
        const observation: HeldResponseObservation = {
          id: ++nextResponseId,
          path,
          held: true,
          released: false,
          closed: false,
          status: backendResponse.statusCode ?? 502,
        };
        observations.responses.push(observation);
        markObservationsDirty();
        const buffered: Buffer[] = [];
        let upstreamEnded = false;
        const runtime: HeldResponseRuntime = {
          observation,
          release(replacementStatus) {
            if (observation.released || observation.closed) return;
            if (replacementStatus && !beforeHeaders) return;
            observation.released = true;
            if (replacementStatus) {
              observation.replacementStatus = replacementStatus;
              buffered.length = 0;
              response.writeHead(replacementStatus, { 'content-type': 'application/json' });
              response.end(JSON.stringify({ name: 'UnknownError', data: { message: 'Injected permission reply failure' } }));
              markObservationsDirty();
              return;
            }
            if (beforeHeaders) response.writeHead(observation.status, backendResponse.headers);
            for (const chunk of buffered) response.write(chunk);
            buffered.length = 0;
            if (upstreamEnded) response.end();
            markObservationsDirty();
          },
          drop() {
            if (observation.released || observation.closed) return;
            observation.closed = true;
            request.socket.destroy();
            markObservationsDirty();
          },
        };
        responseRuntimes.set(observation.id, runtime);
        backendResponse.on('data', (chunk: Buffer) => {
          if (observation.closed || observation.replacementStatus) return;
          if (observation.released) response.write(chunk);
          else buffered.push(chunk);
        });
        backendResponse.on('end', () => {
          upstreamEnded = true;
          if (observation.released && !observation.closed && !observation.replacementStatus) response.end();
        });
        backendResponse.on('error', () => {
          observation.closed = true;
          markObservationsDirty();
          response.destroy();
        });
        response.on('close', () => {
          observation.closed = true;
          markObservationsDirty();
          backendResponse.destroy();
        });
        return;
      }

      const connection: GlobalConnectionObservation = {
        id: ++nextConnectionId,
        path,
        held: false,
        released: false,
        markerHeld: false,
        endMarkerObserved: false,
        reset: false,
        closed: false,
      };
      observations.connections.push(connection);
      const runtime: GlobalConnectionRuntime = {
        observation: connection,
        holdsConnectedFrame: holdArmed,
        markerHold: null,
        buffered: [],
        holdThroughMarkers(startMarker, endMarker) {
          if (connection.released || connection.closed) return;
          runtime.markerHold = { startMarker, endMarker, observedText: '' };
          connection.markerHeld = false;
          connection.endMarkerObserved = false;
          markObservationsDirty();
        },
        release(omitPermissionReply) {
          if (connection.released || connection.closed) return;
          capture(connection.id, { kind: 'release' });
          connection.released = true;
          if (omitPermissionReply) {
            connection.omittedPermissionReplies = omitBufferedPermissionReply(
              runtime.buffered, omitPermissionReply, bytes => response.write(bytes),
            );
          } else {
            for (const held of runtime.buffered) response.write(held);
          }
          runtime.buffered = [];
          runtime.markerHold = null;
          markObservationsDirty();
        },
        reset() {
          if (connection.reset || connection.closed) return;
          capture(connection.id, { kind: 'reset' });
          connection.reset = true;
          connection.closed = true;
          backendResponse.destroy(new Error('Intentional OpenCode SSE reset'));
          response.destroy(new Error('Intentional OpenCode SSE reset'));
          markObservationsDirty();
        },
      };
      runtimes.set(connection.id, runtime);
      holdArmed = false;
      markObservationsDirty();

      let observedText = '';
      backendResponse.on('data', (chunk: Buffer) => {
        if (connection.reset || connection.closed) return;
        if (input.captureGlobalEvents) {
          capture(connection.id, {
            kind: 'upstream',
            held: !connection.released && (runtime.holdsConnectedFrame || runtime.markerHold !== null),
            data: chunk.toString('base64'),
          });
        }
        if (runtime.holdsConnectedFrame && !connection.released) {
          runtime.buffered.push(chunk);
          observedText += chunk.toString('utf8');
          if (!connection.held && observedText.includes('server.connected')) {
            connection.held = true;
            markObservationsDirty();
          }
          return;
        }
        if (runtime.markerHold && !connection.released) {
          runtime.buffered.push(chunk);
          runtime.markerHold.observedText += chunk.toString('utf8');
          if (
            !connection.markerHeld
            && runtime.markerHold.observedText.includes(runtime.markerHold.startMarker)
          ) {
            connection.markerHeld = true;
            markObservationsDirty();
          }
          if (
            connection.markerHeld
            && !connection.endMarkerObserved
            && runtime.markerHold.observedText.includes(runtime.markerHold.endMarker)
          ) {
            connection.endMarkerObserved = true;
            markObservationsDirty();
          }
          return;
        }
        response.write(chunk);
      });
      backendResponse.on('end', () => {
        capture(connection.id, { kind: 'end' });
        connection.closed = true;
        markObservationsDirty();
        response.end();
      });
      backendResponse.on('error', () => {
        connection.closed = true;
        markObservationsDirty();
        response.destroy();
      });
      response.on('close', () => {
        connection.closed = true;
        markObservationsDirty();
        backendResponse.destroy();
      });
    });
    upstream.on('error', () => {
      if (!response.headersSent) response.writeHead(502);
      response.end();
    });
    request.on('aborted', () => upstream.destroy());
    request.pipe(upstream);
  });
}

if (import.meta.main) {
  runOpenCodeProcessSupervisor(process.argv.slice(2))
    .then((code) => process.exit(code))
    .catch((error) => {
      process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
      process.exit(1);
    });
}

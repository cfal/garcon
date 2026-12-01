import { appendFile, mkdtemp, mkdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { ChatDetailsResponse } from '../../../common/chat-details.js';
import type { TranscriptExportResponse } from '../../../common/chat-export-contracts.js';
import type { AddChatRowRequest, AddChatRowResponse } from '../../../common/chat-row-contracts.js';
import type { ReadTextResponse } from '../../../common/file-contracts.js';
import type { TerminalCreateResponse, TerminalListResponse, TerminalStreamServerMessage } from '../../../common/terminal.js';
import type { PrimaryWsServerMessage } from '../../../common/ws-protocol.js';
import { ExecutionBackendFixture } from '../../../integration-tests/support/execution-backend.js';
import { FakeChatCompletionsModel, chatCompletionsText } from '../../../integration-tests/support/fake-chat-completions-model.js';
import { GarconTestClient } from '../../../integration-tests/support/garcon-client.js';
import { startServer, type ServerBuild, type StartedServer } from './environment.js';

interface Build { name: string; build: ServerBuild; mode: string }
interface Stats { cpuMicros: number; rssMiB: number; pids: number[] }
interface Context {
  repoRoot: string;
  releaseDir: string;
  webBuildDir: string;
  builds: Build[];
  repetitions: number;
  processTree(...roots: number[]): Stats;
  record(): Promise<unknown>;
  data: WorkloadData;
}
interface Key {
  section: 'B' | 'C' | 'D' | 'E' | 'G';
  name: string;
  configuration: string;
  clients: number;
  round: number;
}
interface Operation {
  latencyMs?: number;
  bytes?: number;
  providerChunks?: number;
  providerRows?: number;
  broadcastRows?: number;
}
interface Sample extends Key {
  operationMs: number[];
  elapsedMs: number;
  cpuMicros: number;
  rssMiB: number;
  peakRssMiB: number | null;
  rssProbeCount: number;
  bytes: number;
  providerChunks: number;
  providerRows: number;
  broadcastRows: number;
  probeMs: number[];
  stalls: string[];
  processProof?: { roots: number[]; start: number[]; end: number[] };
  nativeFallbackVerified?: true;
}
export interface WorkloadData {
  samples: Sample[];
  omissions: (Key & { error: string })[];
}

const longRows = 10_000;
const streamingChunks = 3_000;
const shell = 'shell';
const direct = 'direct-openai-compatible';
export const fanoutName = 'Pre-append ledger timestamp to last subscriber';
const textBlocks = [chatCompletionsText('Synthetic short model reply.')];
const needle = 'garconbenchneedle';
let chatSequence = 0n;
const chatId = () => (2000000000000000n + ++chatSequence).toString();
class FallbackProofError extends Error {}

async function verifyNoFallback(path: string): Promise<void> {
  const log = await Bun.file(path).text().catch((cause: unknown) => {
    throw new FallbackProofError('Could not verify the native fallback log', { cause });
  });
  if (log.trim()) throw new FallbackProofError('Native server used the original fallback');
}

function requireProcessRoots(roots: number[], snapshot: Stats, boundary: 'start' | 'end'): void {
  const missing = roots.filter((pid) => !snapshot.pids.includes(pid));
  if (missing.length) throw new Error(`Missing benchmark process roots at ${boundary}: ${missing.join(', ')}`);
}

async function sample(context: Context, key: Key, roots: number[], logs: () => string,
  repetitions: number, operation: (index: number) => Promise<Operation | void>,
  options: { probe?: GarconTestClient; writers?: number; verify?(): void | Promise<void> } = {}): Promise<void> {
  const { probe, writers = key.clients } = options;
  const operationMs: number[] = [];
  let bytes = 0;
  let providerChunks = 0;
  let providerRows = 0;
  let broadcastRows = 0;
  const probeMs: number[] = [];
  let memoryTimer: ReturnType<typeof setInterval> | undefined;
  try {
    // A round of warm-up at the measured concurrency, using distinct inputs.
    const warmed = await Promise.allSettled(Array.from({ length: writers }, (_, i) => operation(-1 - i)));
    const warmupFailure = warmed.find((run) => run.status === 'rejected');
    if (warmupFailure) throw warmupFailure.reason;
    const logsAt = logs().length;
    let probing = true;
    let firstError: { error: unknown } | undefined;
    const before = context.processTree(...roots);
    requireProcessRoots(roots, before, 'start');
    let peakRssMiB = before.rssMiB;
    let rssProbeCount = 1;
    const monitorMemory = key.section === 'D' || key.section === 'E';
    if (monitorMemory) memoryTimer = setInterval(() => {
      peakRssMiB = Math.max(peakRssMiB, context.processTree(...roots).rssMiB);
      rssProbeCount++;
    }, 25);
    const started = performance.now();
    const pings = probe ? (async () => {
      while (probing) {
        const sent = performance.now();
        await probe.ping({ trace: 'omit' });
        probeMs.push(performance.now() - sent);
        if (probing) await Bun.sleep(10);
      }
    })().catch((error: unknown) => { firstError ??= { error }; }) : undefined;
    let next = 0;
    await Promise.all(Array.from({ length: writers }, async () => {
      while (!firstError) {
        const index = next++;
        if (index >= repetitions) break;
        const sent = performance.now();
        try {
          const result = await operation(index);
          operationMs.push(result?.latencyMs ?? performance.now() - sent);
          bytes += result?.bytes ?? 0;
          providerChunks += result?.providerChunks ?? 0;
          providerRows += result?.providerRows ?? 0;
          broadcastRows += result?.broadcastRows ?? 0;
        } catch (error) { firstError ??= { error }; }
      }
    }));
    const elapsedMs = performance.now() - started;
    clearInterval(memoryTimer);
    const after = context.processTree(...roots);
    probing = false;
    await pings;
    if (firstError) throw firstError.error;
    requireProcessRoots(roots, after, 'end');
    if (operationMs.length !== repetitions || after.cpuMicros < before.cpuMicros) throw new Error('Incomplete operation or CPU sample');
    await options.verify?.();
    const stalls = logs().slice(logsAt).split('\n').filter((line) => /event[ -]loop.*stall|stall.*event[ -]loop/i.test(line));
    context.data.samples.push({ ...key, operationMs, elapsedMs, cpuMicros: after.cpuMicros - before.cpuMicros,
      rssMiB: after.rssMiB, peakRssMiB: monitorMemory ? Math.max(peakRssMiB, after.rssMiB) : null,
      rssProbeCount: monitorMemory ? rssProbeCount + 1 : 0, bytes, providerChunks, providerRows, broadcastRows, probeMs, stalls,
      ...(key.section === 'G' ? { processProof: { roots, start: before.pids, end: after.pids } } : {}) });
    console.log(`${key.round} ${key.configuration} / ${key.name} (${key.clients}): ${Math.round(repetitions * 1000 / elapsedMs)} ops/s`);
  } catch (error) {
    omit(context, key, error);
  } finally { clearInterval(memoryTimer); }
}

function detail(error: unknown): string { return error instanceof Error ? error.message : String(error); }

function omit(context: Context, key: Key, error: unknown): void {
  const message = detail(error);
  context.data.omissions.push({ ...key, error: message.slice(0, 4096) });
  console.error(`${key.round} ${key.configuration} / ${key.name} (${key.clients}): ${message.split('\n', 1)[0]}`);
}

async function clientFor(server: StartedServer): Promise<GarconTestClient> {
  const client = await GarconTestClient.connect(server.baseUrl, { authToken: server.token, requestTimeoutMs: 60_000 });
  try {
    await client.ping();
    return client;
  } catch (error) {
    await client.close().catch(() => undefined);
    throw error;
  }
}

async function withLocal(context: Context, build: Build,
  work: (server: StartedServer, client: GarconTestClient) => Promise<void>): Promise<void> {
  const server = await startServer(context.repoRoot, build.build, { webBuildDir: context.webBuildDir,
    environment: { GARCON_RS_CONTROLLER: build.mode } });
  try {
    const client = await clientFor(server);
    try {
      await client.updateSettings({ ui: { chatTitle: { enabled: false } }, features: { transcriptSearch: { enabled: false } } });
      await work(server, client);
    } finally { await client.close(); }
  } finally {
    try {
      try {
        if (!await server.shutdown()) throw new Error('Workload server required forced shutdown');
      } finally {
        if (build.mode === 'native') await verifyNoFallback(server.fallbackLogPath);
      }
    } finally { await server.dispose(); }
  }
}

async function shortTurn(client: GarconTestClient, agentId: string, id: string, projectPath: string,
  provider?: Awaited<ReturnType<GarconTestClient['createOpenAiProvider']>>): Promise<number> {
  const afterIndex = client.markEvents();
  const input = { chatId: id, projectPath, origin: 'interactive' as const,
    clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(), agentId,
    permissionMode: 'default' as const, thinkingMode: 'none' as const,
    agentSettings: { ownerId: agentId, schemaVersion: 1, values: {} },
    model: provider?.model ?? 'sh', command: provider ? 'Synthetic benchmark prompt.' : "printf 'synthetic shell reply\\n'",
    ...(provider ? { apiProviderId: provider.providerId, modelEndpointId: provider.endpointId, modelProtocol: provider.protocol } : {}),
  };
  const sent = performance.now();
  const gotTerminal = client.waitForTurnTerminal(id, undefined, { afterIndex, timeoutMs: 15_000 })
    .then((terminal) => ({ terminal, elapsed: performance.now() - sent }));
  const [started, { terminal, elapsed }] = await Promise.all([client.startChat(input), gotTerminal]);
  if (terminal.type !== 'agent-run-finished' || terminal.turnId !== started.turnId) {
    throw new Error(`unexpected turn terminal ${JSON.stringify(terminal)}`);
  }
  return elapsed;
}

async function turnWorkloads(context: Context, build: Build, round: number): Promise<void> {
  const model = FakeChatCompletionsModel.start();
  try {
    await withLocal(context, build, async (server, client) => {
      const provider = await client.createOpenAiProvider(model.baseUrl);
      const roots = [server.pid];
      for (const agent of [shell, direct]) {
        for (const clients of [1, 8, 32]) {
          const key: Key = { section: 'D', name: `${agent === shell ? 'Shell' : 'Direct'} short turn`, configuration: build.name, clients, round };
          await sample(context, key, roots, server.logs, Math.max(128, clients * 6), async () => {
            if (agent === direct) model.scriptTurn(textBlocks);
            return { latencyMs: await shortTurn(client, agent, chatId(), server.dirs.projectDir, agent === direct ? provider : undefined) };
          }, agent === direct ? { verify: () => model.assertSettled() } : {});
        }
      }
      const blocks = Array.from({ length: streamingChunks }, () => chatCompletionsText('text '));
      const output = 'text '.repeat(streamingChunks).trim();
      const observed: { id: string; ordinal: number }[] = [];
      await sample(context, { section: 'D', name: 'Direct streaming turn', configuration: build.name, clients: 1, round },
        roots, server.logs, 6, async () => {
          const id = chatId();
          const afterIndex = client.markEvents();
          model.scriptTurn(blocks);
          const latencyMs = await shortTurn(client, direct, id, server.dirs.projectDir, provider);
          const delivered = client.eventsSince(afterIndex).flatMap((event) => event.type === 'chat-messages' && event.chatId === id
            ? event.messages.filter(({ message }) => message.type === 'assistant-message') : []);
          const row = delivered[0];
          if (delivered.length !== 1 || row?.message.type !== 'assistant-message' || row.message.content.trim() !== output) {
            throw new Error('Streaming reply did not arrive intact on the WebSocket');
          }
          observed.push({ id, ordinal: row.ordinal });
          return { latencyMs, providerChunks: streamingChunks, providerRows: delivered.length, broadcastRows: delivered.length };
        }, { async verify() {
          model.assertSettled();
          for (const { id, ordinal } of observed) {
            const messages = (await client.getMessages(id)).messages.filter(({ message }) => message.type === 'assistant-message');
            const row = messages[0];
            if (messages.length !== 1 || row?.ordinal !== ordinal
              || row.message.type !== 'assistant-message' || row.message.content.trim() !== output) {
              throw new Error('Streaming reply did not arrive intact in the ledger');
            }
          }
        } });
    });
  } finally { model.stop(); }
}

async function prepareLongChat(server: StartedServer, client: GarconTestClient, model: FakeChatCompletionsModel): Promise<{ id: string; highWatermark: number }> {
  const provider = await client.createOpenAiProvider(model.baseUrl);
  const id = chatId();
  model.scriptTurn(textBlocks);
  await shortTurn(client, direct, id, server.dirs.projectDir, provider);
  model.assertSettled();
  const details = await client.get<ChatDetailsResponse>(`/api/v1/chats/details?chatId=${id}`);
  if (details.transcriptSource?.kind !== 'filesystem-path') throw new Error('Long fixture has no native file');
  const source = details.transcriptSource.value;
  const initial = await Bun.file(source).text();
  const nativeMessages = initial.trim().split('\n').map((line) => JSON.parse(line) as { type: string })
    .filter(({ type }) => type === 'user' || type === 'assistant');
  if (nativeMessages.length !== 2) throw new Error(`Expected two native messages, got ${nativeMessages.length}`);
  const lines: string[] = [];
  const body = 'Fixed synthetic benchmark history. '.repeat(6);
  for (let i = 1; i < longRows / 2; i++) {
    const runId = `benchmark-seed-${i}`;
    const at = new Date(Date.UTC(2026, 0, 1) + i * 1000).toISOString();
    lines.push(JSON.stringify({ type: 'user', at, runId, content: `Request ${i}. ${body}`, attachments: [] }));
    lines.push(JSON.stringify({ type: 'assistant', at, runId, content: `Reply ${i}. ${body}${i === 1 ? needle : ''}`, checkpoint: null }));
  }
  await appendFile(source, `${initial.endsWith('\n') ? '' : '\n'}${lines.join('\n')}\n`);
  const reloaded = await client.reloadChat(id);
  const report = await client.get<TranscriptExportResponse>(`/api/v1/chats/export?chatId=${id}&format=markdown`);
  if (report.totalEntryCount !== longRows || !report.document.includes(needle)) {
    throw new Error(`Long fixture exported ${report.totalEntryCount} entries rather than ${longRows}`);
  }
  return { id, highWatermark: reloaded.lastOrdinal };
}

async function appendRow(client: GarconTestClient, id: string, view: string): Promise<AddChatRowResponse> {
  return client.post('/api/v1/chats/rows', {
    chatId: id, transcriptViewId: view, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
    presentation: { style: 'notice' }, format: 'plain', disclosure: 'expanded', content: 'Synthetic benchmark row.',
  } satisfies AddChatRowRequest);
}

async function fanout(context: Context, build: Build, server: StartedServer, client: GarconTestClient,
  id: string, clients: number, round: number): Promise<void> {
  const key: Key = { section: 'C', name: fanoutName, configuration: build.name, clients, round };
  const sockets: GarconTestClient[] = [];
  try {
    const page = await client.getMessages(id, { limit: 1 });
    let ordinal = page.lastOrdinal;
    const opened = await Promise.allSettled(Array.from({ length: clients }, () => clientFor(server)));
    const failed = opened.find((run) => run.status === 'rejected');
    for (const open of opened) if (open.status === 'fulfilled') sockets.push(open.value);
    if (failed) throw failed.reason;
    await Promise.all(sockets.map((socket) => socket.subscribe(id, page.transcriptViewId, ordinal)));
    await sample(context, key, [server.pid], server.logs, 256, async () => {
      const expected = ++ordinal;
      const received = sockets.map((socket) => socket.waitForEvent((event): event is Extract<PrimaryWsServerMessage, { type: 'chat-messages' }> =>
        event.type === 'chat-messages' && event.chatId === id && event.messages.some((row) => row.ordinal === expected),
      `row ${expected}`, { afterIndex: socket.markEvents(), timeoutMs: 10_000 }).then(() => Date.now()));
      const [reply, ...arrival] = await Promise.all([appendRow(client, id, page.transcriptViewId), ...received]);
      if (reply.ordinal !== expected || reply.status !== 'appended') throw new Error('Unexpected ledger row acceptance');
      const latencyMs = Math.max(...arrival) - Date.parse(reply.timestamp);
      if (!Number.isFinite(latencyMs) || latencyMs < 0) throw new Error('Inconsistent row and receiver timestamps');
      return { latencyMs, broadcastRows: clients };
    }, { writers: 1 });
  } catch (error) { omit(context, key, error); }
  finally { await Promise.all(sockets.map((socket) => socket.close())); }
}

async function longWorkloads(context: Context, build: Build, round: number): Promise<void> {
  const model = FakeChatCompletionsModel.start();
  try {
    await withLocal(context, build, async (server, client) => {
      const roots = [server.pid];
      const key = (section: Key['section'], name: string, clients = 1): Key => ({ section, name, configuration: build.name, clients, round });
      await sample(context, key('B', 'Settings read'), roots, server.logs, 256, async () => {
        await client.get('/api/v1/app/settings');
      });
      await sample(context, key('B', 'Settings write (change pin position)'), roots, server.logs, 128, async (i) => {
        const pinnedInsertPosition = i % 2 ? 'top' : 'bottom';
        const reply = await client.updateSettings({ ui: { pinnedInsertPosition } });
        if (!reply.success || reply.settings.ui.pinnedInsertPosition !== pinnedInsertPosition) throw new Error('Settings write was not applied');
      });
      const { id, highWatermark } = await prepareLongChat(server, client, model);
      const probe = await clientFor(server);
      try {
        await sample(context, key('E', 'Reload 10,000 rows'), roots, server.logs, 12, async () => {
          if ((await client.reloadChat(id)).lastOrdinal !== highWatermark) throw new Error('Reload changed the row count');
        }, { probe });
        const forks: string[] = [];
        try {
          await sample(context, key('E', 'Fork 10,000 rows'), roots, server.logs, 12, async () => {
            const target = chatId();
            const result = await client.forkChat({ sourceChatId: id, chatId: target });
            if (result.chat.id !== target) throw new Error('Fork returned another chat');
            forks.push(target);
          }, { probe, async verify() {
            for (const fork of forks) {
              const report = await client.get<TranscriptExportResponse>(`/api/v1/chats/export?chatId=${fork}&format=markdown`);
              if (report.totalEntryCount !== longRows || !report.document.includes(needle)) {
                throw new Error(`Fork exported ${report.totalEntryCount} entries rather than ${longRows}`);
              }
            }
          } });
        } finally {
          for (const fork of forks) await client.deleteChat(fork);
        }
        await sample(context, key('E', 'Export 10,000 rows (Markdown)'), roots, server.logs, 12, async () => {
          const report = await client.get<TranscriptExportResponse>(`/api/v1/chats/export?chatId=${id}&format=markdown`);
          if (report.totalEntryCount !== longRows || !report.document.includes(needle)) throw new Error('Export dropped seeded rows');
          return { bytes: Buffer.byteLength(report.document) };
        }, { probe });
        const page = await client.getMessages(id, { limit: 1 });
        let ordinal = page.lastOrdinal;
        await sample(context, key('E', 'Append one ledger row'), roots, server.logs, 512, async () => {
          const reply = await appendRow(client, id, page.transcriptViewId);
          if (reply.ordinal !== ++ordinal || reply.status !== 'appended') throw new Error('Append did not commit the next row');
        }, { probe });
      } finally { await probe.close(); }
      try {
        const request = { query: needle, chatIds: [id] };
        await client.updateSettings({ features: { transcriptSearch: { enabled: true } } });
        await client.waitForSearchPhase(['ready'], { timeoutMs: 60_000, trace: 'omit' });
        await client.waitForChatSearch(request, (reply) => reply.results.some((hit) => hit.chatId === id), { timeoutMs: 60_000 });
        await sample(context, key('B', 'Indexed transcript search'), roots, server.logs, 256, async () => {
          if (!(await client.searchChats(request)).results.some((hit) => hit.chatId === id)) throw new Error('Index lost the known hit');
        });
      } catch (error) { omit(context, key('B', 'Indexed transcript search'), error); }
      finally { await client.updateSettings({ features: { transcriptSearch: { enabled: false } } }); }
      await client.disconnect();
      for (const clients of [1, 16, 64]) await fanout(context, build, server, client, id, clients, round);
    });
  } finally { model.stop(); }
}

const remoteBytes = 2 * 1024 * 1024;
const terminalBytes = 1 * 1024 * 1024;
type Worker = 'original' | 'rust';

function remoteConfiguration(build: Build, worker: Worker): string {
  return `${build.name} + ${worker === 'rust' ? 'Rust' : 'Bun'} worker`;
}

function terminalEvent<K extends TerminalStreamServerMessage['type']>(type: K, attachmentId: string) {
  return (message: PrimaryWsServerMessage): message is Extract<TerminalStreamServerMessage, { type: K }> =>
    message.type === type && 'attachmentId' in message && message.attachmentId === attachmentId;
}

async function remoteWorkloads(context: Context, build: Build, worker: Worker, round: number): Promise<void> {
  const env = { GARCON_TEST_CONTROLLER: build.mode === 'native' ? 'rust' : build.build.label === 'original' ? 'original' : 'front-door',
    GARCON_TEST_WORKER: worker, GARCON_TEST_RUST_CONTROLLER_BINARY: join(context.releaseDir, 'garcon-server'),
    GARCON_TEST_FRONT_DOOR_BINARY: join(context.releaseDir, 'garcon-server'),
    GARCON_TEST_RUST_EXECUTOR_BINARY: join(context.releaseDir, 'garcon-executor'), GARCON_TEST_RUST_COMBINED_BINARY: '' };
  const previous = Object.fromEntries(Object.keys(env).map((key) => [key, process.env[key]]));
  const root = await mkdtemp(join(tmpdir(), 'garcon-bench-remote-'));
  const dirs = { root, project: join(root, 'project'), config: join(root, 'config'), workspace: join(root, 'workspace'), home: join(root, 'home') };
  const controllerDirs = { configDir: join(root, 'controller-config'), workspaceDir: join(root, 'controller-workspace'),
    homeDir: join(root, 'controller-home'), projectDir: join(root, 'controller-project') };
  const logPath = join(root, 'fallback.log');
  const environment = { GARCON_RS_FALLBACK_LOG: logPath, GARCON_RS_CONTROLLER: build.mode, GARCON_TERMINAL_SHELL: '/bin/sh',
    GARCON_WEB_BUILD_DIR: context.webBuildDir };
  const backend = new ExecutionBackendFixture('remote-controller-dials', dirs, environment);
  const configuration = remoteConfiguration(build, worker);
  const key = (name: string): Key => ({ section: 'G', name, configuration, clients: 1, round });
  const file = 'benchmark.txt';
  const terminalFile = 'terminal-benchmark.txt';
  let fallbackLogReady = false;
  Object.assign(process.env, env);
  try {
    await Promise.all([...Object.values(dirs), ...Object.values(controllerDirs)].map((path) => mkdir(path, { recursive: true })));
    await Bun.write(logPath, '');
    fallbackLogReady = true;
    await Bun.write(join(dirs.project, file), 'x'.repeat(remoteBytes));
    await Bun.write(join(dirs.project, terminalFile), 'x'.repeat(terminalBytes));
    const controller = await backend.start({ repoRoot: context.repoRoot, ...controllerDirs, environment }, 'primary-and-bulk');
    try {
      if (controller.pid === null || backend.executorId === 'local') throw new Error('Remote controller or worker not launched');
      const [workerPid, ...otherWorkers] = backend.executionProcessIds;
      let controllerRoot = controller.pid;
      if (build.build.label === 'front door') {
        const stat = await Bun.file(`/proc/${controllerRoot}/stat`).text();
        controllerRoot = Number(stat.slice(stat.lastIndexOf(')') + 2).split(' ')[1]);
      }
      if (workerPid === undefined || otherWorkers.length || !Number.isSafeInteger(controllerRoot)
        || controllerRoot <= 1 || controllerRoot === workerPid) throw new Error('Expected distinct controller and worker process roots');
      const roots = [controllerRoot, workerPid];
      const client = await GarconTestClient.connect(controller.baseUrl, { authToken: controller.authToken, executorId: backend.executorId });
      const logs = () => [...controller.logs, ...backend.logs].join('\n');
      try {
        const executorId = backend.executorId;
        const query = new URLSearchParams({ executorId, projectPath: dirs.project, path: file });
        await sample(context, key('Bulk lane file read, 2 MiB'), roots, logs, 24, async () => {
          const response = await client.fetch(`/api/v1/files/text?${query}`, { headers: { 'Accept-Encoding': 'identity' } });
          if (!response.ok) throw new Error(`Remote file read failed: HTTP ${response.status}`);
          const reply = await response.json() as ReadTextResponse;
          if (reply.content.length !== remoteBytes || reply.content.at(-1) !== 'x') throw new Error('Truncated remote file');
          return { bytes: remoteBytes };
        });
        const terminalKey = key('Sustained remote PTY output, 1 MiB per transfer');
        try {
          const inventory = await client.get<TerminalListResponse>(`/api/v1/terminals?executorId=${executorId}`);
          const { terminal } = await client.post<TerminalCreateResponse>('/api/v1/terminals', {
            executorId, expectedTerminalRuntimeId: inventory.terminalRuntimeId, requestId: crypto.randomUUID(),
            requestedInitialWorkingDirectory: dirs.project,
          });
          const terminalId = terminal.terminalId;
          const attachmentId = crypto.randomUUID();
          client.sendTerminal({ type: 'terminal-attach', terminalId, attachmentId, attachmentEpoch: inventory.attachmentEpoch,
            clientId: 'benchmark-browser', intent: 'restore', afterSequence: 0 });
          await client.waitForEvent(terminalEvent('terminal-attached', attachmentId), 'remote terminal attached');
          const send = (data: string) => client.sendTerminal({ type: 'terminal-input', terminalId, attachmentId, data });
          const output = terminalEvent('terminal-output', attachmentId);
          const terminalError = terminalEvent('terminal-error', attachmentId);
          const at = client.markEvents();
          let readyTail = '';
          send("stty -echo; PS1=; PS2=; printf '\\102ENCH_READY'\r");
          await client.waitForEvent((event): event is Extract<TerminalStreamServerMessage, { type: 'terminal-output' }> =>
            output(event) && (readyTail = (readyTail + event.data).slice(-'BENCH_READY'.length)) === 'BENCH_READY',
          'remote terminal ready', { afterIndex: at });
          await sample(context, terminalKey, roots, logs, 16, async () => {
            const afterIndex = client.markEvents();
            const marker = 'BENCH_DONE';
            let tail = '';
            let count = 0;
            let lastSequence: number | undefined;
            const started = performance.now();
            send(`cat ${terminalFile}; printf '\\102ENCH_DONE'\r`);
            const terminalReply = await client.waitForEvent((event): event is Extract<TerminalStreamServerMessage, { type: 'terminal-output' | 'terminal-error' }> => {
              if (terminalError(event)) return true;
              if (!output(event)) return false;
              if (event.sequence !== lastSequence) {
                count += event.data.length;
                tail = (tail + event.data).slice(-marker.length);
                lastSequence = event.sequence;
              }
              return tail === marker;
            }, 'remote terminal payload and marker', { afterIndex, timeoutMs: 20_000 });
            if (terminalReply.type === 'terminal-error') throw new Error(`${terminalReply.code}: ${terminalReply.message}`);
            if (count !== terminalBytes + marker.length) throw new Error(`Remote terminal delivered ${count - marker.length} bytes`);
            return { latencyMs: performance.now() - started, bytes: terminalBytes };
          });
        } catch (error) { omit(context, terminalKey, error); }
      } finally { await client.close(); }
    } finally { await controller.stop(); }
  } finally {
    try { await backend.stop(); }
    finally {
      try {
        if (build.mode === 'native' && fallbackLogReady) await verifyNoFallback(logPath);
      } finally {
        try { await rm(root, { recursive: true, force: true }); }
        finally {
          for (const [key, value] of Object.entries(previous)) {
            if (value === undefined) delete process.env[key];
            else process.env[key] = value;
          }
        }
      }
    }
  }
}

async function measureFixture(context: Context, build: Build, key: Key, run: (pending: Context) => Promise<void>): Promise<void> {
  // The fixture owns its samples until teardown has verified its fallback log.
  const pending: WorkloadData = { samples: [], omissions: [] };
  try {
    await run({ ...context, data: pending });
    if (build.mode === 'native') {
      for (const sample of pending.samples) sample.nativeFallbackVerified = true;
    }
    context.data.samples.push(...pending.samples);
    context.data.omissions.push(...pending.omissions);
  } catch (error) {
    if (error instanceof FallbackProofError) throw error;
    omit(context, key, error);
  }
  await context.record();
}

export async function measureWorkloads(context: Context, scope: 'all' | 'remote' = 'all'): Promise<void> {
  for (let round = 1; round <= context.repetitions; round++) {
    for (let offset = 0; offset < context.builds.length; offset++) {
      const build = context.builds[(round - 1 + offset) % context.builds.length]!;
      if (scope === 'all') {
        for (const [section, name, run] of [['D', 'Turns', turnWorkloads], ['E', 'Long chat and fan-out', longWorkloads]] as const) {
          await measureFixture(context, build, { section, name, configuration: build.name, clients: 1, round },
            (pending) => run(pending, build, round));
        }
      }
      const workers = round % 2 ? ['original', 'rust'] as const : ['rust', 'original'] as const;
      for (const worker of workers) {
        await measureFixture(context, build, { section: 'G', name: 'Remote fixture', configuration: remoteConfiguration(build, worker), clients: 1, round },
          (pending) => remoteWorkloads(pending, build, worker, round));
      }
    }
  }
}

const quantile = (values: number[], p: number) => values.toSorted((a, b) => a - b)[Math.max(0, Math.ceil(values.length * p) - 1)]!;
const median = (values: number[]) => quantile(values, 0.5);
const format = (value: number, digits = 2) => value.toLocaleString('en-US', { maximumFractionDigits: digits, minimumFractionDigits: digits });
const headings = {
  B: 'B. Settings and Search', C: 'C. WebSocket Fan-out', D: 'D. Provider-free Turns',
  E: 'E. Long-chat Operations', G: 'G. Remote Executor, Controller Dials',
};

function groups(samples: Sample[]): Sample[][] {
  const grouped = new Map<string, Sample[]>();
  for (const sample of samples) {
    const key = JSON.stringify([sample.section, sample.name, sample.clients, sample.configuration]);
    const runs = grouped.get(key) ?? [];
    runs.push(sample);
    grouped.set(key, runs);
  }
  return [...grouped.values()];
}

export function renderWorkloads(data: WorkloadData, repetitions: number): string[] {
  const lines = ['', '## Stateful Workloads', '',
    '- The Bun benchmark driver uses the integration-test HTTP/WebSocket client for stateful operations. It warms each workload with one concurrent round, then drives a fixed number of successful operations; JSON parsing and socket receipt are included in client latency. Wall time for throughput includes validation.',
    '- The long-operation fixture uses a Direct chat rebuilt from 10,000 synthetic native rows. Reload, fork and export use that source; append and fan-out then grow it. Search waits for the index and a known hit before sampling.',
    '- Fan-out has one writer and measures from the ledger timestamp assigned before append (millisecond resolution) to the last subscribed client observing the row. It includes the append and does not start at commit. Turn latency is from POST dispatch to receipt of the correlated terminal; a turn counts only if both POST and terminal succeeded.',
    '- The remote controller and worker share the host and connect over loopback. CPU and resident memory include both process trees. File reads use identity encoding and wait for bulk readiness. The terminal workload issues 16 consecutive 1 MiB transfers, each gated on receipt of the complete preceding transfer. The unpaced 2 MiB pilot detached under native terminal backpressure and is not a comparable timing.',
  ];
  const complete = groups(data.samples).filter((runs) => runs.length === repetitions);
  const peer = (sample: Sample, stack: string) => `${stack}${sample.configuration.match(/ \+ .* worker$/)?.[0] ?? ''}`;
  const comparable = complete.filter(([run]) => ['Bun original', 'Rust native'].every((stack) => complete.some(([other]) =>
    other?.section === run!.section && other.name === run!.name && other.clients === run!.clients && other.configuration === peer(run!, stack))));
  const table = (section: Key['section']) => {
    lines.push('', `## ${headings[section]}`, '',
      '| Scenario | Clients | Configuration | Ops/run | Ops/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |',
      '| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |');
    for (const runs of comparable.filter(([run]) => run!.section === section)) {
      const { name, clients, configuration } = runs[0]!;
      const stat = (compute: (sample: Sample) => number) => format(median(runs.map(compute)));
      lines.push(`| ${name} | ${clients} | ${configuration} | ${runs[0]!.operationMs.length} | ${stat((r) => r.operationMs.length * 1000 / r.elapsedMs)} | ${stat((r) => r.bytes / r.elapsedMs / 1000)} | ${stat((r) => median(r.operationMs))} | ${stat((r) => quantile(r.operationMs, 0.99))} | ${stat((r) => r.cpuMicros / r.operationMs.length)} | ${stat((r) => r.rssMiB)} |`);
    }
  };
  for (const section of ['B', 'C', 'D'] as const) table(section);
  const streaming = comparable.filter(([run]) => run?.providerChunks);
  lines.push('', '### Streaming Throughput', '',
    '| Configuration | Model chunks/s | Durable assistant rows/s | Broadcast assistant rows/s | CPU/assistant row (us) |',
    '| --- | ---: | ---: | ---: | ---: |');
  for (const runs of streaming) {
    const stat = (compute: (sample: Sample) => number) => format(median(runs.map(compute)));
    lines.push(`| ${runs[0]!.configuration} | ${stat((r) => r.providerChunks * 1000 / r.elapsedMs)} | ${stat((r) => r.providerRows * 1000 / r.elapsedMs)} | ${stat((r) => r.broadcastRows * 1000 / r.elapsedMs)} | ${stat((r) => r.cpuMicros / r.providerRows)} |`);
  }
  lines.push('', 'The streaming workload sends 3,000 model text deltas per turn and checks the coalesced assistant row in the socket and ledger. The after-turn RSS snapshot is from the end of this streaming workload, not the 32-chat Direct short-turn workload. A p99 over fewer than 100 operations is the sample maximum.');
  table('E');
  lines.push('', '## F. Long-chat Responsiveness', '',
    'One separate browser socket probes at roughly 100 Hz while each measured workload runs; the CPU samples include this traffic. The table uses the median of run p99s and the largest observed round trip, not a pooled percentile.', '',
    '| Scenario | Configuration | Median p99 (ms) | Maximum (ms) | Pings across runs | Stall lines |',
    '| --- | --- | ---: | ---: | ---: | ---: |');
  for (const runs of comparable.filter(([run]) => run!.section === 'E')) {
    const { name, configuration } = runs[0]!;
    const probes = runs.filter((r) => r.probeMs.length);
    if (!probes.length) continue;
    lines.push(`| ${name} | ${configuration} | ${format(median(probes.map((r) => quantile(r.probeMs, 0.99))))} | ${format(Math.max(...probes.flatMap((r) => r.probeMs)))} | ${probes.reduce((sum, run) => sum + run.probeMs.length, 0)} | ${runs.reduce((sum, run) => sum + run.stalls.length, 0)} |`);
  }
  const stalls = [...new Set(data.samples.flatMap((r) => r.stalls))];
  for (const line of stalls) lines.push(`- Stall: \`${line.trim().replaceAll('`', "'")}\``);
  table('G');
  for (const omission of new Map(data.omissions.map((entry) => [`${entry.name}/${entry.clients}/${entry.configuration}`, entry])).values()) {
    lines.push(`- Omitted ${omission.name} (${omission.clients} clients), ${omission.configuration}: ${omission.error.replace(/\s+/g, ' ').slice(0, 240)}`);
  }
  return lines;
}

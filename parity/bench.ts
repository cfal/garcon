#!/usr/bin/env bun
// Compares the shipped (dist profile) server build with the original. See docs/rust/BENCHMARKS.md.
//
// Focused runs: `--only '<row name>[@<clients>]'` (repeatable, exact row names as published) measures
// only the selected rows and must name its own `--output`; `--native '<name>=<dist directory>'`
// (repeatable) compares several native builds, the first also supplying the load generator and the
// Rust worker paired with the original; `--max-load <n>` waits before each stack's start until the
// 1-minute load average is below n.

import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { mkdir, writeFile } from 'node:fs/promises';
import { availableParallelism, cpus, hostname, release } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { AssistantMessage } from '../common/chat-types.js';
import { parseChatId } from '../common/chat-id.js';
import { webSocketProtocolsForAuth } from '../common/ws-auth.js';
import { pumpLines } from '../integration-tests/support/garcon-process.js';
import { transcriptViewId } from '../legacy/server/controller/ledger/contracts.js';
import { TranscriptLedgerStore } from '../legacy/server/controller/ledger/store.js';
import { CURRENT_WORKSPACE_VERSION } from '../legacy/server/controller/migrations/index.js';
import { BENCHMARK_RAW_VERSION, readPreviousBenchmark } from './src/benchmark-core.js';
import { parseRowSelection, type BenchmarkRow } from './src/benchmark-selection.js';
import { measureWorkloads, renderWorkloads, workloadRows, type WorkloadData } from './src/benchmark-workloads.js';
import { originalBuild, startServer, type ParityDirectories, type ServerBuild, type StartedServer } from './src/environment.js';

const repoRoot = resolve(import.meta.dir, '..');
const defaultBinaryDir = join(resolve(repoRoot, process.env.CARGO_TARGET_DIR ?? 'target'), 'dist');
const defaultOutput = 'docs/rust/BENCHMARKS.md';
const webBuildDir = join(repoRoot, 'web/build');
const benchmarkChat = parseChatId('1000000000000001');
const benchmarkView = transcriptViewId('55555555-5555-4555-8555-555555555555');
const at = '2026-01-03T12:00:00.000Z';
const longRows = 10_000;

interface Configuration {
  name: string;
  build: ServerBuild;
  controller: 'original' | 'rust';
  binaryDir: string;
}

type Profile = 'empty' | 'small' | 'large';
interface Scenario {
  name: string;
  profile: Profile;
  mode: 'http' | 'ws';
  path: string;
  clients: number;
  headers?: Record<string, string>;
  verify?(response: Response): Promise<void>;
}

interface LoadResult {
  requests: number;
  requestsPerSecond: number;
  megabytesPerSecond: number;
  p50Micros: number;
  p99Micros: number;
  maxMicros: number;
  errors: number;
}
interface Measurement extends LoadResult {
  cpuMicrosPerRequest: number;
  rssMiB: number;
  observedCpuWindowMs: number;
}
interface Sample extends Measurement {
  name: string;
  configuration: string;
  clients: number;
  round: number;
}
interface ProcessSample {
  configuration: string;
  round: number;
  startupMs: number;
  startupCpuMicros: number;
  shutdownMs: number;
  idleCpuMicros: number;
  idleWindowMs: number;
  idleRssMiB: number;
  afterHttpRssMiB: number;
}
type ShutdownSample = Pick<ProcessSample, 'configuration' | 'round' | 'shutdownMs'>;

function commandOutput(command: string[], cwd = repoRoot): string {
  const result = Bun.spawnSync(command, { cwd });
  if (result.exitCode !== 0) throw new Error(`${command.join(' ')}: ${result.stderr.toString()}`);
  return result.stdout.toString().trim();
}

const ticksPerSecond = Number(commandOutput(['getconf', 'CLK_TCK']));
if (!Number.isFinite(ticksPerSecond) || ticksPerSecond <= 0) throw new Error('Invalid Linux CLK_TCK');

interface ProcessStats {
  cpuMicros: number;
  rssMiB: number;
  pids: number[];
}

// Reaped descendants contribute through cutime/cstime; live descendants through their own /proc records.
function processTree(...roots: number[]): ProcessStats {
  const byParent = new Map<number, number[]>();
  const stats = new Map<number, number>();
  for (const entry of readdirSync('/proc')) {
    if (!/^\d+$/.test(entry)) continue;
    try {
      const stat = readFileSync(`/proc/${entry}/stat`, 'utf8');
      const fields = stat.slice(stat.lastIndexOf(')') + 2).split(' ');
      const pid = Number(entry);
      const parent = Number(fields[1]);
      const children = byParent.get(parent) ?? [];
      children.push(pid);
      byParent.set(parent, children);
      const ticks = fields.slice(11, 15).reduce((sum, field) => sum + Number(field), 0);
      stats.set(pid, ticks);
    } catch { /* A process exited while /proc was being sampled. */ }
  }
  const pids = new Set<number>();
  const pending = [...roots];
  let cpuMicros = 0;
  let rssMiB = 0;
  while (pending.length > 0) {
    const pid = pending.pop()!;
    if (pids.has(pid)) continue;
    const own = stats.get(pid);
    if (own === undefined) continue;
    pids.add(pid);
    cpuMicros += own * (1_000_000 / ticksPerSecond);
    try {
      const status = readFileSync(`/proc/${pid}/status`, 'utf8');
      rssMiB += Number(/VmRSS:\s+(\d+) kB/.exec(status)?.[1] ?? 0) / 1024;
    } catch { /* The CPU snapshot can outlive a process. */ }
    pending.push(...(byParent.get(pid) ?? []));
  }
  return { cpuMicros, rssMiB, pids: [...pids] };
}

function assets(): { large: string; largeBytes: number; small: string; smallBytes: number } {
  const files: Array<{ path: string; size: number }> = [];
  const walk = (directory: string) => {
    for (const entry of readdirSync(directory, { withFileTypes: true })) {
      const path = join(directory, entry.name);
      if (entry.isDirectory()) walk(path);
      else files.push({ path, size: statSync(path).size });
    }
  };
  walk(join(webBuildDir, '_app/immutable'));
  const scripts = files.filter((file) => file.path.endsWith('.js')).sort((a, b) => b.size - a.size);
  const styles = files.filter((file) => file.path.endsWith('.css') && file.size >= 4096 && file.size <= 32768)
    .sort((a, b) => a.size - b.size);
  if (!scripts[0] || !styles[0]) throw new Error('web/build has no matching immutable assets; run bun run build');
  return {
    large: `/${relative(webBuildDir, scripts[0].path)}`, largeBytes: scripts[0].size,
    small: `/${relative(webBuildDir, styles[0].path)}`, smallBytes: styles[0].size,
  };
}

function scenarios(asset: ReturnType<typeof assets>): Scenario[] {
  const plan: Scenario[] = [];
  for (const clients of [1, 16]) {
    for (const size of ['large', 'small'] as const) {
      for (const encoding of ['gzip', 'identity']) {
        plan.push({ name: `${size} asset, ${encoding}`, profile: 'empty', mode: 'http', path: asset[size], clients,
          headers: { 'Accept-Encoding': encoding },
          async verify(response) {
            const served = response.headers.get('content-encoding') ?? 'identity';
            if (served !== encoding) throw new Error(`requested ${encoding}, served ${served}`);
            if ((await response.arrayBuffer()).byteLength !== asset[`${size}Bytes`]) throw new Error('unexpected asset length');
          } });
      }
    }
    plan.push({ name: 'auth status', profile: 'empty', mode: 'http', path: '/api/v1/auth/status', clients });
    for (const [profile, size] of [['empty', 0], ['small', 10], ['large', 1000]] as const) {
      plan.push({ name: `chat list, ${size} chats`, profile, mode: 'http', path: '/api/v1/chats', clients,
        headers: { 'Accept-Encoding': 'gzip' },
        async verify(response) {
          const page = await response.json() as { total: number; sessions: unknown[] };
          if (page.total !== size || page.sessions.length !== size) throw new Error(`expected ${size} chats, got ${page.total}`);
        } });
    }
    for (const [name, before] of [['newest', undefined], ['deep', 1001]] as const) {
      const query = new URLSearchParams({ chatId: benchmarkChat, limit: '100' });
      if (before) {
        query.set('beforeOrdinal', String(before));
        query.set('transcriptViewId', benchmarkView);
      }
      plan.push({ name: `transcript page, ${name}`, profile: 'small', mode: 'http', path: `/api/v1/chats/messages?${query}`, clients,
        async verify(response) {
          const page = await response.json() as { transcriptViewId: string; lastOrdinal: number; messages: { ordinal: number }[] };
          const last = (before ?? longRows + 1) - 1;
          if (page.transcriptViewId !== benchmarkView || page.lastOrdinal !== longRows || page.messages.length !== 100
            || page.messages.some(({ ordinal }, i) => ordinal !== last - 99 + i)) throw new Error(`unexpected ${name} transcript page`);
        } });
    }
  }
  for (const clients of [1, 16, 64]) plan.push({ name: 'WebSocket ping', profile: 'empty', mode: 'ws', path: '/ws', clients });
  return plan;
}

async function prepareWorkspace(dirs: ParityDirectories, profile: Profile): Promise<void> {
  if (profile === 'empty') return;
  const sessions = Object.fromEntries(Array.from({ length: profile === 'small' ? 10 : 1000 }, (_, index) => [
    (BigInt(benchmarkChat) + BigInt(index)).toString(),
    { agentId: 'direct-openai-compatible', agentOwnershipEpoch: `benchmark-${index}`, agentSettingsById: {},
      projectPath: dirs.projectDir, carryOverSegments: [], nativeSeedReceipt: null, carryOverMigrationQuarantine: null,
      parentChatId: null, lineage: null },
  ]));
  await Promise.all([
    writeFile(join(dirs.workspaceDir, 'chats.json'), JSON.stringify({ version: 6, sessions }), { mode: 0o600 }),
    writeFile(join(dirs.workspaceDir, 'workspace-version.json'), JSON.stringify({ version: CURRENT_WORKSPACE_VERSION }), { mode: 0o600 }),
    writeFile(join(dirs.workspaceDir, 'api-provider-assignments.json'), '{"version":1,"revision":0,"assignments":{}}', { mode: 0o600 }),
  ]);
  if (profile === 'large') return;
  const store = new TranscriptLedgerStore(join(dirs.workspaceDir, 'transcript-ledgers'), { now: () => at });
  try {
    store.initializeCurrentView(benchmarkChat, { viewId: benchmarkView, contentStartOrdinal: 1 });
    store.append(benchmarkChat, benchmarkView, Array.from({ length: longRows }, (_, index) => ({
      kind: 'provider-row', at,
      message: new AssistantMessage(at, `Synthetic reply ${index + 1}. ${'Fixed benchmark content. '.repeat(6)}`),
    })));
  } finally {
    store.close();
  }
}

async function measure(server: StartedServer, scenario: Scenario, seconds: number, warmup: number): Promise<Measurement> {
  const headers = { Authorization: `Bearer ${server.token}`, ...scenario.headers };
  const ws = scenario.mode === 'ws';
  const target = `${ws ? server.baseUrl.replace(/^http/, 'ws') : server.baseUrl}${scenario.path}`;
  if (!ws) {
    const response = await fetch(target, { headers, signal: AbortSignal.timeout(10_000) });
    if (!response.ok) throw new Error(`HTTP ${response.status}: ${await response.text()}`);
    if (scenario.verify) await scenario.verify(response);
    else await response.arrayBuffer();
  }
  const args = ws ? webSocketProtocolsForAuth(server.token).flatMap((protocol) => ['--protocol', protocol])
    : Object.entries(headers).flatMap(([key, value]) => ['--header', `${key}: ${value}`]);
  const child = Bun.spawn([benchBinary, scenario.mode, target, ...args, '--concurrency', String(scenario.clients),
    '--seconds', String(seconds), '--warmup', String(warmup)], { stdout: 'pipe', stderr: 'pipe' });
  let before: ProcessStats | undefined;
  let after: ProcessStats | undefined;
  let startedAt = 0;
  let endedAt = 0;
  let diagnostics = '';
  const watching = pumpLines(child.stderr, 'stderr', (text) => { diagnostics += text; }, (line) => {
    if (line === '[stderr] sample-start') {
      startedAt = performance.now();
      before = processTree(server.pid);
    } else if (line === '[stderr] sample-end') {
      endedAt = performance.now();
      after = processTree(server.pid);
    }
  });
  const watchdog = setTimeout(() => child.kill('SIGKILL'), (seconds + warmup + 15) * 1000);
  try {
    const [out, code] = await Promise.all([new Response(child.stdout).text(), child.exited, watching]);
    if (code !== 0 || !before || !after || !before.pids.length || !after.pids.length) {
      throw new Error(`load process failed (${code}): ${diagnostics}`);
    }
    const result = JSON.parse(out) as LoadResult;
    if (!result.requests || result.errors) throw new Error(`incomplete load sample: ${out.trim()}`);
    const observedCpuWindowMs = endedAt - startedAt;
    if (Math.abs(observedCpuWindowMs / 1000 - seconds) > 0.1 * seconds) throw new Error('CPU sampling window drifted');
    const cpuMicros = after.cpuMicros - before.cpuMicros;
    if (cpuMicros < 0) throw new Error('CPU counters decreased');
    return { ...result, cpuMicrosPerRequest: cpuMicros / result.requests, rssMiB: after.rssMiB, observedCpuWindowMs };
  } finally {
    clearTimeout(watchdog);
  }
}

const { values } = parseArgs({ args: Bun.argv.slice(2), options: {
  repetitions: { type: 'string', default: '3' }, seconds: { type: 'string', default: '5' },
  warmup: { type: 'string', default: '2' }, output: { type: 'string' },
  raw: { type: 'string', default: 'target/bench/raw.json' }, base: { type: 'string' },
  'idle-seconds': { type: 'string', default: '60' },
  phase: { type: 'string', default: 'all' }, previous: { type: 'string' },
  only: { type: 'string', multiple: true }, native: { type: 'string', multiple: true }, 'max-load': { type: 'string' },
} });
const repetitions = Number(values.repetitions);
const seconds = Number(values.seconds);
const warmup = Number(values.warmup);
const idleSeconds = Number(values['idle-seconds']);
const maxLoad = values['max-load'] === undefined ? undefined : Number(values['max-load']);
const phase = values.phase;
if (phase !== 'core' && phase !== 'workloads' && phase !== 'all' && phase !== 'recheck') {
  throw new Error('Expected --phase core, workloads, all or recheck');
}
if (phase === 'recheck' && !values.previous) throw new Error('--phase recheck requires the prior full run via --previous');
if (!Number.isSafeInteger(repetitions) || repetitions < 1 || !Number.isFinite(seconds) || seconds <= 0
  || !Number.isFinite(warmup) || warmup < 0 || !Number.isFinite(idleSeconds) || idleSeconds <= 0) throw new Error('Invalid sample duration or count');
if (maxLoad !== undefined && !(maxLoad > 0)) throw new Error('--max-load must be a positive load average');
const natives = (values.native?.length ? values.native : [`Rust native=${defaultBinaryDir}`]).map((entry) => {
  const separator = entry.indexOf('=');
  if (separator <= 0 || separator === entry.length - 1) throw new Error(`Expected --native <name>=<dist directory>, got ${entry}`);
  return { name: entry.slice(0, separator), binaryDir: resolve(repoRoot, entry.slice(separator + 1)) };
});
const nativeNames = natives.map(({ name }) => name);
if (new Set(nativeNames).size !== natives.length || nativeNames.includes('Bun original')) {
  throw new Error('Native build names must be distinct and differ from Bun original');
}
const primaryBinaryDir = natives[0]!.binaryDir;
const benchBinary = join(primaryBinaryDir, 'garcon-bench');
const serverBinary = join(primaryBinaryDir, 'garcon-server');
const builds: Configuration[] = [
  { name: 'Bun original', build: originalBuild(), controller: 'original', binaryDir: primaryBinaryDir },
  ...natives.map(({ name, binaryDir }): Configuration => ({ name, controller: 'rust', binaryDir,
    build: { label: name, command: [join(binaryDir, 'garcon-server')] } })),
];
for (const required of [benchBinary, join(webBuildDir, 'index.html'),
  ...natives.flatMap(({ binaryDir }) => [join(binaryDir, 'garcon-server'), join(binaryDir, 'garcon-executor')])]) {
  if (!existsSync(required)) throw new Error(`Missing ${required}; run bun run build and cargo build --locked --profile dist`);
}
const asset = assets();
const plan = scenarios(asset);
const coreRows = [...new Set(plan.map(({ name }) => name))].map((name): BenchmarkRow =>
  ({ name, clients: plan.filter((entry) => entry.name === name).map(({ clients }) => clients) }));
const selection = parseRowSelection(values.only, [...coreRows, ...Object.values(workloadRows)]);
const output = values.output ?? defaultOutput;
if (selection.filtered && resolve(repoRoot, output) === resolve(repoRoot, defaultOutput)) {
  throw new Error(`A filtered run would replace the full record in ${defaultOutput}; pass --output`);
}
const metadata = { machine: hostname(), cpu: cpus()[0]?.model ?? 'unknown', cores: availableParallelism(),
  kernel: release(), bun: Bun.version, rustc: commandOutput(['rustc', '--version'], repoRoot),
  commit: values.base ?? commandOutput(['git', 'rev-parse', 'HEAD']), repetitions, seconds, warmup, idleSeconds,
  ...(selection.filtered ? { only: selection.entries } : {}),
  ...(values.native?.length ? { natives: natives.map(({ name, binaryDir }) => `${name}=${binaryDir}`) } : {}) };
const selectedPlan = plan.filter((scenario) => selection.selects(scenario.name, scenario.clients));
const load: Sample[] = [];
const processes: ProcessSample[] = [];
const shutdownRechecks: ShutdownSample[] = [];
const omissions: { name: string; configuration: string; clients: number; round: number; error: string }[] = [];
const sizes = Object.fromEntries([process.execPath, serverBinary, join(primaryBinaryDir, 'garcon-executor'), join(primaryBinaryDir, 'garcon-cli')]
  .filter(existsSync).map((path) => [path.split('/').at(-1)!, statSync(path).size]));
const bunDependencies = Number(commandOutput(['du', '--apparent-size', '--block-size=1', '--summarize', 'node_modules']).split(/\s+/)[0]);
const webBytes = Number(commandOutput(['du', '--apparent-size', '--block-size=1', '--summarize', webBuildDir]).split(/\s+/)[0]);
const workloads: WorkloadData = { samples: [], omissions: [] };
const startLoads: { phase: 'core' | 'workloads'; round: number; configuration: string; load1: number }[] = [];
const data = { version: BENCHMARK_RAW_VERSION, metadata, asset, sizes, bunDependencies, webBytes, processes, shutdownRechecks, load, omissions, workloads, startLoads };

const loadAverage = () => Number(readFileSync('/proc/loadavg', 'utf8').split(' ', 1)[0]);

// Records the host's 1-minute load at each stack's start; with --max-load, first waits for it to fall below the bound.
async function startConfiguration(phase: 'core' | 'workloads', round: number, configuration: string): Promise<void> {
  let waitedSince: number | undefined;
  while (maxLoad !== undefined && loadAverage() >= maxLoad) {
    if (waitedSince === undefined || performance.now() - waitedSince >= 60_000) {
      console.log(`waiting for load ${loadAverage()} to fall below ${maxLoad} before ${configuration}, round ${round}`);
      waitedSince = performance.now();
    }
    await Bun.sleep(5_000);
  }
  startLoads.push({ phase, round, configuration, load1: loadAverage() });
}
if (values.previous) {
  if (phase !== 'workloads' && phase !== 'recheck') throw new Error('--previous requires --phase workloads or recheck');
  const previous = await readPreviousBenchmark<typeof data>(resolve(repoRoot, values.previous), metadata);
  processes.push(...previous.processes);
  load.push(...previous.load);
  omissions.push(...previous.omissions);
  if (phase === 'recheck') {
    workloads.samples.push(...previous.workloads.samples.filter(({ section }) => section !== 'G'));
    workloads.omissions.push(...previous.workloads.omissions.filter(({ section }) => section !== 'G'));
  }
}
const rawPath = resolve(repoRoot, values.raw!);
await mkdir(dirname(rawPath), { recursive: true });
const save = () => Bun.write(rawPath, `${JSON.stringify(data, null, 2)}\n`);
await save();

for (let round = 0; (phase === 'all' || phase === 'core') && round < repetitions; round++) {
  for (let offset = 0; offset < builds.length; offset++) {
    const configuration = builds[(round + offset) % builds.length]!;
    const profiles = (['empty', 'small', 'large'] as const).filter((profile) =>
      selectedPlan.some((scenario) => scenario.profile === profile));
    if (profiles.length) await startConfiguration('core', round + 1, configuration.name);
    for (const profile of profiles) {
      // A filtered run measures named rows only, so it skips the idle window and the process samples.
      const measureProcess = profile === 'empty' && !selection.filtered;
      let startupCpuMicros = 0;
      const server = await startServer(repoRoot, configuration.build, { webBuildDir,
        prepare: (dirs) => prepareWorkspace(dirs, profile),
        onReady: (pid) => { startupCpuMicros = processTree(pid).cpuMicros; },
      });
      try {
        await Bun.sleep(5_000);
        const idleAt = performance.now();
        const idleBefore = processTree(server.pid);
        if (measureProcess) await Bun.sleep(idleSeconds * 1000);
        const idleAfter = processTree(server.pid);
        const idleWindowMs = performance.now() - idleAt;
        let afterHttpRssMiB = idleAfter.rssMiB;
        const pendingLoad: Sample[] = [];
        const pendingOmissions: typeof omissions = [];
        for (const scenario of selectedPlan.filter((entry) => entry.profile === profile)) {
          const key = { name: scenario.name, configuration: configuration.name, clients: scenario.clients, round: round + 1 };
          try {
            const result = await measure(server, scenario, seconds, warmup);
            pendingLoad.push({ ...key, ...result });
            if (scenario.mode === 'http') afterHttpRssMiB = result.rssMiB;
            console.log(`${key.round} ${key.configuration} / ${key.name} (${key.clients}): ${Math.round(result.requestsPerSecond)} ops/s, p99 ${result.p99Micros} us`);
          } catch (error) {
            const detail = error instanceof Error ? error.message : String(error);
            pendingOmissions.push({ ...key, error: detail });
            console.error(`${key.round} ${key.configuration} / ${key.name} (${key.clients}): ${detail}`);
          }
        }
        const stoppedAt = performance.now();
        if (!await server.shutdown()) throw new Error(`${configuration.name} did not shut down gracefully`);
        const shutdownMs = performance.now() - stoppedAt;
        load.push(...pendingLoad);
        omissions.push(...pendingOmissions);
        if (measureProcess) processes.push({ configuration: configuration.name, round: round + 1,
          startupMs: server.startupMs, startupCpuMicros, shutdownMs,
          idleCpuMicros: idleAfter.cpuMicros - idleBefore.cpuMicros, idleWindowMs, idleRssMiB: idleAfter.rssMiB, afterHttpRssMiB });
        await save();
      } finally {
        await server.stop();
      }
    }
  }
}

if (phase === 'recheck') {
  for (let round = 0; round < repetitions; round++) {
    for (let offset = 0; offset < builds.length; offset++) {
      const configuration = builds[(round + offset) % builds.length]!;
      const server = await startServer(repoRoot, configuration.build, { webBuildDir });
      let shutdownMs: number;
      try {
        await Bun.sleep(5_000);
        const stoppedAt = performance.now();
        if (!await server.shutdown()) throw new Error(`${configuration.name} did not shut down gracefully`);
        shutdownMs = performance.now() - stoppedAt;
      } finally {
        await server.dispose();
      }
      shutdownRechecks.push({ configuration: configuration.name, round: round + 1, shutdownMs });
      await save();
    }
  }
}

if (phase !== 'core') await measureWorkloads({ repoRoot, webBuildDir, builds, repetitions, selection,
  processTree, record: save, data: workloads,
  beforeConfiguration: (round, configuration) => startConfiguration('workloads', round, configuration) },
phase === 'recheck' ? 'remote' : 'all');

function quantile(values: number[], q: number): number {
  return values.toSorted((a, b) => a - b)[Math.max(0, Math.ceil(values.length * q) - 1)]!;
}

const median = (values: number[]) => quantile(values, 0.5);
const fmt = (value: number, digits = 0) => value.toLocaleString('en-US', { maximumFractionDigits: digits, minimumFractionDigits: digits });
const ms = (us: number) => fmt(us / 1000, us < 1000 ? 3 : 2);
const lines = ['# Benchmarks', '', 'Bun original and release Rust native at the same source revision.', '',
  '## Method', '',
  `- \`${metadata.commit}\`: ${metadata.machine}, ${metadata.cpu}, ${metadata.cores} available cores, Linux ${metadata.kernel}, Bun ${metadata.bun}, ${metadata.rustc}.`,
  `- One server configuration runs at a time, in rotating order, with isolated directories, authentication enabled, and the production web build. HTTP and ping windows are ${seconds} s after ${warmup} s warm-up, with ${repetitions} repetitions.`,
  '- Clients share the host CPUs with the server. HTTP uses one persistent connection per client and drains the body. WebSocket clients send the next ping only after its matching application pong.',
  '- CPU is user plus system time of the server process tree (including children reaped by their parents); sampled at the measurement boundaries in kernel ticks. RSS sums resident bytes across the tree and can count shared pages more than once.',
  `- Assets: ${fmt(asset.largeBytes / 1024, 1)} KiB largest JS and ${fmt(asset.smallBytes / 1024, 1)} KiB CSS. Paging selects 100 rows at the tail and at ordinals 901 through 1,000 of an identical 10,000-row ledger.`,
  ...(selection.filtered ? [`- Selected rows only: ${selection.entries.join('; ')}. The idle window and process samples are skipped.`] : []),
  `- 1-minute load average at each stack's start${maxLoad === undefined ? '' : ` (each start waited for a load below ${maxLoad})`}: ${
    startLoads.map((entry) => `${entry.phase} round ${entry.round} ${entry.configuration} ${fmt(entry.load1, 2)}`).join('; ') || 'none'}.`,
  '## A. Process', '',
  '| Configuration | Ready p50 / p99 (ms) | Ready/s | Ready CPU (ms) | Post-load shutdown p50 / p99 (ms) | Shutdown/s | Idle CPU (ms / window) | Idle RSS (MiB) | RSS after HTTP (MiB) |',
  '| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |'];
for (const configuration of builds) {
  const runs = processes.filter((sample) => sample.configuration === configuration.name);
  if (!runs.length) continue;
  const startup = runs.map((sample) => sample.startupMs);
  const shutdown = runs.map((sample) => sample.shutdownMs);
  lines.push(`| ${configuration.name} | ${fmt(median(startup), 1)} / ${fmt(quantile(startup, 0.99), 1)} | ${fmt(1000 / median(startup), 1)} | ${ms(median(runs.map((s) => s.startupCpuMicros)))} | ${fmt(median(shutdown), 1)} / ${fmt(quantile(shutdown, 0.99), 1)} | ${fmt(1000 / median(shutdown), 1)} | ${ms(median(runs.map((s) => s.idleCpuMicros)))} / ${idleSeconds} s | ${fmt(median(runs.map((s) => s.idleRssMiB)), 1)} | ${fmt(median(runs.map((s) => s.afterHttpRssMiB)), 1)} |`);
}
if (shutdownRechecks.length) {
  lines.push('', `Shutdown-only recheck: ${repetitions} fresh authenticated processes per stack, settled for 5 s without HTTP/ping load. The post-load wall times above are unchanged. Shutdown CPU is not reported: the pre-stop tick counters and final exit accounting are not comparable.`,
    '', '| Configuration | Shutdown-only p50 / p99 (ms) |', '| --- | ---: |');
  for (const { name } of builds) {
    const runs = shutdownRechecks.filter((sample) => sample.configuration === name).map((sample) => sample.shutdownMs);
    if (runs.length === repetitions) lines.push(`| ${name} | ${fmt(median(runs), 1)} / ${fmt(quantile(runs, 0.99), 1)} |`);
  }
}
if (phase !== 'core') {
  lines.push('', '| Configuration | After streaming turns (MiB) | Peak during turns (MiB) | After ledger append (MiB) | Peak during long-chat ops (MiB) |',
    '| --- | ---: | ---: | ---: | ---: |');
  for (const { name } of builds) {
    const memory = (section: 'D' | 'E', endpoint: string) => {
      const samples = workloads.samples.filter((sample) => sample.configuration === name && sample.section === section);
      const endpoints = samples.filter((sample) => sample.name === endpoint);
      if (endpoints.length !== repetitions) return 'not measured | not measured';
      return `${fmt(median(endpoints.map((s) => s.rssMiB)), 1)} | ${fmt(Math.max(...samples.map((s) => s.peakRssMiB ?? s.rssMiB)), 1)}`;
    };
    lines.push(`| ${name} | ${memory('D', 'Direct streaming turn')} | ${memory('E', 'Append one ledger row')} |`);
  }
  lines.push('', 'After-load RSS is the median at the end of the named workload. Peak is the maximum sampled sum across the turn or long-chat phase (25 ms polls plus endpoints); shorter spikes may be missed. These probes ran during the workloads for all stacks.');
}
lines.push('', 'Startup runs start fresh processes without dropping the host page cache. Login is outside startup timing. Ready/s and shutdown/s are reciprocal latencies, not concurrent process launch rates. With three samples, process p99 is the largest observed value, not a tail estimate.',
  '', '| Executable (unstripped unless the build profile strips it) | MiB |', '| --- | ---: |');
for (const [name, bytes] of Object.entries(sizes)) lines.push(`| ${name} | ${fmt(bytes / 2 ** 20, 2)} |`);
lines.push('', `The measured checkout's Bun dependency install is ${fmt(bunDependencies / 2 ** 20, 2)} MiB apparent size (root node_modules, including development and web dependencies). This is not a minimal server-only install. Both stacks used the same ${fmt(webBytes / 2 ** 20, 2)} MiB web build.`);

for (const mode of ['http', 'ws'] as const) {
  lines.push('', mode === 'http' ? '## B. HTTP' : '## C. WebSocket Ping', '',
    '| Scenario | Clients | Configuration | Requests/s | MB/s | p50 (ms) | p99 (ms) | CPU/op (us) | RSS (MiB) |',
    '| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: |');
  for (const scenario of plan.filter((entry) => entry.mode === mode)) {
    const matching = load.filter((sample) => sample.name === scenario.name && sample.clients === scenario.clients);
    if (builds.some(({ name }) => matching.filter((sample) => sample.configuration === name).length !== repetitions)) continue;
    const originalRate = median(matching.filter((sample) => sample.configuration === builds[0]!.name).map((s) => s.requestsPerSecond));
    for (const configuration of builds) {
      const runs = matching.filter((sample) => sample.configuration === configuration.name);
      if (runs.length !== repetitions) continue;
      const stat = (key: keyof Measurement) => median(runs.map((sample) => sample[key]));
      const rate = stat('requestsPerSecond');
      const change = configuration === builds[0] ? '' : ` (${rate >= originalRate ? '+' : ''}${fmt(100 * (rate / originalRate - 1))}%)`;
      lines.push(`| ${scenario.name} | ${scenario.clients} | ${configuration.name} | ${fmt(rate)}${change} | ${fmt(stat('megabytesPerSecond'), 1)} | ${ms(stat('p50Micros'))} | ${ms(stat('p99Micros'))} | ${fmt(stat('cpuMicrosPerRequest'), 1)} | ${fmt(stat('rssMiB'), 1)} |`);
    }
  }
}
if (phase !== 'core') lines.push(...renderWorkloads(workloads, repetitions, builds.map(({ name }) => name)));
if (omissions.length) lines.push('', '## Incomplete Core Workloads', '');
for (const omission of new Map(omissions.map((entry) => [`${entry.name}/${entry.clients}/${entry.configuration}`, entry])).values()) {
  lines.push(`- Omitted ${omission.name} (${omission.clients} clients): ${omission.configuration}: ${omission.error.replace(/\s+/g, ' ').slice(0, 240)}`);
}
await Bun.write(resolve(repoRoot, output), `${lines.join('\n')}\n`);
console.log(`wrote ${output} and ${values.raw}`);

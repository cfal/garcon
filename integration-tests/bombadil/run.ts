import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { basename, join, resolve } from 'node:path';
import { chromium } from 'playwright';
import { BoundedLog } from '../support/bounded-log.js';
import { isolatedEnvironment } from '../support/garcon-process.js';
import { withTimeout } from '../support/deferred.js';
import { OwnedBrowserProcesses } from './processes.js';
import { readTrace, requireCoverage, type TraceSummary } from './trace.js';
import type { ViewportSize } from './campaign-catalog.js';

export const BOMBADIL_VERSION = '0.7.10';
export const BOMBADIL_REVISION = '832faf4d953e2c56d1d901aca1bb2c3c3170221d';
const ROOT = resolve(import.meta.dir, '../..');
const VIEWPORT = { width: 1440, height: 900 };
const STARTUP_MARKER = 'bombadil::runner] starting test';
const DEFAULT_STARTUP_SECONDS = 30;
let interruptedSignal: NodeJS.Signals | null = null;

export function assertBombadilNotInterrupted(): void {
  if (interruptedSignal) throw new Error(`Bombadil lane interrupted by ${interruptedSignal}; refusing another campaign`);
}

export function bombadilArtifactRoot(): string {
  return process.env.BOMBADIL_ARTIFACT_DIR || resolve(ROOT, 'integration-tests/artifacts/bombadil');
}

export class BombadilRunError extends Error {
  constructor(message: string, readonly summary?: TraceSummary) {
    super(message);
    this.name = 'BombadilRunError';
  }
}

export interface RunOptions {
  origin: string;
  specification: string;
  privateDirectory: string;
  artifacts: string;
  seconds: number;
  startupSeconds?: number;
  viewport?: ViewportSize;
  instrument?: boolean;
  signal?: AbortSignal;
  deadlineMs?: number;
  redact?: string[];
  reproduce?: string;
  sources?: string[];
}

async function executableVersion(binary: string, env: Record<string, string>): Promise<string> {
  const child = Bun.spawn([binary, '--version'], { env, stdout: 'pipe', stderr: 'ignore' });
  try {
    const [version, code] = await withTimeout(Promise.all([new Response(child.stdout).text(), child.exited]),
      5_000, () => 'Executable version check timed out');
    if (code !== 0) throw new Error(`Executable version check exited ${code}`);
    return version.trim();
  } finally {
    if (child.exitCode === null) {
      child.kill('SIGKILL');
      await child.exited;
    }
  }
}

async function fileHash(path: string): Promise<string> {
  return new Bun.CryptoHasher('sha256').update(await readFile(path)).digest('hex');
}

export async function runBombadil(options: RunOptions): Promise<TraceSummary> {
  assertBombadilNotInterrupted();
  const startedAt = new Date().toISOString();
  if (process.platform !== 'linux') throw new Error('The Bombadil lane requires Linux process ownership checks');
  const binary = resolve(ROOT, `integration-tests/node_modules/@antithesishq/bombadil/binaries/bombadil-linux-${process.arch}`);
  const chrome = chromium.executablePath();
  const owned = new OwnedBrowserProcesses();
  const env = isolatedEnvironment(join(options.privateDirectory, 'home'), {
    ...owned.environment, CHROME: chrome, RUST_LOG: 'info', XDG_CACHE_HOME: join(options.privateDirectory, 'cache'),
  });
  if (Buffer.byteLength(env.TMPDIR) > 60) throw new Error('Chromium requires a shorter TMPDIR path');
  await mkdir(env.TMPDIR, { recursive: true });
  await mkdir(options.artifacts, { recursive: true });
  const bombadilVersion = await executableVersion(binary, env);
  if (bombadilVersion !== `bombadil ${BOMBADIL_VERSION}`) throw new Error(`Unexpected Bombadil version: ${bombadilVersion}`);
  const chromeVersion = await executableVersion(chrome, env);
  const startupSeconds = options.startupSeconds ?? DEFAULT_STARTUP_SECONDS;
  if (!Number.isFinite(startupSeconds) || startupSeconds <= 0) throw new Error('Startup allowance must be positive');
  if (!Number.isFinite(options.seconds) || options.seconds <= 0) throw new Error('Observation budget must be positive');
  const command = [binary, 'browser', 'test', '--headless'];
  if (options.reproduce) {
    command.push('--reproduce', resolve(options.reproduce));
  } else {
    command.push('--exit-on-violation');
  }
  const viewport = options.viewport ?? VIEWPORT;
  command.push(
    '--width', String(viewport.width), '--height', String(viewport.height),
    `--instrument-javascript=${options.instrument ? 'files,inline' : ''}`,
    '--output-path', join(options.artifacts, 'trace'),
  );
  if (process.env.BOMBADIL_NO_SANDBOX === '1') command.push('--no-sandbox');
  command.push(options.origin, options.specification);
  const logs = new BoundedLog<string>(1_000);
  let actionFailure = false;
  let canceled = false;
  let startupExpired = false;
  let stopFailed = false;
  let settled = false;
  let forcedCleanup = 0;
  let exitCode: number | null = null;
  let summary: TraceSummary | undefined;
  let failure: unknown;
  const spawnedAt = performance.now();
  let observationStartedAt: number | undefined;
  let observationEndedAt: number | undefined;
  let stoppedByObservation = false;
  const secrets = [...(options.redact ?? []), options.privateDirectory].filter(value => value.length > 0);
  const redact = (text: string) => secrets.reduce((result, value) => result.replaceAll(value, '[REDACTED]'), text);
  const child = Bun.spawn(command, { cwd: join(ROOT, 'integration-tests'), env, stdin: 'ignore', stdout: 'pipe', stderr: 'pipe' });
  let startupTimer: ReturnType<typeof setTimeout> | undefined;
  let observationTimer: ReturnType<typeof setTimeout> | undefined;
  let cancelEscalation: ReturnType<typeof setTimeout> | undefined;
  let observationEscalation: ReturnType<typeof setTimeout> | undefined;
  let startupEscalation: ReturnType<typeof setTimeout> | undefined;
  const stopChild = (onEscalate: () => void) => {
    child.kill('SIGINT');
    return setTimeout(() => {
      onEscalate();
      child.kill('SIGKILL');
    }, 5_000);
  };
  const cancel = () => {
    if (canceled) return;
    canceled = true;
    if (startupTimer) clearTimeout(startupTimer);
    if (observationTimer) clearTimeout(observationTimer);
    cancelEscalation = stopChild(() => {});
  };
  const stopAfterObservation = () => {
    if (canceled || settled || observationEndedAt !== undefined) return;
    stoppedByObservation = true;
    observationEndedAt = performance.now();
    observationEscalation = stopChild(() => { stopFailed = true; });
  };
  const expireStartup = () => {
    if (observationStartedAt !== undefined || settled || canceled) return;
    startupExpired = true;
    startupEscalation = stopChild(() => { stopFailed = true; });
  };
  const drain = async (stream: ReadableStream<Uint8Array>) => {
    const decoder = new TextDecoder();
    let tail = '';
    for await (const chunk of stream) {
      const text = decoder.decode(chunk, { stream: true });
      const combined = tail + text;
      if (combined.includes('failed to apply action')) actionFailure = true;
      if (!options.reproduce && observationStartedAt === undefined && combined.includes(STARTUP_MARKER)) {
        observationStartedAt = performance.now();
        if (startupTimer) clearTimeout(startupTimer);
        if (!settled && !canceled && !startupExpired) observationTimer = setTimeout(stopAfterObservation, options.seconds * 1_000);
      }
      tail = combined.slice(-8_192);
      logs.push(redact(text.slice(-8_192)));
    }
  };
  const outputDrained = Promise.all([drain(child.stdout), drain(child.stderr)]).catch(error => {
    failure = error;
  });
  const timer = setTimeout(cancel, options.deadlineMs ?? (startupSeconds + options.seconds + 20) * 1_000);
  if (!options.reproduce) startupTimer = setTimeout(expireStartup, startupSeconds * 1_000);
  const interrupted = (signal: NodeJS.Signals) => {
    interruptedSignal = signal;
    process.exitCode = 1;
    cancel();
  };
  const onInterrupt = () => interrupted('SIGINT');
  const onTerminate = () => interrupted('SIGTERM');
  process.on('SIGINT', onInterrupt);
  process.on('SIGTERM', onTerminate);
  options.signal?.addEventListener('abort', cancel, { once: true });
  if (options.signal?.aborted) cancel();
  try {
    exitCode = await child.exited;
  } finally {
    settled = true;
    if (observationStartedAt !== undefined && observationEndedAt === undefined) observationEndedAt = performance.now();
    for (const active of [startupTimer, observationTimer, timer, cancelEscalation, observationEscalation, startupEscalation]) {
      if (active) clearTimeout(active);
    }
    options.signal?.removeEventListener('abort', cancel);
    process.off('SIGINT', onInterrupt);
    process.off('SIGTERM', onTerminate);
    try {
      forcedCleanup = await owned.cleanup();
    } catch (error) {
      failure = error;
    }
    try {
      await withTimeout(outputDrained, 5_000, () => 'Bombadil output pipes did not close');
    } catch (error) {
      failure = error;
    }
  }
  try {
    if (failure) throw failure;
    if (canceled) throw new Error('Bombadil canceled or exceeded the outer deadline');
    if (startupExpired) throw new Error(`Bombadil exceeded the ${startupSeconds}s startup allowance`);
    if (stopFailed) throw new Error('Bombadil did not terminate after observation stop');
    summary = await readTrace(join(options.artifacts, 'trace/trace.jsonl'));
    if (exitCode !== 0) throw new Error(`Bombadil exited ${exitCode}`);
    if (!options.reproduce && !stoppedByObservation) throw new Error('Bombadil exited before the observation budget completed');
    if (forcedCleanup) throw new Error(`Bombadil leaked ${forcedCleanup} owned processes`);
    if (actionFailure) throw new Error('Bombadil failed to apply action');
    requireCoverage(summary);
  } catch (error) {
    failure = error;
  }
  if (!summary) {
    try {
      summary = await readTrace(join(options.artifacts, 'trace/trace.jsonl'));
    } catch {
      summary = undefined;
    }
  }
  const revision = Bun.spawn(['git', 'rev-parse', 'HEAD'], { cwd: ROOT, stdout: 'pipe', stderr: 'ignore' });
  const garconRevision = (await new Response(revision.stdout).text()).trim();
  await revision.exited;
  const manifest = {
    bombadilVersion: BOMBADIL_VERSION, bombadilRevision: BOMBADIL_REVISION, garconRevision,
    binaryHash: await fileHash(binary),
    startedAt, finishedAt: new Date().toISOString(),
    specificationHash: await fileHash(options.specification),
    specificationSources: Object.fromEntries(await Promise.all((options.sources ?? []).map(async path =>
      [basename(path), await fileHash(path)]))),
    chrome, chromeVersion, seconds: options.seconds, startupSeconds,
    startupMs: observationStartedAt === undefined ? null : Math.round(observationStartedAt - spawnedAt),
    observationMs: observationStartedAt === undefined ? null
      : Math.round((observationEndedAt ?? performance.now()) - observationStartedAt),
    instrument: options.instrument ?? false,
    viewport: [viewport.width, viewport.height],
    reproduce: options.reproduce ?? null,
    noSandbox: process.env.BOMBADIL_NO_SANDBOX === '1', exitCode, canceled, forcedCleanup, actionFailure,
    summary: summary && { ...summary, observations: summary.observations.slice(-1) },
    failure: failure === undefined || failure === null ? failure : redact(failure instanceof Error ? failure.message : String(failure)),
  };
  await writeFile(join(options.artifacts, 'run.json'), JSON.stringify(manifest, null, 2));
  await writeFile(join(options.artifacts, 'output.log'), redact(logs.values().join('')));
  if (failure) throw new BombadilRunError(redact(`${manifest.failure ?? 'Bombadil run failed'}\nBombadil artifacts: ${options.artifacts}`), summary);
  return summary!;
}

import { once } from 'node:events';
import { existsSync, readFileSync, watch } from 'node:fs';
import { appendFile, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { isRecord } from '../../contract/json.js';
import { BoundedLog } from './bounded-log.js';
import { withTimeout } from './deferred.js';
import { isolatedEnvironment, pumpLines } from './garcon-process.js';
import type { IntegrationDirectories, IntegrationFixtureOptions } from './integration-fixture.js';
import { superviseProbePipeline } from './supervised-probe-pipeline.js';

const probePath = fileURLToPath(import.meta.url);

export type FxProbeMarker =
  | 'steer-written'
  | 'steer-echo'
  | 'steer-absorbed'
  | 'steer-dropped'
  | 'steer-queued'
  | 'original-reply'
  | 'release-steer'
  | 'fork-command';

interface FxProbeBehavior {
  dieAfterSteer?: boolean;
  lateSteer?: boolean;
  queueProbe?: boolean;
}

function fxProbeBinaryPath(home: string): string {
  return join(home, 'fx-probe');
}

async function writeFxProbe(home: string): Promise<void> {
  await writeFile(fxProbeBinaryPath(home), [
    '#!/bin/sh',
    'if [ "$1" != acp ]; then exec "$SCRIPTED_FX_PROBE_BUN" "$SCRIPTED_FX_PROBE" cli "$@"; fi',
    'exec "$SCRIPTED_FX_PROBE_BUN" "$SCRIPTED_FX_PROBE" supervise "$@"',
    '',
  ].join('\n'), { mode: 0o700 });
}

export function fxProbeFixtureOptions(
  options: IntegrationFixtureOptions,
  binary: string,
  behavior: FxProbeBehavior = {},
): IntegrationFixtureOptions {
  return {
    ...options,
    serverEnvironment: {
      ...options.serverEnvironment,
      SCRIPTED_FX_REAL: binary,
      SCRIPTED_FX_PROBE: probePath,
      SCRIPTED_FX_PROBE_BUN: process.execPath,
      ...(behavior.dieAfterSteer ? { SCRIPTED_FX_DIE_AFTER_STEER: '1' } : {}),
      ...(behavior.lateSteer ? { SCRIPTED_FX_LATE_STEER: '1' } : {}),
      ...(behavior.queueProbe ? { SCRIPTED_FX_QUEUE_PROBE: '1' } : {}),
    },
    resolveServerEnvironment: (directories: IntegrationDirectories) => ({
      ...options.resolveServerEnvironment?.(directories),
      GARCON_FX_BINARY: fxProbeBinaryPath(directories.home),
    }),
    async prepareWorkspace(directories) {
      await options.prepareWorkspace?.(directories);
      await writeFxProbe(directories.home);
    },
    extraDiagnostics: (directories) => ({
      ...options.extraDiagnostics?.(directories),
      fxPromptTerminals: readFxPromptTerminalsSync(directories.home),
    }),
  };
}

export async function waitForFxProbeMarker(
  home: string,
  marker: FxProbeMarker,
  timeoutMs = 30_000,
): Promise<void> {
  const path = join(home, marker);
  const ready = Promise.withResolvers<void>();
  const watcher = watch(home, () => {
    if (existsSync(path)) ready.resolve();
  });
  watcher.on('error', ready.reject);
  try {
    if (existsSync(path)) return;
    await withTimeout(ready.promise, timeoutMs, () => `fx probe did not observe ${marker}`);
  } finally {
    watcher.close();
  }
}

async function forward(line: string): Promise<void> {
  if (!process.stdout.write(`${line}\n`)) await once(process.stdout, 'drain');
}

function frame(value: string): Record<string, unknown> | null {
  try {
    const parsed: unknown = JSON.parse(value);
    return isRecord(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

function steeringPromptId(value: Record<string, unknown> | null): string | number | null {
  if (value?.method !== 'session/prompt' || !isRecord(value.params)) return null;
  const meta = value.params._meta;
  if (!isRecord(meta) || !isRecord(meta.fx) || meta.fx.steer !== true) return null;
  return typeof value.id === 'string' || typeof value.id === 'number' ? value.id : null;
}

function steeringEchoId(value: Record<string, unknown> | null): string | number | null {
  if (value?.method !== 'session/update' || !isRecord(value.params) || !isRecord(value.params.update)) {
    return null;
  }
  const meta = value.params.update._meta;
  if (!isRecord(meta) || !isRecord(meta.fx) || !isRecord(meta.fx.steering)) return null;
  const id = meta.fx.steering.requestId;
  return typeof id === 'string' || typeof id === 'number' ? id : null;
}

function steeringDisposition(value: Record<string, unknown> | null) {
  if (!isRecord(value?.result) || !isRecord(value.result._meta)) return null;
  const meta = value.result._meta;
  if (!isRecord(meta.fx) || (meta.fx.steering !== 'absorbed' && meta.fx.steering !== 'dropped')) return null;
  if (typeof value.id !== 'string' && typeof value.id !== 'number') return null;
  return { id: value.id, outcome: meta.fx.steering };
}

function isTurnTerminal(value: Record<string, unknown> | null): boolean {
  return isRecord(value?.result) && typeof value.result.stopReason === 'string';
}

async function matchingSteeringId(home: string, id: string | number): Promise<boolean> {
  const written = await readFile(join(home, 'steer-written'), 'utf8').catch(() => '');
  return written.trim() === String(id);
}

const QUEUE_PROBE_ID = 'fx-probe-overlap';

function queueProbePrompt(value: Record<string, unknown> | null): string | null {
  if (!isRecord(value?.params) || typeof value.params.sessionId !== 'string') return null;
  return JSON.stringify({
    jsonrpc: '2.0',
    id: QUEUE_PROBE_ID,
    method: 'session/prompt',
    params: {
      sessionId: value.params.sessionId,
      prompt: [{ type: 'text', text: 'Synthetic queue admission probe' }],
    },
  });
}

function isQueueProbeRefusal(value: Record<string, unknown> | null): boolean {
  return value?.id === QUEUE_PROBE_ID && isRecord(value.error)
    && value.error.code === -32600 && value.error.message === 'Prompt already in progress';
}

export interface FxPromptTerminal {
  readonly id: string | number | null;
  readonly stopReason: string | null;
  readonly meta: unknown;
  readonly error: unknown;
}

function parseFxPromptTerminals(contents: string): FxPromptTerminal[] {
  return contents.split('\n').filter(line => line.trim()).map(line => JSON.parse(line) as FxPromptTerminal);
}

function readFxPromptTerminalsSync(home: string): FxPromptTerminal[] {
  try {
    return parseFxPromptTerminals(readFileSync(join(home, 'fx-prompt-terminals.jsonl'), 'utf8'));
  } catch {
    return [];
  }
}

export async function readFxPromptTerminals(home: string): Promise<FxPromptTerminal[]> {
  try {
    return parseFxPromptTerminals(await readFile(join(home, 'fx-prompt-terminals.jsonl'), 'utf8'));
  } catch {
    return [];
  }
}

async function relayInput(home: string, line: string): Promise<void> {
  const parsed = frame(line);
  const steering = steeringPromptId(parsed);
  if (steering === null) return forward(line);

  await writeFile(join(home, 'steer-written'), String(steering));
  if (process.env.SCRIPTED_FX_LATE_STEER === '1') {
    await waitForFxProbeMarker(home, 'release-steer');
  }
  if (process.env.SCRIPTED_FX_DIE_AFTER_STEER === '1') {
    await appendFile(join(home, 'steer-inputs.jsonl'), `${line}\n`);
  }
  await forward(line);
  if (process.env.SCRIPTED_FX_QUEUE_PROBE === '1') {
    const probe = queueProbePrompt(parsed);
    if (!probe) throw new Error('fx steering prompt had no native session ID.');
    await forward(probe);
  }
  if (process.env.SCRIPTED_FX_DIE_AFTER_STEER === '1') process.exit(87);
}

async function relayOutput(home: string, line: string): Promise<void> {
  const parsed = frame(line);
  if (parsed?.id === QUEUE_PROBE_ID) {
    if (isQueueProbeRefusal(parsed)) await writeFile(join(home, 'steer-queued'), '');
    return;
  }

  const echo = steeringEchoId(parsed);
  if (echo !== null && await matchingSteeringId(home, echo)) {
    await writeFile(join(home, 'steer-echo'), String(echo));
    if (process.env.SCRIPTED_FX_DIE_AFTER_STEER === '1') process.exit(88);
  }
  const terminal = isTurnTerminal(parsed);
  if (terminal || isRecord(parsed?.error)) {
    const result = isRecord(parsed?.result) ? parsed.result : null;
    const entry: FxPromptTerminal = {
      id: typeof parsed?.id === 'string' || typeof parsed?.id === 'number' ? parsed.id : null,
      stopReason: typeof result?.stopReason === 'string' ? result.stopReason : null,
      meta: result?._meta ?? null,
      error: parsed?.error ?? null,
    };
    await appendFile(join(home, 'fx-prompt-terminals.jsonl'), `${JSON.stringify(entry)}\n`);
  }
  const disposition = steeringDisposition(parsed);
  if (disposition && await matchingSteeringId(home, disposition.id)) {
    await writeFile(join(home, `steer-${disposition.outcome}`), String(disposition.id));
  }
  await forward(line);
  if (terminal && process.env.SCRIPTED_FX_LATE_STEER === '1') {
    await writeFile(join(home, 'original-reply'), '');
  }
}

async function relay(direction: 'input' | 'output'): Promise<void> {
  const home = process.env.HOME;
  if (!home) throw new Error('fx probe requires HOME.');
  const relayLine = direction === 'input' ? relayInput : relayOutput;
  for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
    await relayLine(home, line);
  }
}

async function runCli(args: string[]): Promise<number> {
  const home = process.env.HOME;
  const binary = process.env.SCRIPTED_FX_REAL;
  if (!home || !binary) throw new Error('fx probe requires HOME and SCRIPTED_FX_REAL.');
  if (args[0] === 'session' && args[1] === 'fork') {
    await writeFile(join(home, 'fork-command'), '');
  }
  const child = Bun.spawn([binary, ...args], {
    stdin: 'inherit', stdout: 'inherit', stderr: 'inherit', env: process.env,
  });
  return child.exited;
}

type Child = Bun.Subprocess<'pipe', 'pipe', 'pipe'>;

interface PendingRequest {
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
}

export class FxAcpRpcError extends Error {
  constructor(readonly code: number, message: string, readonly data?: unknown) {
    super(message);
    this.name = 'FxAcpRpcError';
  }
}

export class FxAcpOwner {
  readonly #pending = new Map<number, PendingRequest>();
  readonly #stderr = new BoundedLog<string>(20);
  readonly #child: Child;
  readonly #output: Promise<unknown>[];
  #nextId = 0;
  #closed = false;

  private constructor(binary: string, home: string, cwd: string, gatewayBaseUrl: string) {
    this.#child = Bun.spawn([binary, 'acp', '--ask'], {
      cwd,
      env: isolatedEnvironment(home, {
        FX_HOME: join(home, '.fx'),
        FX_AUTO_UPGRADE: '0',
        FX_DISABLE_KEYCHAIN: '1',
        FX_SOUND: '0',
        FX_GATEWAY_BASE_URL: gatewayBaseUrl,
      }),
      stdin: 'pipe', stdout: 'pipe', stderr: 'pipe',
    });
    this.#output = [
      pumpLines(this.#child.stdout, 'stdout', () => {}, line => this.#receive(line.slice('[stdout] '.length))),
      pumpLines(this.#child.stderr, 'stderr', () => {}, line => this.#stderr.push(line)),
      this.#child.exited.then(code => this.#fail(new Error(`fx ACP owner exited (${code}).`))),
    ].map(task => task.catch(error => this.#fail(error instanceof Error ? error : new Error(String(error)))));
  }

  static async start(input: {
    binary: string;
    home: string;
    cwd: string;
    gatewayBaseUrl: string;
  }): Promise<FxAcpOwner> {
    const owner = new FxAcpOwner(input.binary, input.home, input.cwd, input.gatewayBaseUrl);
    try {
      await owner.request('initialize', { protocolVersion: 1, clientCapabilities: {} });
      owner.#write({ method: 'initialized', params: {} });
      return owner;
    } catch (error) {
      await owner.close();
      throw error;
    }
  }

  get pid(): number {
    return this.#child.pid;
  }

  get exited(): boolean {
    return this.#child.exitCode !== null || this.#child.signalCode !== null;
  }

  load(sessionId: string, cwd: string): Promise<unknown> {
    return this.request('session/load', {
      sessionId, cwd, mcpServers: [], _meta: { fx: { historyPages: true } },
    });
  }

  async request<T = unknown>(method: string, params: unknown, timeoutMs = 30_000): Promise<T> {
    if (this.#closed) throw new Error('fx ACP owner is closed.');
    const id = ++this.#nextId;
    const pending = Promise.withResolvers<unknown>();
    this.#pending.set(id, pending);
    try {
      this.#write({ jsonrpc: '2.0', id, method, params });
      return await withTimeout(pending.promise, timeoutMs,
        () => `fx ${method} timed out: ${this.#stderr.values().join('\n')}`) as T;
    } finally {
      this.#pending.delete(id);
    }
  }

  #write(value: object): void {
    this.#child.stdin.write(`${JSON.stringify(value)}\n`);
    void this.#child.stdin.flush();
  }

  #receive(line: string): void {
    if (!line.trim()) return;
    const value = frame(line);
    if (!value) throw new Error('fx ACP owner received an invalid frame.');
    if (typeof value.method === 'string') {
      if (typeof value.id === 'number' || typeof value.id === 'string') {
        this.#write({ jsonrpc: '2.0', id: value.id, error: { code: -32601, message: 'Unexpected owner request' } });
      }
      return;
    }
    if (typeof value.id !== 'number') return;
    const pending = this.#pending.get(value.id);
    if (!pending) return;
    if ('result' in value) pending.resolve(value.result);
    else if (isRecord(value.error) && typeof value.error.code === 'number' && typeof value.error.message === 'string') {
      pending.reject(new FxAcpRpcError(value.error.code, value.error.message, value.error.data));
    } else pending.reject(new Error('fx ACP owner received an invalid reply.'));
  }

  #fail(error: Error): void {
    for (const pending of this.#pending.values()) pending.reject(error);
  }

  async close(): Promise<void> {
    this.#closed = true;
    if (!this.exited) {
      void this.#child.stdin.end();
      try {
        await withTimeout(this.#child.exited, 2_000, () => 'fx ACP owner did not stop');
      } catch {
        this.#child.kill('SIGKILL');
        await this.#child.exited;
      }
    }
    await Promise.all(this.#output);
  }
}

if (import.meta.main) {
  const [, , mode, ...args] = process.argv;
  if (mode === 'supervise') {
    const command = [process.execPath, probePath];
    process.exitCode = await superviseProbePipeline(
      [...command, 'input'], [process.env.SCRIPTED_FX_REAL!, ...args], [...command, 'output'],
    );
  } else if (mode === 'input' || mode === 'output') {
    await relay(mode);
  } else if (mode === 'cli') {
    process.exitCode = await runCli(args);
  } else {
    throw new Error(`Unknown fx probe mode: ${mode}`);
  }
}

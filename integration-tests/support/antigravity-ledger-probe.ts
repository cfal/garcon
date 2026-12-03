import { Database } from 'bun:sqlite';
import { once } from 'node:events';
import { appendFileSync, existsSync, readFileSync, readSync } from 'node:fs';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { withTimeout } from './deferred.js';
import type { IntegrationDirectories, IntegrationFixture, IntegrationFixtureOptions } from './integration-fixture.js';
import { completeJsonLines } from './json-lines.js';
import type { ScriptedAntigravityTestEnvironment } from './scripted-antigravity.js';

interface StoredRow {
  ordinal: number;
  kind: string;
  clientMessageId: string | null;
  payloadJson: string;
}

interface Observation {
  method: 'source-start' | 'initialize' | 'session/new' | 'session/resume' | 'session/prompt' | 'prompt-writing' | 'cancel-suppressed';
  source: string;
  texts: string[];
  rows: StoredRow[];
}

// One frame agy sent Garcon, with the ledger rows committed before Garcon received it.
export interface AcpFrame {
  kind: 'update' | 'reply';
  update?: string;
  stopReason?: string;
  rows: StoredRow[];
}

export function readScriptedLedgerRows(path: string): StoredRow[] {
  const db = new Database(path, { readonly: true });
  try {
    return db.query<StoredRow, []>(`
      SELECT r.ordinal, r.kind, r.client_message_id AS clientMessageId, r.payload_json AS payloadJson
      FROM transcript_rows AS r JOIN transcript_views AS v ON r.view_id = v.view_id
      WHERE v.status = 'current' ORDER BY r.ordinal
    `).all();
  } finally { db.close(); }
}

export function storedValue(row: StoredRow): Record<string, unknown> {
  return (JSON.parse(row.payloadJson) as { value: Record<string, unknown> }).value;
}

export function antigravityLedgerProbeOptions(
  environment: ScriptedAntigravityTestEnvironment,
): Pick<IntegrationFixtureOptions, 'serverEnvironment' | 'resolveServerEnvironment' | 'prepareWorkspace'> {
  return {
    serverEnvironment: {
      ...environment.serverEnvironment,
      SCRIPTED_AGY: environment.serverEnvironment.GARCON_ANTIGRAVITY_BINARY,
      SCRIPTED_LEDGER_BUN: process.execPath,
      SCRIPTED_LEDGER_PROBE: fileURLToPath(import.meta.url),
    },
    resolveServerEnvironment: ({ home }) => ({
      GARCON_ANTIGRAVITY_BINARY: join(home, 'observe-agy'),
    }),
    async prepareWorkspace(dirs) {
      await environment.prepareWorkspace(dirs);
      await writeAntigravityLedgerProbe(dirs.home);
    },
  };
}

export async function writeAntigravityLedgerProbe(home: string): Promise<string> {
  const path = join(home, 'observe-agy');
  await writeFile(path, [
    '#!/bin/sh',
    'if [ "$1" != acp ]; then exec "$SCRIPTED_AGY" "$@"; fi',
    'if [ -f "$PWD/agy-reject-start" ]; then',
    '  exec "$SCRIPTED_LEDGER_BUN" "$SCRIPTED_LEDGER_PROBE" reject-start',
    'fi',
    'exec "$SCRIPTED_LEDGER_BUN" "$SCRIPTED_LEDGER_PROBE" supervise "$@"',
    '',
  ].join('\n'), { mode: 0o700 });
  return path;
}

export function scriptedLedgerPath(fixture: IntegrationFixture, chatId: string): string {
  return join(fixture.dirs.workspace, 'transcript-ledgers', chatId, 'ledger.sqlite');
}

export async function watchAntigravityLedger(fixture: IntegrationFixture, chatId: string): Promise<string> {
  const path = scriptedLedgerPath(fixture, chatId);
  await writeFile(join(fixture.executionDirs.home, 'agy-ledger-address'), path);
  return path;
}

export async function antigravityObservations(
  fixture: { executionDirs: Pick<IntegrationDirectories, 'home'> },
): Promise<Observation[]> {
  const log = await readFile(join(fixture.executionDirs.home, 'agy-ledger-observations.jsonl'), 'utf8');
  return completeJsonLines<Observation>(log);
}

// Waits until the probe has recorded an observation of this kind.
export async function antigravityObservation(
  fixture: Parameters<typeof antigravityObservations>[0],
  method: Observation['method'],
  timeoutMs: number,
): Promise<Observation> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    // The probe creates the log with its first observation.
    const observations = await antigravityObservations(fixture).catch((error: unknown) => {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') return [];
      throw error;
    });
    const observation = observations.find(entry => entry.method === method);
    if (observation) return observation;
    if (Date.now() > deadline) throw new Error(`agy probe never recorded ${method}`);
    await Bun.sleep(20);
  }
}

export async function antigravityAcpFrames(
  fixture: Pick<IntegrationFixture, 'executionDirs'>,
): Promise<(AcpFrame & { source: string })[]> {
  const log = await readFile(join(fixture.executionDirs.home, 'agy-ledger-frames.jsonl'), 'utf8');
  return completeJsonLines<AcpFrame & { source: string }>(log);
}

// A prompt at least this wide is held while `agy-hold-prompt` exists, before the rest of it is written.
export const HELD_PROMPT_BYTES = 32_000;

function committedRows(address: string): StoredRow[] {
  // Reads committed rows on a separate SQLite connection before agy can observe the input.
  return existsSync(address) ? readScriptedLedgerRows(address) : [];
}

async function forward(line: string): Promise<void> {
  if (!process.stdout.write(`${line}\n`)) await once(process.stdout, 'drain');
}

async function relayInput(source: string): Promise<void> {
  const home = process.env.HOME!;
  const address = readFileSync(join(home, 'agy-ledger-address'), 'utf8');
  const observations = join(home, 'agy-ledger-observations.jsonl');
  const hold = join(home, 'agy-hold-prompt');
  const suppressCancel = join(home, 'agy-suppress-cancel');
  const chunk = Buffer.allocUnsafe(65_536);
  function record(method: Observation['method'], texts: string[] = []): void {
    const observation: Observation = { method, source, texts, rows: committedRows(address) };
    appendFileSync(observations, `${JSON.stringify(observation)}\n`);
  }
  let line = Buffer.alloc(0);
  // Reads one bounded chunk at a time, so a held prompt keeps Garcon's write of it pending.
  for (;;) {
    if (line.length >= HELD_PROMPT_BYTES && line.subarray(0, 200).includes('"session/prompt"') && existsSync(hold)) {
      record('prompt-writing');
      while (existsSync(hold)) await Bun.sleep(20);
    }
    const bytes = readSync(0, chunk, 0, chunk.length, null);
    if (bytes === 0) return;
    line = Buffer.concat([line, chunk.subarray(0, bytes)]);
    for (let end = line.indexOf(0x0a); end !== -1; end = line.indexOf(0x0a)) {
      const frame = line.subarray(0, end).toString('utf8');
      line = line.subarray(end + 1);
      if (!frame) continue;
      const { method, params } = JSON.parse(frame) as {
        method?: string;
        params?: { prompt?: { type: string; text?: string }[] };
      };
      if (method === 'initialize' || method === 'session/new' || method === 'session/resume' || method === 'session/prompt') {
        const texts = params?.prompt?.flatMap(part => part.type === 'text' && part.text ? [part.text] : []) ?? [];
        record(method, texts);
      }
      if (method === 'session/cancel' && existsSync(suppressCancel)) {
        // A delayed session-wide cancel can interrupt the successor after the old prompt settles.
        record('cancel-suppressed');
        continue;
      }
      await forward(frame);
    }
  }
}

async function observeOutput(source: string): Promise<void> {
  const home = process.env.HOME!;
  const address = readFileSync(join(home, 'agy-ledger-address'), 'utf8');
  const frames = join(home, 'agy-ledger-frames.jsonl');
  const heldTool = join(home, 'agy-held-tool-update');
  for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
    if (!line) continue;
    const { method, params, result } = JSON.parse(line) as {
      method?: string;
      params?: { update?: { sessionUpdate?: string; toolCallId?: string; status?: string } };
      result?: { stopReason?: string };
    };
    const update = params?.update;
    // A held completion is recorded with, and reaches Garcon after, the rows committed at its release.
    const held = existsSync(heldTool) ? readFileSync(heldTool, 'utf8').trim() : '';
    const isHeld = update?.sessionUpdate === 'tool_call_update' && update.status === 'completed' && update.toolCallId === held;
    while (isHeld && existsSync(heldTool)) await Bun.sleep(20);
    const frame: AcpFrame | null = method === 'session/update'
      ? { kind: 'update', update: update?.sessionUpdate, rows: committedRows(address) }
      : result?.stopReason
        ? { kind: 'reply', stopReason: result.stopReason, rows: committedRows(address) }
        : null;
    if (frame) appendFileSync(frames, `${JSON.stringify({ source, ...frame })}\n`);
    await forward(line);
  }
}

async function probe(source: string, mode: string | undefined): Promise<void> {
  if (mode === 'source-start') {
    const home = process.env.HOME!;
    const address = readFileSync(join(home, 'agy-ledger-address'), 'utf8');
    const observation: Observation = { method: mode, source, texts: [], rows: committedRows(address) };
    appendFileSync(join(home, 'agy-ledger-observations.jsonl'), `${JSON.stringify(observation)}\n`);
    return;
  }
  if (mode === 'output') await observeOutput(source);
  else await relayInput(source);
}

async function supervise(args: string[]): Promise<number> {
  const source = String(process.pid);
  const relay = [process.execPath, fileURLToPath(import.meta.url), source];
  const stopping = Promise.withResolvers<number>();
  const stop = () => stopping.resolve(0);
  const children: Bun.Subprocess[] = [];
  process.on('SIGTERM', stop);
  process.on('SIGINT', stop);
  try {
    await probe(source, 'source-start');
    const input = Bun.spawn(relay, { stdin: 'inherit', stdout: 'pipe', stderr: 'inherit' });
    children.push(input);
    const agent = Bun.spawn([process.env.SCRIPTED_AGY!, ...args], {
      stdin: input.stdout, stdout: 'pipe', stderr: 'inherit',
    });
    children.push(agent);
    const output = Bun.spawn([...relay, 'output'], {
      stdin: agent.stdout, stdout: 'inherit', stderr: 'inherit',
    });
    children.push(output);
    const completed = Promise.all([input.exited, agent.exited, output.exited]).then(([, , code]) => code);
    return await Promise.race([completed, stopping.promise]);
  } finally {
    const signal = (name: 'SIGTERM' | 'SIGKILL') => {
      for (const child of children) {
        if (child.exitCode === null && child.signalCode === null) child.kill(name);
      }
    };
    signal('SIGTERM');
    const exited = Promise.all(children.map(child => child.exited));
    try {
      await withTimeout(exited, 250, () => 'Ledger probe children did not exit after SIGTERM');
    } catch {
      signal('SIGKILL');
      await exited;
    } finally {
      process.off('SIGTERM', stop);
      process.off('SIGINT', stop);
    }
  }
}

async function rejectStart(): Promise<never> {
  const stdin = Bun.stdin.stream().getReader();
  const readFrame = async () => {
    for (;;) {
      const { done, value } = await stdin.read();
      if (done) return false;
      if (value.includes(0x0a)) return true;
    }
  };
  // Leaves initialize pending when stdout closes, without waiting indefinitely on a bad client.
  const defaultTimeoutMs = 30_000;
  const overrideMs = Number(process.env.SCRIPTED_LEDGER_REJECT_TIMEOUT_MS);
  const timeoutMs = overrideMs > 0 && overrideMs < defaultTimeoutMs ? overrideMs : defaultTimeoutMs;
  const deadline = new Promise<false>(resolve => setTimeout(() => resolve(false), timeoutMs));
  if (await Promise.race([readFrame(), deadline]).catch(() => false)) {
    appendFileSync(join(process.env.HOME!, 'agy-rejected-sources'), `${process.pid}\n`);
  }
  process.exit(42);
}

if (import.meta.main) {
  if (process.argv[2] === 'supervise') process.exitCode = await supervise(process.argv.slice(3));
  else if (process.argv[2] === 'reject-start') await rejectStart();
  else await probe(process.argv[2]!, process.argv[3]);
}

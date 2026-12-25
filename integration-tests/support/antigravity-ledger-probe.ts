import { once } from 'node:events';
import { appendFileSync, existsSync, readFileSync, readSync } from 'node:fs';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { IntegrationDirectories, IntegrationFixture, IntegrationFixtureOptions } from './integration-fixture.js';
import { completeJsonLines } from './json-lines.js';
import type { ScriptedAntigravityTestEnvironment } from './scripted-antigravity.js';
import { superviseProbePipeline } from './supervised-probe-pipeline.js';
import { readStoredProbeRows as readScriptedLedgerRows, transcriptLedgerPath,
  type StoredProbeRow } from './transcript-ledger-probe.js';

export { readScriptedLedgerRows };
export { storedProbeValue as storedValue } from './transcript-ledger-probe.js';

interface Observation {
  method: 'source-start' | 'initialize' | 'session/new' | 'session/resume' | 'session/load' | 'session/fork' | 'session/prompt' | 'session/cancel' | 'prompt-writing' | 'cancel-suppressed';
  source: string;
  texts: string[];
  rows: StoredProbeRow[];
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
  return transcriptLedgerPath(fixture.dirs.workspace, chatId);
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

export async function antigravityObservation(
  fixture: Parameters<typeof antigravityObservations>[0],
  method: Observation['method'],
  timeoutMs: number,
  promptText?: string,
): Promise<Observation> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const observations = await antigravityObservations(fixture).catch((error: unknown) => {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') return [];
      throw error;
    });
    const observation = observations.find(entry => entry.method === method
      && (promptText === undefined || entry.texts.some(text => text.includes(promptText))));
    if (observation) return observation;
    if (Date.now() > deadline) throw new Error(`agy probe never recorded ${method}`);
    await Bun.sleep(20);
  }
}

export const HELD_PROMPT_BYTES = 32_000;

function committedRows(address: string): StoredProbeRow[] {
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
  const recordCancel = join(home, 'agy-record-cancel');
  const chunk = Buffer.allocUnsafe(65_536);
  function record(method: Observation['method'], texts: string[] = [], rows = committedRows(address)): void {
    const observation: Observation = { method, source, texts, rows };
    appendFileSync(observations, `${JSON.stringify(observation)}\n`);
  }
  let line = Buffer.alloc(0);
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
      if (method === 'initialize' || method === 'session/new' || method === 'session/resume'
        || method === 'session/load' || method === 'session/fork' || method === 'session/prompt') {
        const texts = params?.prompt?.flatMap(part => part.type === 'text' && part.text ? [part.text] : []) ?? [];
        const rows = committedRows(address);
        await forward(frame);
        record(method, texts, rows);
      } else if (method === 'session/cancel') {
        if (existsSync(suppressCancel)) {
          record('cancel-suppressed');
        } else {
          await forward(frame);
          if (existsSync(recordCancel)) record('session/cancel');
        }
      } else {
        await forward(frame);
      }
    }
  }
}

async function supervise(args: string[]): Promise<number> {
  const source = String(process.pid);
  const home = process.env.HOME!;
  const address = readFileSync(join(home, 'agy-ledger-address'), 'utf8');
  const observation: Observation = { method: 'source-start', source, texts: [], rows: committedRows(address) };
  appendFileSync(join(home, 'agy-ledger-observations.jsonl'), `${JSON.stringify(observation)}\n`);
  const relay = [process.execPath, fileURLToPath(import.meta.url), source];
  return superviseProbePipeline(relay, [process.env.SCRIPTED_AGY!, ...args], ['cat']);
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
  else await relayInput(process.argv[2]!);
}

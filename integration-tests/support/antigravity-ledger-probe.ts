import { Database } from 'bun:sqlite';
import { once } from 'node:events';
import { appendFileSync, existsSync, readFileSync } from 'node:fs';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import type { IntegrationFixture, IntegrationFixtureOptions } from './integration-fixture.js';
import type { ScriptedAntigravityTestEnvironment } from './scripted-antigravity.js';

interface StoredRow {
  ordinal: number;
  kind: string;
  clientMessageId: string | null;
  payloadJson: string;
}

interface Observation {
  method: 'source-start' | 'initialize' | 'session/new' | 'session/resume' | 'session/prompt';
  source: string;
  texts: string[];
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
      await writeFile(join(dirs.home, 'observe-agy'), [
        '#!/bin/sh',
        'if [ "$1" != acp ]; then exec "$SCRIPTED_AGY" "$@"; fi',
        'if [ -f "$PWD/agy-reject-start" ]; then',
        '  printf "%s\\n" "$$" >> "$HOME/agy-rejected-sources"',
        '  exit 42',
        'fi',
        '"$SCRIPTED_LEDGER_BUN" "$SCRIPTED_LEDGER_PROBE" "$$" source-start || exit "$?"',
        '"$SCRIPTED_LEDGER_BUN" "$SCRIPTED_LEDGER_PROBE" "$$" | "$SCRIPTED_AGY" "$@"',
        '',
      ].join('\n'), { mode: 0o700 });
    },
  };
}

export function scriptedLedgerPath(fixture: IntegrationFixture, chatId: string): string {
  return join(fixture.dirs.workspace, 'transcript-ledgers', chatId, 'ledger.sqlite');
}

export async function watchAntigravityLedger(fixture: IntegrationFixture, chatId: string): Promise<string> {
  const path = scriptedLedgerPath(fixture, chatId);
  await writeFile(join(fixture.executionDirs.home, 'agy-ledger-address'), path);
  return path;
}

export async function antigravityObservations(fixture: IntegrationFixture): Promise<Observation[]> {
  const log = await readFile(join(fixture.executionDirs.home, 'agy-ledger-observations.jsonl'), 'utf8');
  return log.trim().split('\n').map(line => JSON.parse(line) as Observation);
}

async function probe(source: string, mode: string | undefined): Promise<void> {
  const home = process.env.HOME!;
  const address = readFileSync(join(home, 'agy-ledger-address'), 'utf8');
  const observations = join(home, 'agy-ledger-observations.jsonl');
  function record(method: Observation['method'], texts: string[] = []): void {
    // Reads committed rows on a separate SQLite connection before agy can observe the input.
    const observation: Observation = { method, source, texts, rows: readScriptedLedgerRows(address) };
    appendFileSync(observations, `${JSON.stringify(observation)}\n`);
  }
  if (mode === 'source-start') {
    record(mode);
    return;
  }
  for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
    const frame = line ? JSON.parse(line) as {
      method?: string;
      params?: { prompt?: { type: string; text?: string }[] };
    } : {};
    const method = frame.method;
    if (method === 'initialize' || method === 'session/new' || method === 'session/resume' || method === 'session/prompt') {
      const texts = frame.params?.prompt?.flatMap(part => part.type === 'text' && part.text ? [part.text] : []) ?? [];
      record(method, texts);
    }
    if (method === 'session/cancel') {
      const barrier = join(home, 'agy-hold-cancel');
      while (existsSync(barrier)) await Bun.sleep(20);
    }
    if (!process.stdout.write(`${line}\n`)) await once(process.stdout, 'drain');
  }
}

if (import.meta.main) await probe(process.argv[2]!, process.argv[3]);

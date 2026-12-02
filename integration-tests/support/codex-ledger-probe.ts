import { Database } from 'bun:sqlite';
import { appendFileSync, existsSync, readFileSync, unlinkSync } from 'node:fs';
import { join } from 'node:path';
import { createInterface } from 'node:readline';

export interface CodexStoredRow {
  ordinal: number;
  kind: string;
  clientMessageId: string | null;
  payloadJson: string;
}

export interface CodexLedgerObservation {
  method: string;
  pid: number;
  threadId: string | null;
  rows: CodexStoredRow[];
}

export function codexLedgerPath(workspace: string, chatId: string): string {
  return join(workspace, 'transcript-ledgers', chatId, 'ledger.sqlite');
}

export function codexRowValue(row: CodexStoredRow): Record<string, unknown> {
  return (JSON.parse(row.payloadJson) as { value: Record<string, unknown> }).value;
}

export function readCodexLedger(path: string): CodexStoredRow[] {
  const db = new Database(path, { readonly: true });
  try {
    return db.query<CodexStoredRow, []>(`
      SELECT r.ordinal, r.kind, r.client_message_id AS clientMessageId, r.payload_json AS payloadJson
      FROM transcript_rows r JOIN transcript_views v ON r.view_id = v.view_id
      WHERE v.status = 'current' ORDER BY r.ordinal
    `).all();
  } finally {
    db.close();
  }
}

export function readCodexLedgerViewId(path: string): string {
  const db = new Database(path, { readonly: true });
  try {
    const view = db.query<{ viewId: string }, []>(`
      SELECT view_id AS viewId FROM transcript_views WHERE status = 'current'
    `).get();
    if (!view) throw new Error('Codex ledger has no current view.');
    return view.viewId;
  } finally {
    db.close();
  }
}

const OBSERVED_METHODS = new Set([
  'thread/start', 'thread/resume', 'thread/fork', 'thread/read', 'thread/turns/list', 'thread/items/list',
  'turn/start', 'turn/steer', 'turn/interrupt',
]);

// Samples the committed controller database before forwarding the original request
// to the pinned binary. Model-server arrival would observe a later boundary.
export async function runCodexLedgerProbe(binary: string, root: string): Promise<number> {
  const args = process.argv.slice(2);
  const isAppServer = args.includes('app-server');
  const failure = join(root, 'fail-next-app-server');
  let env = process.env;
  if (isAppServer && existsSync(failure)) {
    const failingHome = readFileSync(failure, 'utf8');
    unlinkSync(failure);
    env = { ...env, CODEX_HOME: failingHome };
    // Codex falls back to defaults at startup but retains CLI overrides.
    args.push('--config', 'features.plugins=false');
  }
  const child = Bun.spawn([binary, ...args], {
    env, stdin: isAppServer ? 'pipe' : 'inherit', stdout: 'inherit', stderr: 'inherit',
  });
  if (!isAppServer) return child.exited;

  const stdin = child.stdin;
  if (!stdin) throw new Error('Pinned Codex app-server has no stdin pipe.');
  const reader = createInterface({ input: process.stdin, crlfDelay: Infinity });
  const address = join(root, 'ledger-address');
  const observations = join(root, 'ledger-observations.jsonl');
  const observe = (method: string, threadId: string | null) => {
    if (!existsSync(address)) return;
    const ledger = readFileSync(address, 'utf8');
    const observation: CodexLedgerObservation = {
      method, pid: child.pid, threadId, rows: existsSync(ledger) ? readCodexLedger(ledger) : [],
    };
    appendFileSync(observations, `${JSON.stringify(observation)}\n`);
  };
  observe('process/spawn', null);
  process.on('SIGTERM', () => child.kill('SIGTERM'));
  process.on('SIGINT', () => child.kill('SIGINT'));
  const relay = async () => {
    for await (const line of reader) {
      if (line && existsSync(address)) {
        const { method, params } = JSON.parse(line) as { method?: string; params?: { threadId?: string } };
        if (method && OBSERVED_METHODS.has(method)) {
          observe(method, params?.threadId ?? null);
        }
      }
      stdin.write(`${line}\n`);
      await stdin.flush();
    }
    stdin.end();
    return child.exited;
  };
  try {
    return await Promise.race([relay(), child.exited]);
  } finally {
    reader.close();
    if (child.exitCode === null) child.kill('SIGTERM');
  }
}

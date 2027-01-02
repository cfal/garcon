import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import type { IntegrationFixtureOptions } from './integration-fixture.js';
import type { ScriptedCodexTestEnvironment } from './scripted-codex.js';
import { Database } from 'bun:sqlite';
import { appendFileSync, existsSync, readFileSync, unlinkSync } from 'node:fs';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { readStoredProbeRows as readCodexLedger, type StoredProbeRow as CodexStoredRow } from './transcript-ledger-probe.js';

export { readCodexLedger };
export type { CodexStoredRow };
export { storedProbeValue as codexRowValue, transcriptLedgerPath as codexLedgerPath } from './transcript-ledger-probe.js';

export interface CodexLedgerObservation {
  method: string;
  pid: number;
  threadId: string | null;
  params: unknown;
  rows: CodexStoredRow[];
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
  'thread/settings/update', 'turn/start', 'turn/steer', 'turn/interrupt',
]);

export async function runCodexLedgerProbe(binary: string, root: string): Promise<number> {
  const args = process.argv.slice(2);
  const isAppServer = args.includes('app-server');
  const failure = join(root, 'fail-next-app-server');
  let env = process.env;
  if (isAppServer && existsSync(failure)) {
    const failingHome = readFileSync(failure, 'utf8');
    unlinkSync(failure);
    env = { ...env, CODEX_HOME: failingHome };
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
  const observe = (method: string, threadId: string | null, params: unknown) => {
    if (!existsSync(address)) return;
    const ledger = readFileSync(address, 'utf8');
    const observation: CodexLedgerObservation = {
      method, pid: child.pid, threadId, params, rows: existsSync(ledger) ? readCodexLedger(ledger) : [],
    };
    appendFileSync(observations, `${JSON.stringify(observation)}\n`);
  };
  observe('process/spawn', null, null);
  process.on('SIGTERM', () => child.kill('SIGTERM'));
  process.on('SIGINT', () => child.kill('SIGINT'));
  const relay = async () => {
    for await (const line of reader) {
      if (line && existsSync(join(root, 'refuse-steers'))) {
        const { id, method } = JSON.parse(line);
        if (method === 'turn/steer') {
          console.log(JSON.stringify({ id, error: { code: -32602, message: 'Steering queue is full' } }));
          continue;
        }
      }
      if (line && existsSync(address)) {
        const { method, params } = JSON.parse(line) as { method?: string; params?: { threadId?: string } };
        if (method && OBSERVED_METHODS.has(method)) {
          observe(method, params?.threadId ?? null, params ?? null);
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

const PROBE_MODULE = fileURLToPath(import.meta.url);

export function codexLedgerProbe(environment: ScriptedCodexTestEnvironment) {
  const binary = environment.serverEnvironment.GARCON_CODEX_CLI;
  if (!binary) throw new Error('Scripted Codex did not resolve the pinned CLI.');
  let root = '';
  const options: IntegrationFixtureOptions = {
    serverEnvironment: environment.serverEnvironment,
    resolveServerEnvironment(directories) {
      root = join(directories.root, 'codex-ledger-probe');
      return { GARCON_CODEX_CLI: join(root, 'codex') };
    },
    async prepareWorkspace(directories) {
      await environment.prepareWorkspace(directories);
      await mkdir(root);
      await writeFile(join(root, 'codex'), [
        `#!${process.execPath}`,
        `import { runCodexLedgerProbe } from ${JSON.stringify(PROBE_MODULE)};`,
        `process.exit(await runCodexLedgerProbe(${JSON.stringify(binary)}, ${JSON.stringify(root)}));`,
        '',
      ].join('\n'), { mode: 0o700 });
    },
  };
  return {
    options,
    refuseSteers() {
      return writeFile(join(root, 'refuse-steers'), '');
    },
    setLedger(path: string) {
      return writeFile(join(root, 'ledger-address'), path);
    },
    async failNextAppServerStart() {
      const home = join(root, 'invalid-codex-home');
      await mkdir(home);
      await writeFile(join(home, 'config.toml'), 'synthetic_invalid_toml = [\n');
      await writeFile(join(root, 'fail-next-app-server'), home);
    },
    async observed(): Promise<CodexLedgerObservation[]> {
      return (await readFile(join(root, 'ledger-observations.jsonl'), 'utf8'))
        .trim().split('\n').map(line => JSON.parse(line) as CodexLedgerObservation);
    },
  };
}

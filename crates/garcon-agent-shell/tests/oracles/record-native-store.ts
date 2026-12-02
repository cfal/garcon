import { Database } from 'bun:sqlite';
import { chmod, copyFile, mkdir, mkdtemp, realpath, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  createAgentResourceRef,
  type AgentHost,
  type AgentNativeSessionRef,
  type AgentStartRequestV5,
} from '../../../../legacy/server-agents/interface/src/index.js';
import ShellIntegration from '../../../../legacy/server-agents/shell/src/index.js';
import turns from '../inputs/native-store-session.json';

const destination = Bun.argv[2];
if (!destination) throw new Error('An output path is required.');
const root = await realpath(await mkdtemp(join(tmpdir(), 'shell-native-store-')));
const bin = join(root, 'bin');
const chatId = '1783725900000000';
const host: AgentHost = {
  agentId: 'shell',
  scope: { executorId: 'local', instanceId: 'test-instance', integrationId: 'shell' },
  logger: { debug() {}, info() {}, warn() {}, error() {} },
  environment: { get: key => key === 'PATH' ? bin : undefined },
  apiProviders: { async resolveCredential() { throw new Error('Shell must not request credentials.'); } },
  migrations: { async getVersion() { return 1; }, async read() { return undefined; }, async commit() {} },
  storage: {
    rootDirectory: root,
    async directory(namespace) {
      const path = join(root, namespace);
      await mkdir(path, { recursive: true, mode: 0o700 });
      return path;
    },
    async claimLegacyWorkspaceDirectory() { return { moved: 0, skipped: 0 }; },
  },
};

const integration = new ShellIntegration(host);
const producerBinding = createAgentResourceRef(host.scope, 'producer');
let session: { agentSessionId: string; nativeSession: AgentNativeSessionRef | null } | undefined;
let settle: (() => void) | undefined;
const unsubscribe = integration.producers.subscribe(({ event }) => {
  if (event.type === 'session') session = event.session;
  if (event.type === 'run-ended') settle?.();
});

try {
  const bash = join(bin, 'bash');
  await mkdir(bin);
  await copyFile(new URL('../fixtures/native-store-bash.sh', import.meta.url), bash);
  await chmod(bash, 0o700);
  await integration.producers.bind({ binding: producerBinding, chatId });
  for (const [index, { model, prompt }] of turns.entries()) {
    const run = index + 1;
    const request: AgentStartRequestV5 = {
      chatId, projectPath: root, model, permissionMode: 'default', thinkingMode: 'none',
      settings: integration.settings.defaults(), endpoint: null, runId: `run-${run}`, producerBinding,
      prompt, attachments: [], carriedContext: null,
      submission: { clientMessageId: `input-${run}`, timestamp: '2026-01-01T00:00:00.000Z' },
    };
    const terminal = Promise.withResolvers<void>();
    settle = terminal.resolve;
    if (session) await integration.execution.resume({ ...request, ...session });
    else await integration.execution.start(request);
    await terminal.promise;
    if (!session) throw new Error('The original did not publish a native session.');
  }

  const db = new Database(join(root, 'sessions-v1', `${session!.agentSessionId}.sqlite`), { readonly: true, strict: true });
  try {
    const schema = db.query<{ sql: string }, []>("SELECT sql FROM sqlite_schema WHERE type = 'table' ORDER BY rowid").all().map(row => row.sql);
    const headers = db.query<{ version: number; id: string; chat_id: string }, []>('SELECT * FROM session').all()
      .map(row => ({ ...row, id: row.id === session!.agentSessionId ? '{{session}}' : row.id }));
    const ids = new Map<string, string>();
    const rows = db.query<{ seq: number; command_id: string; message: string; execution: string | null }, []>(
      'SELECT seq, command_id, message, execution FROM records ORDER BY seq',
    ).all().map(row => {
      const command = ids.get(row.command_id) ?? `{{command${ids.size + 1}}}`;
      ids.set(row.command_id, command);
      // Replace only fixture identities and clock values in the stored text.
      const { type, timestamp } = JSON.parse(row.message) as { type: string; timestamp: string };
      const encodedRoot = JSON.stringify(root).slice(1, -1);
      let message = row.message.replaceAll(encodedRoot, '{{project}}').replaceAll(row.command_id, command);
      if (type !== 'user-message') message = message.replace(JSON.stringify(timestamp), '"{{timestamp}}"');
      return { seq: row.seq, command_id: command, message, execution: row.execution?.replaceAll(encodedRoot, '{{project}}') ?? null };
    });
    await Bun.write(destination, JSON.stringify({ schema, headers, rows }, null, 2) + '\n');
  } finally {
    db.close();
  }
} finally {
  unsubscribe();
  await integration.lifecycle.stop();
  await rm(root, { recursive: true, force: true });
}

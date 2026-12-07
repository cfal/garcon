import { Database } from 'bun:sqlite';
import { chmod, mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { parseChatId } from '../../contract/chat-id.js';
import { AssistantMessage } from '../../contract/chat-types.js';
import { CHAT_MESSAGES_MAX_LIMIT } from '../../contract/chat-view.js';
import { LedgerFixture, type LedgerRowDraft } from '../../integration-tests/support/ledger-fixture.js';
import type { ParityDirectories } from './environment.js';

const at = '2026-01-03T12:00:00.000Z';

async function seedLedger(workspace: string, chatId: string, viewId: string, rows: readonly LedgerRowDraft[] = []): Promise<void> {
  const root = join(workspace, 'transcript-ledgers');
  const directory = join(root, parseChatId(chatId));
  const path = join(directory, 'ledger.sqlite');
  // The disk witness compares exact sqlite_master definitions in creation order.
  const schema = await readFile(new URL('../fixtures/ledger-v3.sql', import.meta.url), 'utf8');
  await mkdir(directory, { recursive: true, mode: 0o700 });
  await writeFile(path, '', { flag: 'wx', mode: 0o600 });
  const db = new Database(path);
  try {
    db.transaction(() => db.exec(schema))();
  } finally {
    db.close();
  }
  await chmod(path, 0o600);

  const fixture = new LedgerFixture(root);
  try {
    fixture.initializeCurrentView(chatId, { viewId, createdAt: at, contentStartOrdinal: 1 });
    if (rows.length) fixture.append(chatId, viewId, rows);
  } finally {
    fixture.close();
  }
}

export async function seedTranscriptViews({ workspaceDir }: ParityDirectories, views: Record<string, string>): Promise<void> {
  for (const [chatId, viewId] of Object.entries(views)) await seedLedger(workspaceDir, chatId, viewId);
}

export async function seedReplayPages({ workspaceDir }: ParityDirectories): Promise<void> {
  const chatId = '1000000000000001';
  const viewId = '55555555-5555-4555-8555-555555555555';
  await seedLedger(workspaceDir, chatId, viewId, Array.from({ length: CHAT_MESSAGES_MAX_LIMIT + 2 }, () => ({
    kind: 'provider-row',
    at,
    message: new AssistantMessage(at, 'Synthetic equal reply.'),
  })));
}

export async function seedClaudeDrift({ workspaceDir, projectDir }: ParityDirectories): Promise<void> {
  const chatId = '1000000000000001';
  const viewId = '55555555-5555-4555-8555-555555555555';
  const agentSessionId = '11111111-1111-4111-8111-111111111111';
  const nativePath = join(workspaceDir, 'synthetic-native-history.jsonl');
  const nativeSession = { ownerId: 'claude', schemaVersion: 1, value: { path: nativePath, agentSessionId } };
  const committed = 'Synthetic assistant row already committed to the ledger.';
  const nativeRows = [
    { at, content: committed, uuid: '22222222-2222-4222-8222-222222222222' },
    { at: '2099-01-01T00:00:00.000Z', content: 'Synthetic row only in native history.', uuid: '33333333-3333-4333-8333-333333333333' },
  ];
  await writeFile(nativePath, nativeRows.map((row) => JSON.stringify({
    sessionId: agentSessionId, type: 'assistant', uuid: row.uuid, timestamp: row.at, cwd: projectDir,
    message: { role: 'assistant', content: [{ type: 'text', text: row.content }] },
  })).join('\n') + '\n', { mode: 0o600 });
  await writeFile(join(workspaceDir, 'chats.json'), JSON.stringify({ version: 6, sessions: {
    [chatId]: {
      agentId: 'claude', agentSessionId, nativeSession, agentOwnershipEpoch: 'synthetic-epoch',
      projectPath: projectDir, agentSettingsById: {}, model: 'sonnet', permissionMode: 'default',
      thinkingMode: 'none', carryOverSegments: [], nativeSeedReceipt: null,
      carryOverMigrationQuarantine: null, parentChatId: null, lineage: null,
    },
  } }), { mode: 0o600 });
  await seedLedger(workspaceDir, chatId, viewId, [
    { kind: 'session', at, detail: { agentSessionId, nativeSession, nativeSeedReceipt: null } },
    { kind: 'provider-row', at, message: new AssistantMessage(at, committed) },
  ]);
}

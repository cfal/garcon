import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { AssistantMessage } from '../../../common/chat-types.js';
import { CHAT_MESSAGES_MAX_LIMIT } from '../../../common/chat-view.js';
import type { ParityDirectories } from './environment.js';

export async function seedReplayPages({ workspaceDir }: ParityDirectories): Promise<void> {
  const { TranscriptLedgerStore } = await import('../../legacy/server/controller/ledger/store.js');
  const { transcriptViewId } = await import('../../legacy/server/controller/ledger/contracts.js');
  const chatId = '1000000000000001';
  const viewId = transcriptViewId('55555555-5555-4555-8555-555555555555');
  const at = '2026-01-03T12:00:00.000Z';
  const store = new TranscriptLedgerStore(join(workspaceDir, 'transcript-ledgers'), { now: () => at });
  try {
    store.initializeCurrentView(chatId, { viewId, contentStartOrdinal: 1 });
    store.append(chatId, viewId, Array.from({ length: CHAT_MESSAGES_MAX_LIMIT + 2 }, () => ({
      kind: 'provider-row',
      at,
      message: new AssistantMessage(at, 'Synthetic equal reply.'),
    })));
  } finally {
    store.close();
  }
}

export async function seedClaudeDrift({ workspaceDir, projectDir }: ParityDirectories): Promise<void> {
  const { TranscriptLedgerStore } = await import('../../legacy/server/controller/ledger/store.js');
  const { transcriptViewId } = await import('../../legacy/server/controller/ledger/contracts.js');
  const chatId = '1000000000000001';
  const viewId = transcriptViewId('55555555-5555-4555-8555-555555555555');
  const agentSessionId = '11111111-1111-4111-8111-111111111111';
  const at = '2026-01-03T12:00:00.000Z';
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
  const store = new TranscriptLedgerStore(join(workspaceDir, 'transcript-ledgers'), { now: () => at });
  try {
    store.initializeCurrentView(chatId, { viewId, contentStartOrdinal: 1 });
    store.append(chatId, viewId, [
      { kind: 'session', at, detail: { agentSessionId, nativeSession, nativeSeedReceipt: null } },
      { kind: 'provider-row', at, message: new AssistantMessage(at, committed) },
    ]);
  } finally {
    store.close();
  }
}

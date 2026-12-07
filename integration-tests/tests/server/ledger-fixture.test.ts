import { Database } from 'bun:sqlite';
import { expect, test } from 'bun:test';
import { existsSync } from 'node:fs';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { parseAddChatRowResponse, type AddChatRowRequest } from '../../../contract/chat-row-contracts.js';
import { AssistantMessage, UserMessage } from '../../../contract/chat-types.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { CURRENT_WORKSPACE_VERSION, LedgerFixture, decodeStoredLedgerRow, readLedgerSnapshot,
  type LedgerRowDraft } from '../../support/ledger-fixture.js';
import { transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

const chatId = '1000000000000001';
const viewId = '55555555-5555-4555-8555-555555555555';
const at = '2026-01-03T12:00:00.000Z';
const assistant: LedgerRowDraft = { kind: 'provider-row', at, message: new AssistantMessage(at, 'Synthetic seed') };

test('V5 ledger fixture persists exact rows and rejects stale or partial appends', async () => {
  const workspace = await mkdtemp(join(tmpdir(), 'garcon-ledger-fixture-'));
  const fixture = new LedgerFixture(join(workspace, 'transcript-ledgers'));
  const path = transcriptLedgerPath(workspace, chatId);
  const input = {
    kind: 'user-input', at, detail: {
      clientMessageId: 'synthetic-input', message: new UserMessage(at, 'Synthetic input'), attachments: [],
      steer: false, preambleBoundary: null, preamblePrefixReceipt: null,
    },
  } satisfies LedgerRowDraft;
  try {
    expect(fixture.currentView(chatId)).toBeNull();
    expect(existsSync(path)).toBe(false);
    fixture.initializeCurrentView(chatId, { viewId, createdAt: at, contentStartOrdinal: 2 });
    expect(fixture.append(chatId, viewId, [input, assistant])).toBe(2);
    expect(() => fixture.append(chatId, 'stale-view', [assistant])).toThrow(/Expected current SQLite view/);
    expect(() => fixture.append(chatId, viewId, [assistant, input])).toThrow(/UNIQUE constraint failed/);
    fixture.close();

    expect(fixture.currentView(chatId)).toEqual({ viewId, createdAt: at, contentStartOrdinal: 2, status: 'current' });
    const { rows, lastOrdinal } = readLedgerSnapshot(workspace, chatId);
    expect(lastOrdinal).toBe(2);
    expect(rows.map(row => [row.ordinal, row.kind, row.client_message_id])).toEqual([
      [1, 'user-input', 'synthetic-input'], [2, 'provider-row', null],
    ]);
    expect(JSON.parse(rows[1]!.payload_json)).toEqual({
      providerMeta: null, value: { type: 'assistant-message', timestamp: at, content: 'Synthetic seed' },
    });
    expect(decodeStoredLedgerRow(rows[0]!)).toEqual({ ...input, providerMeta: null, ordinal: 1, viewId });
    expect(fixture.append(chatId, viewId, [assistant])).toBe(3);
    fixture.close();

    const db = new Database(path, { readwrite: true });
    try {
      expect(db.query('PRAGMA user_version').get()).toEqual({ user_version: 3 });
      expect(db.query('PRAGMA journal_mode').get()).toEqual({ journal_mode: 'wal' });
      db.run('PRAGMA user_version = 999');
    } finally {
      db.close();
    }
    expect(() => fixture.currentView(chatId)).toThrow(/Unexpected SQLite ledger schema version/);
    expect(() => fixture.append(chatId, viewId, [assistant])).toThrow(/Unexpected SQLite ledger schema version/);
  } finally {
    fixture.close();
    await rm(workspace, { recursive: true, force: true });
  }
});

test.skipIf(process.env.GARCON_TEST_CONTROLLER === 'original')('native server serves fixture rows and commits rows readable directly from SQLite', async () => {
  await withIntegrationFixture('ledger-fixture-native', async ({ client, dirs }) => {
    const before = await client.getMessages(chatId);
    expect(before).toMatchObject({
      transcriptViewId: viewId, lastOrdinal: 1,
      messages: [{ ordinal: 1, message: assistant.message }],
    });

    const request = {
      chatId, transcriptViewId: viewId, clientRequestId: 'synthetic-request', clientMessageId: 'synthetic-cli-row',
      presentation: { style: 'notice' }, format: 'plain', disclosure: 'expanded',
      content: 'Synthetic native append', title: 'Synthetic title',
    } satisfies AddChatRowRequest;
    const receipt = parseAddChatRowResponse(await client.post('/api/v1/chats/rows', request));
    expect(receipt).toMatchObject({ transcriptViewId: viewId, ordinal: 2, status: 'appended' });
    const { rows, lastOrdinal } = readLedgerSnapshot(dirs.workspace, chatId);
    expect(lastOrdinal).toBe(2);
    expect(rows[1]).toMatchObject({
      view_id: viewId, ordinal: receipt?.ordinal, at: receipt?.timestamp,
      kind: 'notice', client_message_id: request.clientMessageId,
    });
    expect(JSON.parse(rows[1]!.payload_json)).toEqual({
      providerMeta: null,
      value: { message: request.content, detail: {
        type: 'cli-row', clientMessageId: request.clientMessageId, presentation: request.presentation,
        format: request.format, disclosure: request.disclosure, title: request.title,
      } },
    });
  }, {
    executionBackend: 'in-process',
    prepareControllerWorkspace: async dirs => {
      await writeFile(join(dirs.workspace, 'workspace-version.json'), JSON.stringify({ version: CURRENT_WORKSPACE_VERSION }));
      await writeFile(join(dirs.workspace, 'api-provider-assignments.json'), JSON.stringify({
        version: 1, revision: 0, assignments: {},
      }));
      await writeFile(join(dirs.workspace, 'chats.json'), JSON.stringify({
        version: 6, sessions: { [chatId]: {
          agentId: 'shell', agentOwnershipEpoch: 'synthetic-epoch', projectPath: dirs.project, agentSettingsById: {},
          carryOverSegments: [], nativeSeedReceipt: null, carryOverMigrationQuarantine: null, parentChatId: null, lineage: null,
        } },
      }));
      const fixture = new LedgerFixture(join(dirs.workspace, 'transcript-ledgers'));
      try {
        fixture.initializeCurrentView(chatId, { viewId, createdAt: at, contentStartOrdinal: 1 });
        fixture.append(chatId, viewId, [assistant]);
      } finally {
        fixture.close();
      }
    },
  });
}, 30_000);

import { Database } from 'bun:sqlite';
import { expect, test } from 'bun:test';
import { existsSync } from 'node:fs';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { parseAddChatRowResponse, type AddChatRowRequest } from '../../../contract/chat-row-contracts.js';
import { AssistantMessage, UserMessage } from '../../../contract/chat-types.js';
import { readCaseBytes } from '../../../scripts/read-case-corpus.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { CURRENT_WORKSPACE_VERSION, LedgerFixture, decodeStoredLedgerRow, readLedgerSnapshot,
  type LedgerRow, type LedgerRowDraft } from '../../support/ledger-fixture.js';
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
      expect(db.query('PRAGMA user_version').get()).toEqual({ user_version: 4 });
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

const nativeAttachmentCases = join(import.meta.dir, '../../../crates/garcon-http/tests/cases/json-boundary');

test('ledger reader restores single-copy attachments exactly as the native decoder does', () => {
  const cases = readCaseBytes(nativeAttachmentCases).toString('utf8').split('\n').filter(Boolean)
    .map(line => JSON.parse(line) as { fn: string; result: { payload?: unknown; materialized?: unknown } })
    .flatMap(({ fn, result }) => fn === 'stagedAttachmentBoundary' && typeof result.payload === 'string'
      && typeof result.materialized === 'string' && !('attachments' in JSON.parse(result.payload).value)
      ? [{ payload: result.payload, native: JSON.parse(result.materialized) as LedgerRow }]
      : []);
  expect(cases.length).toBeGreaterThan(0);
  const stored = (native: LedgerRow, payload: string) => {
    if (native.kind !== 'user-input') throw new Error(`Expected a native user-input row, got ${native.kind}`);
    return { view_id: native.viewId, ordinal: native.ordinal, kind: native.kind, at: native.at,
      client_message_id: native.detail.clientMessageId, payload_json: payload };
  };
  for (const { payload, native } of cases) {
    const row = decodeStoredLedgerRow(stored(native, payload));
    if (row.kind !== 'user-input' || native.kind !== 'user-input') throw new Error('Expected user-input rows');
    expect(row.detail.attachments).toEqual(native.detail.attachments);
  }

  const { payload, native } = cases[0]!;
  const withImages = (images: unknown) => {
    const parsed = JSON.parse(payload) as { value: { message: Record<string, unknown> } };
    if (images === undefined) delete parsed.value.message.images;
    else parsed.value.message.images = images;
    return stored(native, JSON.stringify(parsed));
  };
  for (const images of [
    undefined, null, [], {}, ['data:image/png;base64,YQ=='], [{ name: 'a.png' }],
    [{ data: '', name: 'a.png' }], [{ data: 7, name: 'a.png' }], [{ data: 'data:image/png;base64,YQ==', name: null }],
    [{ data: 'data:image/png;base64,YQ==', name: 'a.png', mimeType: 7 }],
    [{ data: 'data:image/png;base64,YQ==', name: 'a.png', mimeType: null }],
    [{ data: 'data:image/png;base64,YQ==', name: 'a.png' }, { name: 'b.png' }],
  ]) {
    expect(() => decodeStoredLedgerRow(withImages(images))).toThrow('Stored input attachments are invalid');
  }
  const untyped = decodeStoredLedgerRow(withImages([{ data: 'data:;base64,YQ==', name: '', mimeType: '' }]));
  if (untyped.kind !== 'user-input') throw new Error('Expected a user-input row');
  expect(untyped.detail.attachments).toEqual([
    { kind: 'image', data: 'data:;base64,YQ==', name: null, mimeType: 'application/octet-stream' },
  ]);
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
    executionBackend: 'local',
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

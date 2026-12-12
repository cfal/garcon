import { Database } from 'bun:sqlite';
import { expect, test } from 'bun:test';
import { existsSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { AssistantMessage } from '../../../contract/chat-types.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { encodeLedgerDraft } from '../../support/ledger-fixture.js';
import { LEGACY_LEDGER_FILE, V4_LEDGER_FILE, readCurrentLedgerFile, tailRowId, type StoredRow } from '../../support/ledger-v4.js';
import { convertToLegacyLedger } from '../../support/legacy-ledger.js';
import { captureFixtureSettingsBeforeRestart } from '../../support/startup-preferences-barrier.js';

const AT = '2026-01-01T00:00:00.000Z';
const SEALED_AT = `\uFEFF${AT}`;
const SYNTHETIC_ROWS = 4_000;
const BODY = 'Synthetic migration body with generic content and no real data. '.repeat(16);

function chatDirectory(fixture: IntegrationFixture, chatId: string): string {
  return join(fixture.dirs.workspace, 'transcript-ledgers', chatId);
}

function syntheticRows(viewId: string, first: number): StoredRow[] {
  return Array.from({ length: SYNTHETIC_ROWS }, (_, index) => {
    const draft = { kind: 'provider-row' as const, at: AT, message: new AssistantMessage(AT, `Reply ${index}. ${BODY}`) };
    const { clientMessageId, payloadJson } = encodeLedgerDraft(draft);
    return {
      view_id: viewId,
      ordinal: first + index,
      kind: draft.kind,
      at: index === 0 ? SEALED_AT : draft.at,
      client_message_id: clientMessageId,
      payload_json: payloadJson,
    };
  });
}

async function until(what: string, condition: () => boolean, timeoutMs = 90_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (!condition()) {
    if (Date.now() > deadline) throw new Error(`Timed out waiting for ${what}`);
    await Bun.sleep(50);
  }
}

async function seedChat(fixture: IntegrationFixture, content: string): Promise<string> {
  const chatId = fixture.newChatId();
  const started = await fixture.client.startDirectChat({
    chatId, content, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi,
  });
  expect(await fixture.client.waitForTurnTerminal(chatId, started.turnId))
    .toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
  return chatId;
}

function expectLegacyOnly(directory: string): void {
  expect(existsSync(join(directory, LEGACY_LEDGER_FILE))).toBe(true);
  expect(existsSync(join(directory, V4_LEDGER_FILE))).toBe(false);
}

async function restartWithLegacyLedgers(fixture: IntegrationFixture, chatIds: readonly string[], largeChatId?: string) {
  await captureFixtureSettingsBeforeRestart(fixture.client);
  const legacy = new Map<string, StoredRow[]>();
  await fixture.restartGarcon({ beforeStart: async () => {
    for (const chatId of chatIds) {
      const directory = chatDirectory(fixture, chatId);
      const rows = convertToLegacyLedger(directory, chatId === largeChatId ? syntheticRows : undefined);
      expectLegacyOnly(directory);
      expect(readCurrentLedgerFile(join(directory, LEGACY_LEDGER_FILE))).toEqual(rows);
      legacy.set(chatId, rows);
    }
  } });
  return legacy;
}

function migratedRows(directory: string): StoredRow[] {
  expect(readdirSync(directory).filter(name =>
    name.startsWith(LEGACY_LEDGER_FILE) || name.startsWith(`${V4_LEDGER_FILE}.tmp.`))).toEqual([]);
  return readCurrentLedgerFile(join(directory, V4_LEDGER_FILE));
}

function expectHealthyMigrationLogs(fixture: IntegrationFixture): void {
  const logs = fixture.garcon.logs;
  expect(logs.filter(line => line.includes('Event loop stalled'))).toEqual([]);
  expect(logs.filter(line => /\[ledger-migration\] (Failed|HALTED)/.test(line))).toEqual([]);
}

test('serves a legacy ledger at startup and migrates it before an HTTP write', async () => {
  await withIntegrationFixture('ledger-legacy-on-demand', async (fixture) => {
    const readChat = await seedChat(fixture, 'legacy-seed-read');
    const writeChat = await seedChat(fixture, 'legacy-seed-write');
    const beforeRead = await fixture.client.getMessages(readChat);
    const beforeWrite = await fixture.client.getMessages(writeChat);
    const legacy = await restartWithLegacyLedgers(fixture, [readChat, writeChat]);

    expectLegacyOnly(chatDirectory(fixture, readChat));
    const served = await fixture.client.getMessages(readChat);
    expect(served.messages).toEqual(beforeRead.messages);
    expect(served.transcriptViewId).toBe(beforeRead.transcriptViewId);

    const directory = chatDirectory(fixture, writeChat);
    expectLegacyOnly(directory);
    const turn = await fixture.client.runChat({
      ...fixture.client.directRunRequest({
        chatId: writeChat,
        content: 'written-after-legacy',
        agent: fixture.directAgents.openAi,
      }),
      transcriptViewId: beforeWrite.transcriptViewId,
    });
    expect(await fixture.client.waitForTurnTerminal(writeChat, turn.turnId))
      .toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
    const original = legacy.get(writeChat)!;
    expect(migratedRows(directory).slice(0, original.length)).toEqual(original);
    const afterWrite = await fixture.client.getMessages(writeChat);
    expect(afterWrite.messages.slice(0, beforeWrite.messages.length)).toEqual(beforeWrite.messages);
    expect(JSON.stringify(afterWrite.messages)).toContain('written-after-legacy');
    expectHealthyMigrationLogs(fixture);
  }, { controllerEnvironment: { GARCON_LEDGER_MIGRATION_DELAY_SECONDS: '3600' } });
}, 240_000);

test('migrates untouched legacy ledgers in the background without changing their rows', async () => {
  await withIntegrationFixture('ledger-legacy-background', async (fixture) => {
    const large = await seedChat(fixture, 'legacy-seed-large');
    const small = await seedChat(fixture, 'legacy-seed-small');
    const before = await fixture.client.getMessages(small);
    const legacy = await restartWithLegacyLedgers(fixture, [large, small], large);
    await until('the migration summary', () => fixture.garcon.logs.some(line => line.includes('[ledger-migration] Complete:')));

    const largeRows = legacy.get(large)!;
    const sealed = largeRows.find(row => row.at === SEALED_AT)!;
    let boundary: number;
    const db = new Database(join(chatDirectory(fixture, large), V4_LEDGER_FILE), { readonly: true });
    try {
      db.run('PRAGMA busy_timeout = 5000');
      const id = tailRowId(db, sealed.view_id, sealed.ordinal);
      expect(db.query('SELECT 1 FROM transcript_blocks WHERE id BETWEEN ? AND ? AND end_ordinal >= ?')
        .get(id - sealed.ordinal + 1, id, sealed.ordinal)).not.toBeNull();
      boundary = db.query<{ end: number }, []>('SELECT MAX(end_ordinal) AS end FROM transcript_blocks').get()!.end;
      expect(boundary).toBeGreaterThan(sealed.ordinal);
      expect(boundary).toBeLessThan(largeRows.length);
    } finally {
      db.close();
    }
    for (const chatId of [large, small]) {
      expect(migratedRows(chatDirectory(fixture, chatId))).toEqual(legacy.get(chatId)!);
    }
    expectHealthyMigrationLogs(fixture);
    await captureFixtureSettingsBeforeRestart(fixture.client);
    await fixture.restartGarcon();
    const page = await fixture.client.getMessages(large, {
      transcriptViewId: sealed.view_id, beforeOrdinal: boundary + 2, limit: 3,
    });
    expect(page).toMatchObject({
      transcriptViewId: sealed.view_id,
      lastOrdinal: largeRows.length,
      pageOldestOrdinal: boundary - 1,
      pageNewestOrdinal: boundary + 1,
      nextBeforeOrdinal: boundary - 1,
      hasMore: true,
    });
    expect(page.messages).toEqual([boundary - 1, boundary, boundary + 1].map(ordinal => ({
      ordinal, message: new AssistantMessage(AT, `Reply ${ordinal - sealed.ordinal}. ${BODY}`),
    })));
    expect((await fixture.client.getMessages(small)).messages).toEqual(before.messages);
    const next = await fixture.client.runChat({
      ...fixture.client.directRunRequest({
        chatId: small, content: 'after-migration-restart', agent: fixture.directAgents.openAi,
      }),
      transcriptViewId: before.transcriptViewId,
    });
    expect(await fixture.client.waitForTurnTerminal(small, next.turnId))
      .toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
    const appended = migratedRows(chatDirectory(fixture, small))[before.lastOrdinal]!;
    expect(appended).toMatchObject({
      ordinal: before.lastOrdinal + 1, view_id: before.transcriptViewId, kind: 'user-input',
    });
    expect(appended.payload_json).toContain('after-migration-restart');
    expectHealthyMigrationLogs(fixture);
  }, { controllerEnvironment: { GARCON_LEDGER_MIGRATION_DELAY_SECONDS: '3' } });
}, 240_000);

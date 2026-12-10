import { expect, test } from 'bun:test';
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { AssistantMessage } from '../../../contract/chat-types.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { encodeLedgerDraft } from '../../support/ledger-fixture.js';
import { LEGACY_LEDGER_FILE, V4_LEDGER_FILE, readCurrentLedgerFile, type StoredRow } from '../../support/ledger-v4.js';
import { convertToLegacyLedger, type LegacyLedger } from '../../support/legacy-ledger.js';
import { captureFixtureSettingsBeforeRestart } from '../../support/startup-preferences-barrier.js';

const AT = '2026-01-01T00:00:00.000Z';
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
      at: draft.at,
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

test('legacy ledgers serve reads at startup, take writes in ledger-v4, and migrate in the background', async () => {
  await withIntegrationFixture('ledger-legacy-migration', async (fixture) => {
    const chats = [fixture.newChatId(), fixture.newChatId(), fixture.newChatId()];
    for (const [index, chatId] of chats.entries()) {
      const started = await fixture.client.startDirectChat({
        chatId,
        content: `legacy-seed-${index}`,
        projectPath: fixture.dirs.project,
        agent: fixture.directAgents.openAi,
      });
      await fixture.client.waitForTurnTerminal(chatId, started.turnId);
    }
    const [large, read, written] = chats as [string, string, string];
    const before = new Map<string, Awaited<ReturnType<typeof fixture.client.getMessages>>>();
    for (const chatId of [read, written]) before.set(chatId, await fixture.client.getMessages(chatId));

    await captureFixtureSettingsBeforeRestart(fixture.client);
    const legacy = new Map<string, LegacyLedger>();
    await fixture.restartGarcon({ beforeStart: async () => {
      for (const chatId of chats) {
        legacy.set(chatId, convertToLegacyLedger(
          chatDirectory(fixture, chatId),
          chatId === large ? syntheticRows : undefined,
        ));
        expect(existsSync(join(chatDirectory(fixture, chatId), V4_LEDGER_FILE))).toBe(false);
      }
    } });

    const served = await fixture.client.getMessages(read);
    expect(served.messages).toEqual(before.get(read)!.messages);
    expect(served.transcriptViewId).toBe(before.get(read)!.transcriptViewId);

    const turn = await fixture.client.runDirectChat({
      chatId: written,
      content: 'written-after-legacy',
      agent: fixture.directAgents.openAi,
    });
    await fixture.client.waitForTurnTerminal(written, turn.turnId);
    expect(existsSync(join(chatDirectory(fixture, written), LEGACY_LEDGER_FILE))).toBe(false);
    const afterWrite = await fixture.client.getMessages(written);
    expect(afterWrite.messages.slice(0, before.get(written)!.messages.length)).toEqual(before.get(written)!.messages);
    expect(JSON.stringify(afterWrite.messages)).toContain('written-after-legacy');

    await until('every legacy ledger to migrate', () => chats.every(chatId => (
      !existsSync(join(chatDirectory(fixture, chatId), LEGACY_LEDGER_FILE))
    )));
    await until('the migration summary', () => fixture.garcon.logs.some(line => line.includes('[ledger-migration] Complete:')));

    for (const chatId of chats) {
      const directory = chatDirectory(fixture, chatId);
      expect(existsSync(join(directory, `${LEGACY_LEDGER_FILE}-wal`))).toBe(false);
      const migrated = readCurrentLedgerFile(join(directory, V4_LEDGER_FILE));
      const original = legacy.get(chatId)!.rows;
      expect(migrated.slice(0, original.length)).toEqual(original);
      if (chatId !== written) expect(migrated.length).toBe(original.length);
    }
    const page = await fixture.client.getMessages(large, { limit: 5 });
    expect(page.lastOrdinal).toBe(legacy.get(large)!.rows.length);
    expect((await fixture.client.getMessages(read)).messages).toEqual(before.get(read)!.messages);

    const logs = fixture.garcon.logs;
    expect(logs.filter(line => line.includes('Event loop stalled'))).toEqual([]);
    expect(logs.filter(line => /\[ledger-migration\] (Failed|HALTED)/.test(line))).toEqual([]);
  }, { serverEnvironment: { GARCON_LEDGER_MIGRATION_DELAY_SECONDS: '3' } });
}, 240_000);

import { expect, test } from 'bun:test';
import { Database } from 'bun:sqlite';
import { rm } from 'node:fs/promises';
import { join } from 'node:path';
import { parseAgentTurnReceipt } from '../../../contract/agent-turn-receipt.js';
import { ToolResultMessage } from '../../../contract/chat-types.js';
import type { JsonValue } from '../../../contract/json.js';
import { LedgerFixture } from '../../support/ledger-fixture.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { workspaceLedgerFile } from '../../support/ledger-v4.js';

test('read-fenced activity cannot block mandatory run settlement or leak admission', async () => {
  await withIntegrationFixture('activity-read-fence', async fixture => {
    const chatId = fixture.newChatId();
    const held = fixture.fakeProviders.anthropic.holdNext({ lastUserText: 'Synthetic fenced activity' });
    const started = await fixture.client.startDirectChat({
      chatId, content: 'Synthetic fenced activity', projectPath: fixture.executionDirs.project,
      agent: fixture.directAgents.anthropic,
    });
    await held.received;
    const db = new Database(workspaceLedgerFile(fixture.dirs.workspace, chatId));
    try {
      db.exec("UPDATE transcript_rows SET payload_json = 'invalid' WHERE kind = 'user-input'");
    } finally {
      db.close();
    }
    const readFailure = await rejectionOf(fixture.client.getMessages(chatId));
    expect(readFailure).toBeInstanceOf(Error);
    const cursor = fixture.client.markEvents();
    held.releaseEcho();
    expect(await fixture.client.waitForTurnTerminal(chatId, started.turnId, { afterIndex: cursor }))
      .toMatchObject({ type: 'agent-run-failed' });
    expect((await fixture.client.reconnectState([chatId])).processing).toEqual({ outcome: 'snapshot', chats: [] });
    const receipt = parseAgentTurnReceipt(await fixture.client.get(
      `/api/v1/chats/turn-receipt?chatId=${chatId}&turnId=${started.turnId}`,
    ));
    expect(receipt.state).toBe('failed');
    for (let attempt = 0; attempt < 2; attempt += 1) {
      const retry = await rejectionOf(fixture.client.runDirectChat({
        chatId, content: 'Synthetic rejected retry', agent: fixture.directAgents.anthropic,
      }));
      expect(retry).toBeInstanceOf(Error);
      expect(String(retry)).not.toContain('Another chat turn already owns execution');
    }
    expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(1);
  });
}, 60_000);

test('restart recovers failed activity even when bounded text previews are unavailable', async () => {
  await withIntegrationFixture('activity-preview-independent', async fixture => {
    const chatId = fixture.newChatId();
    const held = fixture.fakeProviders.anthropic.holdNext({ lastUserText: 'Synthetic cold failure' });
    const started = await fixture.client.startDirectChat({
      chatId, content: 'Synthetic cold failure', projectPath: fixture.executionDirs.project,
      agent: fixture.directAgents.anthropic,
    });
    await held.received;
    held.releaseStreamError('Synthetic cold failure');
    await fixture.client.waitForTurnTerminal(chatId, started.turnId);
    await fixture.restartGarcon({ beforeStart: async () => {
      const store = new LedgerFixture(join(fixture.dirs.workspace, 'transcript-ledgers'));
      try {
        const view = store.currentView(chatId);
        if (!view) throw new Error('Missing synthetic ledger view');
        store.append(chatId, view.viewId, Array.from({ length: 32 }, () => ({
          kind: 'notice', at: '2026-01-01T00:00:00Z', message: 'Synthetic notice', detail: {},
        })));
        expect(store.tailRows(chatId, view.viewId, 32).map(row => row.kind)).toEqual(Array(32).fill('notice'));
      } finally {
        store.close();
      }
      await rm(join(fixture.dirs.workspace, 'chat-metadata.json'));
    } });
    await waitFor(async () => (await fixture.client.listChats()).sessions
      .find(chat => chat.id === chatId)?.activityStatus === 'error', 'recovered activity');
    expect((await fixture.client.getChatSnapshot(chatId, 0)).chat.activityStatus).toBe('error');
    expect((await fixture.client.getExecutionControl(chatId)).queue.entries).toEqual([]);
  });
}, 60_000);

test('restart activity recovery accepts deeply nested valid transcript JSON', async () => {
  await withIntegrationFixture('activity-deep-json', async fixture => {
    const chatId = fixture.newChatId();
    const started = await fixture.client.startDirectChat({
      chatId, content: 'Synthetic before restart', projectPath: fixture.executionDirs.project,
      agent: fixture.directAgents.anthropic,
    });
    await fixture.client.waitForTurnTerminal(chatId, started.turnId);
    await fixture.restartGarcon({ beforeStart: async () => {
      const store = new LedgerFixture(join(fixture.dirs.workspace, 'transcript-ledgers'));
      try {
        const view = store.currentView(chatId);
        if (!view) throw new Error('Missing synthetic ledger view');
        let nested: JsonValue = 'Synthetic leaf';
        for (let depth = 0; depth < 1_100; depth++) nested = [nested];
        const at = '2026-01-01T00:00:00Z';
        store.append(chatId, view.viewId, [{
          kind: 'provider-row', at, message: new ToolResultMessage(at, 'tool-1', { nested }, false),
        }]);
      } finally {
        store.close();
      }
    } });
    await waitFor(async () => (await fixture.client.listChats()).sessions
      .find(chat => chat.id === chatId)?.activityStatus === 'complete', 'deep JSON activity recovery');
    expect((await fixture.client.getMessages(chatId)).messages.length).toBeGreaterThan(0);
    const next = await fixture.client.runDirectChat({
      chatId, content: 'Synthetic after restart', agent: fixture.directAgents.anthropic,
    });
    expect(await fixture.client.waitForTurnTerminal(chatId, next.turnId)).toMatchObject({ type: 'agent-run-finished' });
  });
}, 60_000);

async function waitFor(condition: () => Promise<boolean>, label: string): Promise<void> {
  const deadline = Date.now() + 10_000;
  while (!await condition()) {
    if (Date.now() > deadline) throw new Error(`Timed out waiting for ${label}`);
    await Bun.sleep(20);
  }
}

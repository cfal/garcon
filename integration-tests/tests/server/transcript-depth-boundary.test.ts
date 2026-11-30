import { expect, test } from 'bun:test';
import { join } from 'node:path';
import { ToolResultMessage } from '../../../common/chat-types.js';
import type { TranscriptMessage } from '../../../common/chat-view.js';
import type { JsonValue } from '../../../common/json.js';
import { TranscriptLedgerStore } from '../../../server/controller/ledger/store.js';
import { runCli, withCliFixture } from '../../support/cli-fixture.js';

const LEAF = 'synthetic depth limit leaf';
const DEPTH = 3_072;
const AT = '2026-01-01T00:00:00.000Z';

function expectDepthLimitResult(message: { type?: string; content?: unknown } | undefined): void {
  expect(message?.type).toBe('tool-result');
  let node = (message?.content as { nested?: JsonValue } | undefined)?.nested;
  for (let i = 0; i < DEPTH - 3; i += 1) {
    if (!Array.isArray(node) || node.length !== 1) throw new Error(`Missing array at level ${i}`);
    node = node[0];
  }
  expect(node).toBe(LEAF);
}

test('a row at the stored depth limit reaches page, socket, CLI, share and export readers', async () => {
  await withCliFixture('transcript-depth-boundary', async fixture => {
    const chatId = fixture.newChatId();
    const turn = await fixture.client.startDirectChat({
      chatId,
      content: 'Synthetic depth boundary prompt',
      projectPath: fixture.executionDirs.project,
      agent: fixture.directAgents.openAi,
    });
    await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
    await fixture.restartGarcon({ beforeStart: async () => {
      const store = new TranscriptLedgerStore(join(fixture.dirs.workspace, 'transcript-ledgers'));
      try {
        const view = store.currentView(chatId);
        if (!view) throw new Error('Missing synthetic transcript');
        let nested: JsonValue = LEAF;
        // The stored payload, message, and content object account for the other levels.
        for (let i = 0; i < DEPTH - 3; i += 1) nested = [nested];
        store.append(chatId, view.viewId, [{
          kind: 'provider-row',
          at: AT,
          message: new ToolResultMessage(AT, 'synthetic-tool', { nested }, false),
        }]);
      } finally {
        store.close();
      }
    } });

    const page = await fixture.client.getMessages(chatId, { limit: 1 });
    expectDepthLimitResult(page.messages[0]?.message);
    const replay = await fixture.client.subscribe(chatId, page.transcriptViewId, page.lastOrdinal - 1);
    expectDepthLimitResult(replay.messages[0]?.message);

    const read = await runCli(fixture, ['read', chatId, String(page.lastOrdinal), '--include', 'tool-results', '--json']);
    expect(read.stderr).toBe('');
    expect(read.exitCode).toBe(0);
    const cliPage = JSON.parse(read.stdout) as { anchorOrdinal: number; messages: TranscriptMessage[] };
    expect(cliPage.anchorOrdinal).toBe(page.lastOrdinal);
    expectDepthLimitResult(cliPage.messages.find(entry => entry.ordinal === page.lastOrdinal)?.message);

    const share = await fixture.client.post<{ shareToken: string }>('/api/v1/chats/share', { chatId });
    const publicPage = await fixture.client.get<{ snapshot: { messages: { type?: string; content?: unknown }[] } }>(
      `/api/v1/shared?token=${encodeURIComponent(share.shareToken)}&limit=1`,
    );
    expectDepthLimitResult(publicPage.snapshot.messages[0]);

    const exported = await runCli(fixture, ['export', chatId, '--format', 'xml']);
    expect(exported.stderr).toBe('');
    expect(exported.exitCode).toBe(0);
    expect(exported.stdout).toContain(LEAF);
  });
}, 60_000);

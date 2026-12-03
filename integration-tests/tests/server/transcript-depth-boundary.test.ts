import { expect, test } from 'bun:test';
import { join } from 'node:path';
import type { ChatSnapshotResponse } from '../../../contract/chat-snapshot.js';
import { ToolResultMessage } from '../../../contract/chat-types.js';
import type { TranscriptMessage } from '../../../contract/chat-view.js';
import type { JsonValue } from '../../../contract/json.js';
import { isCompleteTranscriptAnchorResponse, parseTranscriptAnchorResponse } from '../../../contract/transcript-anchor-page.js';
import { TranscriptLedgerStore } from '../../../legacy/server/controller/ledger/store.js';
import { runCli, withCliFixture, type IntegrationFixture } from '../../support/cli-fixture.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import { captureFixtureSettingsBeforeRestart } from '../../support/startup-preferences-barrier.js';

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

async function seedDepthLimitChats(fixture: IntegrationFixture, count: number): Promise<string[]> {
  const chatIds: string[] = [];
  for (let i = 0; i < count; i += 1) {
    const chatId = fixture.newChatId();
    chatIds.push(chatId);
    const turn = await fixture.client.startDirectChat({
      chatId,
      content: 'Synthetic depth boundary prompt',
      projectPath: fixture.executionDirs.project,
      agent: fixture.directAgents.openAi,
    });
    await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
  }
  await captureFixtureSettingsBeforeRestart(fixture.client);
  await fixture.restartGarcon({ beforeStart: async () => {
    const store = new TranscriptLedgerStore(join(fixture.dirs.workspace, 'transcript-ledgers'));
    try {
      for (const chatId of chatIds) {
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
      }
    } finally {
      store.close();
    }
  } });
  return chatIds;
}

test('a row at the stored depth limit reaches page, socket, CLI, share and export readers', async () => {
  await withCliFixture('transcript-depth-boundary', async fixture => {
    const [chatId] = await seedDepthLimitChats(fixture, 1);
    if (!chatId) throw new Error('Missing depth-limit chat');

    const page = await fixture.client.getMessages(chatId, { limit: 1 });
    expectDepthLimitResult(page.messages[0]?.message);
    const request = { chatId, direction: 'backward', anchorsRemaining: 1 } as const;
    const combined = parseTranscriptAnchorResponse(
      request, await fixture.client.post<unknown>('/api/v1/chats/combined-messages', request),
    );
    if (!isCompleteTranscriptAnchorResponse(combined)) throw new Error('Synthetic history is unavailable');
    expectDepthLimitResult(combined.messages.find(entry => entry.ordinal === page.lastOrdinal)?.message);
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

for (const executionBackend of remoteBackendsForTrace()) {
  test(`a depth-limit snapshot reaches status and both resume paths through the executor CLI (${executionBackend})`, async () => {
    await withCliFixture(`transcript-depth-gateway-${executionBackend}`, async fixture => {
      // Each submission must read the limit row before it can append any new rows.
      const [synchronousChat, asynchronousChat] = await seedDepthLimitChats(fixture, 2);
      if (!synchronousChat || !asynchronousChat) throw new Error('Missing depth-limit chats');
      const status = await runCli(fixture, ['status', synchronousChat, '--messages', '1', '--json'], 'executor');
      expect(status.stderr).toBe('');
      expect(status.exitCode).toBe(0);
      const { chat, transcript } = JSON.parse(status.stdout) as ChatSnapshotResponse;
      expect(chat.executorId).toBe(fixture.client.executorId);
      if (transcript.availability !== 'available') throw new Error('Synthetic history is unavailable');
      expectDepthLimitResult(transcript.messages[0]?.message);

      const resumed = await runCli(fixture, ['resume', synchronousChat, 'Synthetic synchronous resume'], 'executor');
      expect(resumed.exitCode, resumed.stderr).toBe(0);
      expect(resumed.stdout).toContain('echo:Synthetic synchronous resume');

      const asyncCursor = fixture.client.markEvents();
      const run = await runCli(fixture, ['resume-async', asynchronousChat, '--json', 'Synthetic asynchronous run'], 'executor');
      expect(run.stderr).toBe('');
      expect(run.exitCode).toBe(0);
      const { receipt } = JSON.parse(run.stdout) as { receipt: { chatId: string; turnId: string } };
      expect(receipt.chatId).toBe(asynchronousChat);
      const terminal = await fixture.client.waitForTurnTerminal(asynchronousChat, receipt.turnId, { afterIndex: asyncCursor });
      expect(terminal.type).toBe('agent-run-finished');
    }, { executionBackend });
  }, 60_000);
}

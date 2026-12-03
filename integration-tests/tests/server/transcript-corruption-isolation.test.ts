import { describe, expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { TranscriptSearchStatusMessage } from '../../../contract/ws-events.js';
import { userContents } from '../../support/chat-assertions.js';
import { type GarconTestClient, UnavailableChatHistoryError } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { captureFixtureSettingsBeforeRestart } from '../../support/startup-preferences-barrier.js';

function waitForIndexedAppend(client: GarconTestClient, afterIndex: number, append: string) {
  let rebuilding = false;
  return client.waitForEvent((message): message is TranscriptSearchStatusMessage => {
    if (message.type !== 'transcript-search-status') return false;
    const { phase, chats, queuedJobs, resync } = message.status;
    if (resync !== null || chats.total !== 2 || chats.indexed !== 1 || chats.failed !== 1
      || chats.pending !== 0 || chats.unindexed !== 0) return false;
    if (phase === 'rebuilding' && queuedJobs > 0) rebuilding = true;
    return rebuilding && phase === 'degraded' && queuedJobs === 0;
  }, `${append} search status (rebuilding then degraded, 0 jobs, 1 indexed and 1 failed)`, { afterIndex });
}

describe('transcript corruption isolation', () => {
  test('[TLV5-L11.01-SERVER-01] fences only the chat whose SQLite ledger is corrupt', async () => {
    await withIntegrationFixture('transcript-corruption-isolation', async (fixture) => {
      const corruptChatId = fixture.newChatId();
      const healthyChatId = fixture.newChatId();
      for (const [chatId, content] of [
        [corruptChatId, 'corrupt-ledger-chat'],
        [healthyChatId, 'healthy-ledger-chat'],
      ] as const) {
        const turn = await fixture.client.startDirectChat({
          chatId,
          content,
          projectPath: fixture.dirs.project,
          agent: fixture.directAgents.openAi,
        });
        await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
      }
      const searchSettings = await fixture.client.updateSettings({
        features: { transcriptSearch: { enabled: true } },
      });
      expect(searchSettings.settings.features.transcriptSearch.enabled).toBe(true);
      const searchRequest = { query: 'healthy-ledger-chat', chatIds: [corruptChatId, healthyChatId] };
      await fixture.client.waitForChatSearch(searchRequest, ({ index }) =>
        index.pendingChatCount === 0 && index.indexedChatCount === 2);

      await captureFixtureSettingsBeforeRestart(fixture.client);
      await fixture.restartGarcon({
        observeStartupEvents: true,
        beforeConnect: process.env.GARCON_TEST_TRACE_DIR ? async (client) => {
          // Wait for the restarted catalog to finish, not the initial degraded phase.
          await client.waitForSearchPhase(['degraded'], {
            timeoutMs: 10_000,
            trace: 'omit',
            matches: ({ chats, queuedJobs, resync }) =>
              chats.failed === 1 && chats.indexed === 1 && chats.pending === 0 && queuedJobs === 0 && resync === null,
          });
        } : undefined,
        beforeStart: () => writeFile(
          join(
            fixture.dirs.workspace,
            'transcript-ledgers',
            corruptChatId,
            'ledger.sqlite',
          ),
          'not a sqlite database',
        ),
      });

      let corruptHistory: unknown;
      try {
        await fixture.client.getMessages(corruptChatId);
      } catch (error) {
        corruptHistory = error;
      }
      expect(corruptHistory).toBeInstanceOf(UnavailableChatHistoryError);
      expect(corruptHistory).toMatchObject({
        chatId: corruptChatId,
        historyState: {
          kind: 'degraded',
          errorCode: 'LEDGER_FENCED',
          retryable: false,
        },
      });

      expect(userContents((await fixture.client.getMessages(healthyChatId)).messages)).toEqual([
        'healthy-ledger-chat',
      ]);
      const search = await fixture.client.waitForChatSearch(searchRequest, ({ index }) =>
        index.pendingChatCount === 0 && index.failedChatCount === 1 && index.indexedChatCount === 1);
      expect(search.results.map((result) => result.chatId)).toEqual([healthyChatId]);
      expect(search.index).toEqual({
        indexedChatCount: 1,
        pendingChatCount: 0,
        failedChatCount: 1,
        unindexedChatCount: 0,
        unsupportedChatCount: 0,
        resultsTruncated: false,
        failedChats: [{
          chatId: corruptChatId,
          transcriptViewId: null,
          stage: 'ledger',
          errorCode: expect.stringMatching(/^(?:SQLITE_[A-Z0-9_]+|LEDGER_FENCED)$/u),
          indexedThroughOrdinal: null,
          targetThroughOrdinal: null,
          recovery: 'source-required',
        }],
        failedChatsOmittedCount: 0,
      });
      const content = 'healthy-after-corruption';
      const reply = fixture.fakeProviders.openAi.holdNext({ lastUserText: content });
      const inputCursor = fixture.client.markEvents();
      const healthyTurn = await fixture.client.runDirectChat({
        chatId: healthyChatId,
        content,
        agent: fixture.directAgents.openAi,
      });
      let replyCursor: number;
      try {
        await reply.received;
        // The reply needs its own search phase edge even if the input indexes slowly.
        await waitForIndexedAppend(fixture.client, inputCursor, 'healthy input append');
        replyCursor = fixture.client.markEvents();
      } finally {
        reply.releaseEcho();
      }
      const terminal = await fixture.client.waitForTurnTerminal(healthyChatId, healthyTurn.turnId);
      expect(terminal.type).toBe('agent-run-finished');
      expect(userContents((await fixture.client.getMessages(healthyChatId)).messages)).toEqual([
        'healthy-ledger-chat',
        content,
      ]);
      await waitForIndexedAppend(fixture.client, replyCursor, 'healthy reply append');
    }, { executorReadiness: 'primary-and-bulk' });
  });

  test('bounds failed-chat search details while preserving the complete failure count', async () => {
    await withIntegrationFixture('transcript-search-bounded-failures', async (fixture) => {
      const chatIds = Array.from({ length: 22 }, () => fixture.newChatId()).sort();
      for (const [index, chatId] of chatIds.entries()) {
        const turn = await fixture.client.startDirectChat({
          chatId,
          content: `synthetic-search-failure-${index}`,
          projectPath: fixture.dirs.project,
          agent: fixture.directAgents.openAi,
        });
        await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
      }
      await fixture.client.updateSettings({
        features: { transcriptSearch: { enabled: true } },
      });
      await fixture.client.waitForChatSearch(
        { query: 'synthetic-search-failure', chatIds },
        (response) => response.index.pendingChatCount === 0
          && response.index.indexedChatCount === chatIds.length,
      );

      await captureFixtureSettingsBeforeRestart(fixture.client);
      await fixture.restartGarcon({
        observeStartupEvents: true,
        beforeStart: () => Promise.all(chatIds.map((chatId) => writeFile(
          join(fixture.dirs.workspace, 'transcript-ledgers', chatId, 'ledger.sqlite'),
          'not a sqlite database',
        ))).then(() => undefined),
      });

      const search = await fixture.client.waitForChatSearch(
        { query: 'synthetic-search-failure', chatIds },
        (response) => response.index.pendingChatCount === 0
          && response.index.failedChatCount === chatIds.length,
      );
      expect(search.index.failedChatCount).toBe(22);
      expect(search.index.failedChats).toHaveLength(20);
      expect(search.index.failedChatsOmittedCount).toBe(2);
      expect(search.index.failedChats.map((failure) => failure.chatId))
        .toEqual(chatIds.slice(0, 20));
      expect(search.index.failedChats).toEqual(chatIds.slice(0, 20).map((chatId) => ({
        chatId,
        transcriptViewId: null,
        stage: 'ledger',
        errorCode: expect.stringMatching(/^(?:SQLITE_[A-Z0-9_]+|LEDGER_FENCED)$/u),
        indexedThroughOrdinal: null,
        targetThroughOrdinal: null,
        recovery: 'source-required',
      })));
      if (process.env.GARCON_TEST_TRACE_DIR) await fixture.client.ping({ trace: 'omit' });
    }, { executorReadiness: 'primary-and-bulk' });
  }, 120_000);
});

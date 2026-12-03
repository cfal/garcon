import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { userContents } from '../../support/chat-assertions.js';
import { codexLedgerPath, codexRowValue, readCodexLedger, readCodexLedgerViewId } from '../../support/codex-ledger-probe.js';
import {
  codexAssistantMessage,
  codexExecCommandCall,
} from '../../support/fake-codex-model.js';
import { GarconApiError } from '../../support/garcon-client.js';
import {
  type IntegrationFixture,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import {
  LIVE_TURN_TIMEOUT_MS,
  reloadUntilNativeAnswersAfter,
} from '../../support/live-agent.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import {
  startScriptedCodexTestEnvironment,
  type ScriptedCodexTestEnvironment,
} from '../../support/scripted-codex.js';

describe('scripted Codex fork while running', () => {
  let environment: ScriptedCodexTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedCodexTestEnvironment();
  });

  afterAll(async () => {
    await environment?.dispose();
  });

  test('forks streamed ledger points and rejects only a replaced view', async () => {
    if (!environment) throw new Error('Scripted Codex environment was not initialized.');
    const testEnvironment = environment;
    const prompt = `SCRIPTED_CODEX_FORK_PROMPT_${crypto.randomUUID().replaceAll('-', '')}`;
    const reply = `SCRIPTED_CODEX_FORK_REPLY_${crypto.randomUUID().replaceAll('-', '')}`;
    const command = 'sleep 5';
    testEnvironment.model.scriptTurn([codexExecCommandCall('call_sleep', command)]);
    const heldReply = testEnvironment.model.scriptHeldTurn([codexAssistantMessage(reply)]);

    await withIntegrationFixture('codex-scripted-fork-running', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const request = liveCodexStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      });
      const turn = await fixture.client.startChat(request);
      await fixture.client.waitForProcessing(sourceChatId, true, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      await heldReply.requested;
      const toolBatch = await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === sourceChatId
          && event.messages.some(row => row.message.type === 'bash-tool-use'),
        `${sourceChatId} streamed tool batch`,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      const streamedTools = toolBatch.messages.filter(row => row.message.type === 'bash-tool-use');
      expect(streamedTools).toHaveLength(1);
      const streamedBash = { transcriptViewId: toolBatch.transcriptViewId, ordinal: streamedTools[0]!.ordinal };
      const beforeReply = await fixture.client.getMessages(sourceChatId);
      expect(beforeReply.transcriptViewId).toBe(streamedBash.transcriptViewId);
      expect(beforeReply.messages.filter(row => row.ordinal === streamedBash.ordinal)).toEqual(streamedTools);
      expect(streamedTools[0]!.message).toMatchObject({ type: 'bash-tool-use', command });
      expect(beforeReply.messages.filter(({ message }) => message.type === 'user-message'
        && message.metadata?.clientMessageId === request.clientMessageId))
        .toMatchObject([{ message: { type: 'user-message', content: prompt } }]);
      expect(testEnvironment.model.requests()).toHaveLength(2);

      try {
        const wholeForkId = fixture.newChatId();
        await fixture.client.forkChat({ sourceChatId, chatId: wholeForkId });
        await expectForkRows(fixture, wholeForkId, prompt, []);

        // A point inside the running turn names an in-progress turn, which the
        // app-server refuses; without consent that surfaces as the typed refusal
        // instead of a quiet session-less fork.
        const streamedForkId = fixture.newChatId();
        await expectForkRefusal(fixture.client.forkChat({
          sourceChatId,
          chatId: streamedForkId,
          upToOrdinal: streamedBash.ordinal,
          transcriptViewId: streamedBash.transcriptViewId,
        }), 'TRANSCRIPT_NOT_YET_PERSISTED');

        // Carryover remains complete when the user consents to a handoff fork at
        // the same in-flight provider position.
        await fixture.client.forkChat({
          sourceChatId,
          chatId: streamedForkId,
          upToOrdinal: streamedBash.ordinal,
          transcriptViewId: streamedBash.transcriptViewId,
          allowHandoffFork: true,
        });
        await expectForkRows(fixture, streamedForkId, prompt, [], [command]);
      } finally {
        heldReply.release();
      }

      expect((await fixture.client.waitForTurnTerminal(sourceChatId, turn.turnId, {
        afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-finished');
      const afterReply = await fixture.client.getMessages(sourceChatId);
      expect(afterReply.transcriptViewId).toBe(beforeReply.transcriptViewId);
      const finalRows = afterReply.messages.filter(row => row.ordinal > beforeReply.lastOrdinal);
      expect(finalRows).toMatchObject([{ message: { type: 'assistant-message', content: reply } }]);
      const events = fixture.client.eventsSince(cursor);
      const publication = events.findIndex(event => event.type === 'chat-messages' && event.chatId === sourceChatId
        && event.transcriptViewId === afterReply.transcriptViewId
        && event.messages.some(row => row.ordinal === finalRows[0]!.ordinal));
      expect(publication).toBeGreaterThan(events.indexOf(toolBatch));
      expect(events.findIndex((event, index) => index > publication && event.type === 'chat-processing-updated'
        && event.chatId === sourceChatId && event.phase === null)).toBeGreaterThan(publication);
      expect(events.findIndex(event => event.type === 'agent-run-finished'
        && event.chatId === sourceChatId && event.turnId === turn.turnId)).toBeGreaterThan(publication);
      const persisted = await reloadUntilNativeAnswersAfter(fixture, sourceChatId, 0);
      const persistedTools = readCodexLedger(codexLedgerPath(fixture.dirs.workspace, sourceChatId))
        .filter(row => row.kind === 'provider-row' && codexRowValue(row).type === 'bash-tool-use');
      expect(persistedTools).toHaveLength(1);
      const persistedBash = persistedTools[0]!;
      expect(persisted.messages.filter(row => row.ordinal === persistedBash.ordinal))
        .toMatchObject([{ message: { type: 'bash-tool-use', command } }]);
      expect(persisted.transcriptViewId).not.toBe(streamedBash.transcriptViewId);

      await expectForkRefusal(fixture.client.forkChat({
        sourceChatId,
        chatId: fixture.newChatId(),
        upToOrdinal: persistedBash.ordinal,
        transcriptViewId: streamedBash.transcriptViewId,
      }), 'STALE_TRANSCRIPT_VIEW');

      // The settled turn forks natively at turn granularity: the app-server keeps the
      // whole turn named by the anchor, so the reply lands in the fork even though the
      // anchor row itself is the bash call.
      const recoveredForkId = fixture.newChatId();
      await fixture.client.forkChat({
        sourceChatId,
        chatId: recoveredForkId,
        upToOrdinal: persistedBash.ordinal,
        transcriptViewId: persisted.transcriptViewId,
      });
      await expectForkRows(fixture, recoveredForkId, prompt, [reply], [command]);
      const registry = JSON.parse(
        await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8'),
      ) as { sessions: Record<string, { agentSessionId?: string | null }> };
      expect(typeof registry.sessions[recoveredForkId]?.agentSessionId).toBe('string');
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      prepareWorkspace: testEnvironment.prepareWorkspace,
    });
  }, 120_000);
});

async function expectForkRows(
  fixture: IntegrationFixture,
  chatId: string,
  prompt: string,
  assistantPayloads: string[],
  commandPayloads?: string[],
): Promise<void> {
  const page = await fixture.client.getMessages(chatId);
  expect(page.chatId).toBe(chatId);
  const ledger = codexLedgerPath(fixture.dirs.workspace, chatId);
  const transcriptViewId = readCodexLedgerViewId(ledger);
  expect(page.transcriptViewId).toBe(transcriptViewId);
  const stored = readCodexLedger(ledger);
  const addresses = (rows: readonly { ordinal: number }[]) =>
    rows.map(({ ordinal }) => ({ chatId, transcriptViewId, ordinal }));
  const assistant = page.messages.filter(row => row.message.type === 'assistant-message');
  expect(addresses(assistant)).toEqual(addresses(
    stored.filter(row => row.kind === 'provider-row' && codexRowValue(row).type === 'assistant-message'),
  ));
  expect(assistant.map(row => row.message)).toMatchObject(
    assistantPayloads.map(content => ({ type: 'assistant-message', content })),
  );
  expect(userContents(page.messages)).toEqual([prompt]);
  if (commandPayloads) {
    const commands = page.messages.filter(row => row.message.type === 'bash-tool-use');
    expect(addresses(commands)).toEqual(addresses(
      stored.filter(row => row.kind === 'provider-row' && codexRowValue(row).type === 'bash-tool-use'),
    ));
    expect(commands.map(row => row.message)).toMatchObject(
      commandPayloads.map(command => ({ type: 'bash-tool-use', command })),
    );
  }
}


async function expectForkRefusal(
  promise: Promise<unknown>,
  errorCode: 'STALE_TRANSCRIPT_VIEW' | 'TRANSCRIPT_NOT_YET_PERSISTED',
): Promise<void> {
  let failure: unknown;
  try {
    await promise;
  } catch (error) {
    failure = error;
  }
  expect(failure).toBeInstanceOf(GarconApiError);
  expect(failure).toMatchObject({
    status: 409,
    body: {
      errorCode,
      retryable: true,
    },
  });
}

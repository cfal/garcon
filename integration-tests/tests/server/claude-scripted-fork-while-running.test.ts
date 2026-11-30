import { afterAll, afterEach, beforeAll, describe, expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { assistantContents, messagesOfType, userContents } from '../../support/chat-assertions.js';
import {
  claudeText,
  claudeToolUse,
} from '../../support/fake-claude-model.js';
import {
  expectTranscriptNotYetPersisted,
  forkAtMessageWhenPersisted,
  forkWhenTranscriptPersists,
} from '../../support/fork-test-support.js';
import {
  type IntegrationFixture,
  withIntegrationFixture,
} from '../../support/integration-fixture.js';
import {
  LIVE_TURN_TIMEOUT_MS,
  POLL_INTERVAL_MS,
  reloadUntilNativeAnswersAfter,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  startScriptedClaudeTestEnvironment,
  type ScriptedClaudeTestEnvironment,
} from '../../support/scripted-claude.js';

describe('scripted Claude fork while running', () => {
  let environment: ScriptedClaudeTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedClaudeTestEnvironment();
  });

  afterAll(() => {
    environment?.dispose();
  });

  afterEach(() => {
    environment?.model.reset();
  });

  test('[TLV5-FORK.01-CLAUDE-SCRIPTED-01] refuses a missing exact native anchor without falling back to an older row', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model, serverEnvironment } = environment;
    const prompt = 'SCRIPTED_CLAUDE_FORK_EXACT_ANCHOR_PROMPT';
    const reply = 'SCRIPTED_CLAUDE_FORK_EXACT_ANCHOR_REPLY';
    const modelCursor = model.markRequests();
    model.scriptTurn([claudeText(reply)]);

    await withIntegrationFixture('claude-scripted-exact-fork-anchor', async (fixture) => {
      const { client, dirs, executionDirs } = fixture;
      const sourceChatId = fixture.newChatId();
      const cursor = client.markEvents();
      const turn = await client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId, projectPath: executionDirs.project, command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({ fixture, chatId: sourceChatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      const source = await client.getMessages(sourceChatId);
      const anchor = source.messages.find(({ message }) =>
        message.type === 'assistant-message' && message.content === reply);
      if (!anchor) throw new Error('The pinned Claude reply was not committed.');
      const binding = await waitForPersistedNativeSession({ directories: dirs, chatId: sourceChatId, agentId: 'claude' });
      const path = binding.nativeSession?.value.path;
      if (typeof path !== 'string') throw new Error('Claude did not establish a native history file.');

      let complete = '';
      await fixture.restartGarcon({ beforeStart: async () => {
        complete = await readFile(path, 'utf8');
        const lines = complete.split('\n');
        const replyLine = lines.findIndex((line) => line.includes(reply));
        expect(replyLine).toBeGreaterThan(0);
        const prefix = lines.slice(0, replyLine).join('\n') + '\n';
        expect(prefix).toContain(prompt);
        await writeFile(path, prefix, 'utf8');
      } });

      const chatId = fixture.newChatId();
      const request = { sourceChatId, chatId, transcriptViewId: source.transcriptViewId, upToOrdinal: anchor.ordinal };
      try {
        await expectTranscriptNotYetPersisted(fixture.client.forkChat(request));
        expect(await rejectionOf(fixture.client.getMessages(chatId))).toMatchObject({ status: 404 });
        const unchanged = await fixture.client.getMessages(sourceChatId);
        expect(unchanged.transcriptViewId).toBe(source.transcriptViewId);
        expect(unchanged.messages).toEqual(source.messages);
      } finally {
        await writeFile(path, complete, 'utf8');
      }
      await fixture.client.forkChat(request);
      const child = await fixture.client.getMessages(chatId);
      expect(userContents(child.messages)).toEqual([prompt]);
      expect(assistantContents(child.messages)).toEqual([reply]);
      expect(model.requestsSince(modelCursor)).toHaveLength(1);
      model.assertSettled();
    }, { serverEnvironment });
  }, 60_000);

  test('forks streamed ledger points during a gated turn and after settlement', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const prompt = `SCRIPTED_CLAUDE_FORK_PROMPT_${crypto.randomUUID().replaceAll('-', '')}`;
    const reply = `SCRIPTED_CLAUDE_FORK_REPLY_${crypto.randomUUID().replaceAll('-', '')}`;
    const command = 'while [ ! -f fork-release ]; do sleep 0.05; done';
    const modelCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptTurn([
      claudeToolUse('toolu_scripted_sleep', 'Bash', { command }),
    ]);
    testEnvironment.model.scriptTurn([claudeText(reply)]);

    await withIntegrationFixture('claude-scripted-fork-running', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(liveClaudeStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.dirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      await fixture.client.waitForProcessing(sourceChatId, true, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      const streamedBash = await waitForBash(fixture, sourceChatId, command);
      expect(testEnvironment.model.requestsSince(modelCursor)).toHaveLength(1);

      const wholeForkId = fixture.newChatId();
      const streamedForkId = fixture.newChatId();
      try {
        await forkWhenTranscriptPersists(fixture, sourceChatId, wholeForkId);
        const wholeFork = await fixture.client.getMessages(wholeForkId);
        expect(userContents(wholeFork.messages)).toEqual([prompt]);
        expect(messagesOfType(wholeFork.messages, 'assistant-message')
          .some((message) => message.content.includes(reply))).toBe(false);

        await forkAtMessageWhenPersisted(fixture, sourceChatId, streamedForkId, streamedBash.ordinal);
        const streamedFork = await fixture.client.getMessages(streamedForkId);
        expect(userContents(streamedFork.messages)).toEqual([prompt]);
        expect(messagesOfType(streamedFork.messages, 'bash-tool-use')
          .some((message) => message.command === command)).toBe(true);
        expect(messagesOfType(streamedFork.messages, 'assistant-message')
          .some((message) => message.content.includes(reply))).toBe(false);
        expect(testEnvironment.model.requestsSince(modelCursor)).toHaveLength(1);
      } finally {
        await writeFile(join(fixture.dirs.project, 'fork-release'), 'release', 'utf8');
      }

      await waitForVisibleResponse({
        fixture,
        chatId: sourceChatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      const persisted = await reloadUntilNativeAnswersAfter(fixture, sourceChatId, 0);
      const persistedBash = persisted.messages.find((entry) =>
        entry.message.type === 'bash-tool-use' && entry.message.command === command);
      if (!persistedBash) throw new Error('Claude did not persist the scripted command.');

      const recoveredForkId = fixture.newChatId();
      await forkAtMessageWhenPersisted(fixture, sourceChatId, recoveredForkId, persistedBash.ordinal);
      const recovered = await fixture.client.getMessages(recoveredForkId);
      expect(userContents(recovered.messages)).toEqual([prompt]);
      expect(messagesOfType(recovered.messages, 'bash-tool-use')
        .some((message) => message.command === command)).toBe(true);
      expect(messagesOfType(recovered.messages, 'assistant-message')
        .some((message) => message.content.includes(reply))).toBe(false);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
    });
  }, 120_000);
});

async function waitForBash(
  fixture: IntegrationFixture,
  chatId: string,
  command: string,
): Promise<{ ordinal: number }> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    const page = await fixture.client.getMessages(chatId);
    const bash = page.messages.find((entry) =>
      entry.message.type === 'bash-tool-use' && entry.message.command === command);
    if (bash) return bash;
    await Bun.sleep(POLL_INTERVAL_MS);
  }
  throw new Error(`Claude never rendered ${command}.`);
}

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { readdir } from 'node:fs/promises';
import { join } from 'node:path';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import { fxProbeFixtureOptions } from '../../support/fx-acp-probe.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { waitForVisibleResponse } from '../../support/live-agent.js';
import { waitForPersistedChat } from '../../support/persisted-chat.js';
import {
  FX_BINARY,
  fxNativeSession,
  scriptedFxRunRequest,
  scriptedFxStartRequest,
  startScriptedFxTestEnvironment,
  type ScriptedFxTestEnvironment,
} from '../../support/scripted-fx.js';

const TURN_TIMEOUT_MS = 120_000;

let environment: ScriptedFxTestEnvironment | undefined;

describe.skipIf(!FX_BINARY)('scripted fx handoff forks', () => {
  beforeEach(() => {
    environment = startScriptedFxTestEnvironment();
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test.each(['whole', 'point'] as const)('%s fork stays ledger-only and never invokes the native fork command', async (kind) => {
    if (!environment) throw new Error('Scripted fx environment was not started.');
    const testEnvironment = environment;
    const firstPrompt = `SCRIPTED_FX_${kind}_FIRST_PROMPT_${crypto.randomUUID()}`;
    const firstReply = `SCRIPTED_FX_${kind}_FIRST_REPLY_${crypto.randomUUID()}`;
    const secondPrompt = `SCRIPTED_FX_${kind}_SECOND_PROMPT_${crypto.randomUUID()}`;
    const secondReply = `SCRIPTED_FX_${kind}_SECOND_REPLY_${crypto.randomUUID()}`;
    testEnvironment.model.scriptTurn([chatCompletionsText(firstReply)]);
    testEnvironment.model.scriptTurn([chatCompletionsText(secondReply)]);

    await withIntegrationFixture(`fx-scripted-handoff-${kind}`, async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedFxStartRequest({
        chatId: sourceChatId, projectPath: fixture.executionDirs.project, command: firstPrompt,
      }));
      await waitForVisibleResponse({
        fixture, chatId: sourceChatId, turnId: first.turnId, marker: firstReply, afterIndex: firstCursor,
      });
      const secondCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(scriptedFxRunRequest({
        chatId: sourceChatId, command: secondPrompt,
      }));
      await waitForVisibleResponse({
        fixture, chatId: sourceChatId, turnId: second.turnId, marker: secondReply, afterIndex: secondCursor,
      });
      const source = await fixture.client.getMessages(sourceChatId);
      const sourceNative = await fxNativeSession(fixture, sourceChatId);
      const nativeRoot = join(fixture.executionDirs.home, '.fx', 'sessions', 'v2');
      expect(await nativeSessionIds(nativeRoot)).toEqual([sourceNative.agentSessionId]);

      const chatId = fixture.newChatId();
      const request = {
        sourceChatId,
        chatId,
        clientRequestId: crypto.randomUUID(),
        ...(kind === 'point' ? {
          transcriptViewId: source.transcriptViewId,
          upToOrdinal: source.messages.find(entry => entry.message.type === 'assistant-message'
            && entry.message.content === firstReply)?.ordinal,
        } : {}),
      };
      if (kind === 'point') expect(request.upToOrdinal).toBeDefined();
      const forked = await fixture.client.forkChat(request);
      expect(forked.chat.id).toBe(chatId);
      expect(forked.chat.executorId ?? 'local').toBe(fixture.client.executorId);
      expect((await fixture.client.forkChat(request)).chat.id).toBe(chatId);

      const target = await fixture.client.getMessages(chatId);
      expect(userContents(target.messages)).toEqual(kind === 'whole'
        ? [firstPrompt, secondPrompt]
        : [firstPrompt]);
      expect(assistantContents(target.messages)).toEqual(kind === 'whole'
        ? [firstReply, secondReply]
        : [firstReply]);
      const binding = await waitForPersistedChat({
        directories: fixture.dirs,
        chatId,
        select: chat => chat,
        timeoutMessage: `Handoff fork ${chatId} was not registered.`,
      });
      expect(binding.agentSessionId).toBeNull();
      expect(binding.nativeSession).toBeNull();
      expect(binding.nativeSeedReceipt).toBeNull();
      expect(await nativeSessionIds(nativeRoot)).toEqual([sourceNative.agentSessionId]);
      expect(await Bun.file(join(fixture.executionDirs.home, 'fork-command')).exists()).toBe(false);
      expect(await fixture.client.getMessages(sourceChatId)).toEqual(source);
      expect(testEnvironment.model.requests()).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, fxProbeFixtureOptions(testEnvironment.fixtureOptions, FX_BINARY));
  }, TURN_TIMEOUT_MS);
});

async function nativeSessionIds(nativeRoot: string): Promise<string[]> {
  return (await readdir(nativeRoot, { withFileTypes: true }))
    .filter(entry => entry.isDirectory() && entry.name !== '.tmp')
    .map(entry => entry.name)
    .toSorted();
}

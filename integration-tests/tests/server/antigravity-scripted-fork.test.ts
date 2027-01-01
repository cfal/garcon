import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import type { TranscriptMessage } from '../../../contract/chat-view.js';
import {
  assistantContents,
  messagesOfType,
  userContents,
} from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import { geminiFunctionCall, geminiText } from '../../support/fake-gemini-model.js';
import { forkAfterSourceSettles, forkAtMessageWhenPersisted } from '../../support/fork-test-support.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS } from '../../support/live-agent.js';
import { waitForPersistedChat } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  ANTIGRAVITY_BINARY,
  antigravityAgentSessionId,
  scriptedAntigravityRunRequest,
  scriptedAntigravityStartRequest,
  startScriptedAntigravityTestEnvironment,
  type ScriptedAntigravityTestEnvironment,
} from '../../support/scripted-antigravity.js';
import {
  antigravityLedgerProbeOptions,
  antigravityObservations,
  watchAntigravityLedger,
} from '../../support/antigravity-ledger-probe.js';
import { startAndObserveStartupPreferences } from '../../support/startup-preferences-barrier.js';

const TIMEOUT_MS = 120_000;

let environment: ScriptedAntigravityTestEnvironment | undefined;

beforeEach(() => {
  environment = startScriptedAntigravityTestEnvironment();
});

afterEach(() => {
  environment?.dispose();
  environment = undefined;
});

function requireEnvironment(): ScriptedAntigravityTestEnvironment {
  if (!environment) throw new Error('Scripted Antigravity environment was not started.');
  return environment;
}

function withScriptedAntigravity() {
  const current = requireEnvironment();
  return { serverEnvironment: current.serverEnvironment, prepareWorkspace: current.prepareWorkspace };
}

function marker(name: string): string {
  return `${name}_${crypto.randomUUID().slice(0, 8)}`;
}

async function twoTurnChat(
  fixture: IntegrationFixture,
  firstPrompt: string,
  firstReply: string,
  secondPrompt: string,
  secondReply: string,
): Promise<string> {
  const model = requireEnvironment().model;
  model.scriptTurn([geminiText(firstReply)]);
  model.scriptTurn([geminiText(secondReply)]);
  const chatId = fixture.newChatId();
  const firstCursor = fixture.client.markEvents();
  const first = await startAndObserveStartupPreferences(fixture.client, scriptedAntigravityStartRequest({
    chatId,
    projectPath: fixture.executionDirs.project,
    command: firstPrompt,
  }));
  expect((await fixture.client.waitForTurnTerminal(chatId, first.turnId, {
    afterIndex: firstCursor,
    timeoutMs: LIVE_TURN_TIMEOUT_MS,
  })).type).toBe('agent-run-finished');
  const secondCursor = fixture.client.markEvents();
  const second = await fixture.client.runChat(scriptedAntigravityRunRequest({
    chatId,
    command: secondPrompt,
  }));
  expect((await fixture.client.waitForTurnTerminal(chatId, second.turnId, {
    afterIndex: secondCursor,
    timeoutMs: LIVE_TURN_TIMEOUT_MS,
  })).type).toBe('agent-run-finished');
  return chatId;
}

describe.skipIf(!ANTIGRAVITY_BINARY || process.platform === 'win32')('scripted Antigravity native fork and reload', () => {
  test('forking at a user input requires consent and keeps the selected prompt', async () => {
    await withIntegrationFixture('antigravity-user-fork', async (fixture) => {
      const sourceChatId = await twoTurnChat(fixture, 'First prompt', 'First reply', 'Second prompt', 'Second reply');
      const source = await fixture.client.getMessages(sourceChatId);
      const selected = source.messages.find(({ message }) =>
        message.type === 'user-message' && message.content === 'Second prompt');
      if (!selected) throw new Error('Missing second user input');
      const point = {
        sourceChatId,
        chatId: fixture.newChatId(),
        transcriptViewId: source.transcriptViewId,
        upToOrdinal: selected.ordinal,
      };
      expect(await rejectionOf(fixture.client.forkChat(point))).toMatchObject({
        status: 409,
        body: { errorCode: 'TRANSCRIPT_NOT_YET_PERSISTED', retryable: true },
      });
      await fixture.client.forkChat({ ...point, allowHandoffFork: true });
      const fork = await fixture.client.getMessages(point.chatId);
      expect(userContents(fork.messages)).toEqual(['First prompt', 'Second prompt']);
      expect(assistantContents(fork.messages)).toEqual(['First reply']);
      requireEnvironment().model.assertSettled();
    }, withScriptedAntigravity());
  }, TIMEOUT_MS);

  test('whole native fork preserves both turns and resumes independently', async () => {
    const model = requireEnvironment().model;
    const firstPrompt = marker('WHOLE_FIRST_PROMPT');
    const firstReply = marker('WHOLE_FIRST_REPLY');
    const secondPrompt = marker('WHOLE_SECOND_PROMPT');
    const secondReply = marker('WHOLE_SECOND_REPLY');

    await withIntegrationFixture('antigravity-native-fork-whole', async (fixture) => {
      const sourceChatId = await twoTurnChat(
        fixture,
        firstPrompt,
        firstReply,
        secondPrompt,
        secondReply,
      );
      const sourceSessionId = await antigravityAgentSessionId(fixture, sourceChatId);
      const sourceBefore = await fixture.client.getMessages(sourceChatId);
      expect(userContents(sourceBefore.messages)).toEqual([firstPrompt, secondPrompt]);
      expect(assistantContents(sourceBefore.messages)).toEqual([firstReply, secondReply]);

      const forkChatId = fixture.newChatId();
      await forkAfterSourceSettles(fixture, sourceChatId, forkChatId);
      const fork = await fixture.client.getMessages(forkChatId);
      expect(userContents(fork.messages)).toEqual([firstPrompt, secondPrompt]);
      expect(assistantContents(fork.messages)).toEqual([firstReply, secondReply]);
      const forkSessionId = await antigravityAgentSessionId(fixture, forkChatId);
      expect(forkSessionId).not.toBe(sourceSessionId);

      const continuationPrompt = marker('WHOLE_CONTINUATION_PROMPT');
      const continuationReply = marker('WHOLE_CONTINUATION_REPLY');
      const cursor = model.markRequests();
      model.scriptTurn([geminiText(continuationReply)]);
      const continuation = await fixture.client.runChat(scriptedAntigravityRunRequest({
        chatId: forkChatId,
        command: continuationPrompt,
      }));
      expect((await fixture.client.waitForTurnTerminal(forkChatId, continuation.turnId, {
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-finished');
      const requests = model.requestsSince(cursor);
      expect(requests).toHaveLength(1);
      const userRequests = requests[0]!.userTexts.filter((text) => text.includes('<USER_REQUEST>'));
      expect(userRequests).toEqual([
        expect.stringContaining(firstPrompt),
        expect.stringContaining(secondPrompt),
        expect.stringContaining(continuationPrompt),
      ]);
      const body = JSON.stringify(requests[0]!.body);
      for (const included of [firstPrompt, firstReply, secondPrompt, secondReply, continuationPrompt]) {
        expect(body).toContain(included);
      }
      expect(assistantContents((await fixture.client.getMessages(forkChatId)).messages))
        .toEqual([firstReply, secondReply, continuationReply]);

      const sourceAfter = await fixture.client.getMessages(sourceChatId);
      expect(userContents(sourceAfter.messages)).toEqual([firstPrompt, secondPrompt]);
      expect(assistantContents(sourceAfter.messages)).toEqual([firstReply, secondReply]);
      expect(await antigravityAgentSessionId(fixture, sourceChatId)).toBe(sourceSessionId);
      model.assertSettled();
    }, withScriptedAntigravity());
  }, TIMEOUT_MS);

  test('reloads native history through session/load after process loss and keeps tool-use pairing', async () => {
    const env = requireEnvironment();
    const model = env.model;
    const prompt = marker('RELOAD_PROMPT');
    const reply = marker('RELOAD_REPLY');
    const output = marker('RELOAD_OUTPUT');
    const command = `printf %s ${output} > reload-output.txt && cat reload-output.txt`;
    model.scriptTurn([
      geminiFunctionCall('reload-command', 'run_command', {
        CommandLine: command,
        toolSummary: 'Write reload marker',
        WaitMsBeforeAsync: 5000,
      }),
    ]);
    model.scriptTurn((request) => {
      const response = request.functionResponses.find((entry) => entry.id === 'reload-command');
      expect(JSON.stringify(response?.response)).toContain(output);
      return [geminiText(reply)];
    });

    await withIntegrationFixture('antigravity-native-reload', async (fixture) => {
      const chatId = fixture.newChatId();
      await watchAntigravityLedger(fixture, chatId);
      const cursor = fixture.client.markEvents();
      const turn = await startAndObserveStartupPreferences(fixture.client, scriptedAntigravityStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      expect((await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-finished');
      function expectCommandTurn(messages: readonly TranscriptMessage[]) {
        expect(userContents(messages)).toEqual([prompt]);
        expect(assistantContents(messages)).toEqual([reply]);
        expect(messagesOfType(messages, 'bash-tool-use')).toEqual([
          expect.objectContaining({ toolId: 'reload-command', command }),
        ]);
        const results = messagesOfType(messages, 'tool-result');
        expect(results).toEqual([
          expect.objectContaining({ toolId: 'reload-command', isError: false }),
        ]);
        expect(results[0]!.content.raw).toContain(output);
      }

      const before = await fixture.client.getMessages(chatId);
      expectCommandTurn(before.messages);
      const sessionId = await antigravityAgentSessionId(fixture, chatId);

      await fixture.restartGarcon();
      const observationsBefore = (await antigravityObservations(fixture)).length;
      await fixture.client.reloadChat(chatId);
      const reloaded = await fixture.client.getMessages(chatId);
      expect(reloaded.transcriptViewId).not.toBe(before.transcriptViewId);
      expectCommandTurn(reloaded.messages);
      expect(await antigravityAgentSessionId(fixture, chatId)).toBe(sessionId);
      const reloadObservations = (await antigravityObservations(fixture)).slice(observationsBefore);
      expect(reloadObservations.map((entry) => entry.method)).toContain('session/load');
      const answer = reloaded.messages.find(({ message }) => message.type === 'assistant-message')!;
      const forkChatId = fixture.newChatId();
      await forkAtMessageWhenPersisted(fixture, chatId, forkChatId, answer.ordinal);
      expectCommandTurn((await fixture.client.getMessages(forkChatId)).messages);
      model.assertSettled();
    }, { ...antigravityLedgerProbeOptions(env), executorReadiness: 'primary-and-bulk' });
  }, TIMEOUT_MS);

  test('refuses an unanchored mid-turn fork and serves it after handoff consent', async () => {
    const model = requireEnvironment().model;
    const prompt = marker('MIDTURN_PROMPT');
    const output = marker('MIDTURN_OUTPUT');
    const command = `printf %s ${output} > midturn-output.txt`;
    model.scriptTurn([
      geminiFunctionCall('midturn-tool', 'run_command', {
        CommandLine: command,
        toolSummary: 'Write mid-turn marker',
        WaitMsBeforeAsync: 5000,
      }),
    ]);
    const held = model.scriptHeldTurn([geminiText(marker('MIDTURN_REPLY'))]);

    await withIntegrationFixture('antigravity-unanchored-fork', async (fixture) => {
      const sourceChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await startAndObserveStartupPreferences(fixture.client, scriptedAntigravityStartRequest({
        chatId: sourceChatId,
        projectPath: fixture.executionDirs.project,
        command: prompt,
        permissionMode: 'bypassPermissions',
      }));
      try {
        await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'agy did not reach the held model turn');
        const transcript = await fixture.client.getMessages(sourceChatId);
        const anchor = transcript.messages.find((entry) => entry.message.type === 'bash-tool-use');
        if (!anchor) throw new Error('Running transcript is missing its tool-use row.');
        const forkChatId = fixture.newChatId();
        const point = {
          sourceChatId,
          chatId: forkChatId,
          transcriptViewId: transcript.transcriptViewId,
          upToOrdinal: anchor.ordinal,
        };
        const refusal = await rejectionOf(fixture.client.forkChat(point));
        expect(refusal).toMatchObject({
          status: 409,
          body: { errorCode: 'TRANSCRIPT_NOT_YET_PERSISTED', retryable: true },
        });
        await fixture.client.forkChat({ ...point, allowHandoffFork: true });
        const fork = await fixture.client.getMessages(forkChatId);
        expect(userContents(fork.messages)).toEqual([prompt]);
        expect(messagesOfType(fork.messages, 'bash-tool-use')).toEqual([
          expect.objectContaining({ toolId: 'midturn-tool', command }),
        ]);
        const persisted = await waitForPersistedChat({
          directories: fixture.dirs,
          chatId: forkChatId,
          select: (chat) => chat,
          timeoutMessage: `Handoff fork ${forkChatId} did not persist.`,
        });
        expect(persisted.agentSessionId).toBeNull();
      } finally {
        held.release();
        await fixture.client.waitForTurnTerminal(sourceChatId, turn.turnId, {
          afterIndex: cursor,
          timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
      }
      model.assertSettled();
    }, withScriptedAntigravity());
  }, TIMEOUT_MS);
});

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { generationModelTestConfigurationKey } from '../../../contract/generation-test-contracts.js';
import type { PrimaryWsServerMessage as ServerWsMessage } from '../../../contract/ws-protocol.js';

import { assistantContents, messagesOfType, userContents } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import {
  withIntegrationFixture,
  type IntegrationFixtureOptions,
} from '../../support/integration-fixture.js';
import {
  expectFinished,
  LIVE_TURN_TIMEOUT_MS,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  killScriptedOpenCodeProvider,
  openCodeNativeSession,
  readOpenCodeSessionRows,
  readExecutionSupervisorStates,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  waitForSupervisorExit,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';
import { rejectionOf } from '../../support/promise-assertions.js';

let environment: ScriptedOpenCodeTestEnvironment | undefined;

describe.skipIf(process.platform !== 'linux')('scripted OpenCode provider failures', () => {
  beforeEach(() => {
    environment = startScriptedOpenCodeTestEnvironment();
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test('rejects HTTP 401 without retrying, reports one visible failure, and recovers', async () => {
    const testEnvironment = requireEnvironment();
    const recoveryReply = marker('HTTP401_RECOVERY_REPLY');
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptFault({
      kind: 'http-error',
      status: 401,
      message: marker('HTTP401_FAULT'),
    });

    await withIntegrationFixture('opencode-http-401', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('HTTP401_PROMPT'),
      }));
      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(terminal.type).toBe('agent-run-failed');
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      const transcript = await fixture.client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'error')).toHaveLength(1);
      expect(assistantContents(transcript.messages)).toEqual([]);
      expect(testEnvironment.model.requestsSince(requestCursor))
        .toHaveLength(1);
      expectSingleFailedTerminal(
        fixture.client.eventsSince(cursor),
        chatId,
        turn.turnId,
      );

      const previousSupervisors = await readExecutionSupervisorStates(fixture);
      expect(previousSupervisors).toHaveLength(1);
      await fixture.restartGarcon({
        beforeStart: () => waitForSupervisorExit(previousSupervisors),
      });
      const restored = await fixture.client.getMessages(chatId);
      expect(messagesOfType(restored.messages, 'error')).toHaveLength(1);
      expect(assistantContents(restored.messages)).toEqual([]);

      testEnvironment.model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId,
        command: marker('HTTP401_RECOVERY_PROMPT'),
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: recovery.turnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });
      expect(messagesOfType(
        (await fixture.client.getMessages(chatId)).messages,
        'error',
      )).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('restarts a killed server process and starts a new chat immediately', async () => {
    const testEnvironment = requireEnvironment();
    const killedPrompt = marker('KILL_PROMPT');
    const freshPrompt = marker('KILL_RECOVERY_PROMPT');
    const nativeReply = marker('NATIVE_RESUMED_REPLY');
    const recoveryReply = marker('KILL_RECOVERY_REPLY');
    const requests = testEnvironment.model.markRequests();
    const held = testEnvironment.model.scriptHeldTurn([
      chatCompletionsText(marker('KILL_HELD_REPLY')),
    ]);

    await withIntegrationFixture('opencode-server-killed', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: killedPrompt,
      }));
      await held.requested;

      const supervisors = await readExecutionSupervisorStates(fixture);
      expect(supervisors).toHaveLength(1);
      const killedAt = Date.now();
      await killScriptedOpenCodeProvider(supervisors[0]!);

      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(terminal.type).toBe('agent-run-failed');
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expectSingleFailedTerminal(fixture.client.eventsSince(cursor), chatId, turn.turnId);
      held.release();

      await waitForSupervisorExit(supervisors);

      const resumed = Promise.withResolvers<void>();
      for (let i = 0; i < 2; i++) {
        testEnvironment.model.scriptTurn((request) => {
          if (request.userTexts[0] === killedPrompt) {
            resumed.resolve();
            return [chatCompletionsText(nativeReply)];
          }
          return [chatCompletionsText(recoveryReply)];
        });
      }
      const recoveryChatId = fixture.newChatId();
      const recoveryCursor = fixture.client.markEvents();
      const { turnId: recoveryTurnId } = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: recoveryChatId,
        projectPath: fixture.dirs.project,
        command: freshPrompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId: recoveryChatId,
        turnId: recoveryTurnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });
      await resumed.promise;
      const observed = testEnvironment.model.requestsSince(requests);
      expect(observed.filter((r) => r.userTexts[0] === killedPrompt).map((r) => r.userTexts))
        .toEqual([[killedPrompt], [killedPrompt, expect.stringMatching(/server restarted/)]]);
      expect(observed.filter((r) => r.userTexts[0] === freshPrompt)).toHaveLength(1);
      expect(JSON.stringify((await fixture.client.getMessages(chatId)).messages)).not.toContain(nativeReply);
      expect(Date.now() - killedAt).toBeLessThan(30_000);

      const supervisorsAfter = await readExecutionSupervisorStates(fixture);
      expect(supervisorsAfter).toHaveLength(2);
      expect(supervisorsAfter.filter((state) => state.reason === 'provider-exited')).toHaveLength(1);
      expect(supervisorsAfter.filter((state) =>
        state.status === 'running' && state.wrapperPid !== supervisors[0]!.wrapperPid
      )).toHaveLength(1);
      expectSingleFailedTerminal(fixture.client.eventsSince(cursor), chatId, turn.turnId);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('retries an errored model stream and finishes without a visible failure', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('STREAM_ERROR_PROMPT');
    const reply = marker('STREAM_ERROR_REPLY');
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptFault({
      kind: 'stream-error-frame',
      message: marker('STREAM_ERROR_FAULT'),
    });
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('opencode-errored-stream', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: prompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expectFinished((await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type);
      const transcript = await fixture.client.getMessages(chatId);
      expect(userContents(transcript.messages)).toEqual([prompt]);
      expect(assistantContents(transcript.messages)).toEqual([reply]);
      expect(messagesOfType(transcript.messages, 'error')).toEqual([]);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('continues after a clean-close truncation and completes from the next response', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('TRUNCATION_PROMPT');
    const continuationReply = marker('TRUNCATION_CONTINUATION_REPLY');
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptFault({
      kind: 'stream-error',
      message: marker('TRUNCATION_FAULT'),
    });
    testEnvironment.model.scriptTurn([chatCompletionsText(continuationReply)]);

    await withIntegrationFixture('opencode-clean-close-truncation', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: prompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: continuationReply,
        afterIndex: cursor,
      });
      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expectFinished(terminal.type);
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      const transcript = await fixture.client.getMessages(chatId);
      expect(userContents(transcript.messages)).toEqual([prompt]);
      expect(assistantContents(transcript.messages)).toEqual([continuationReply]);
      expect(messagesOfType(transcript.messages, 'error')).toEqual([]);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      const terminals = fixture.client.eventsSince(cursor).filter((event) =>
        (event.type === 'agent-run-failed' || event.type === 'agent-run-finished')
        && event.chatId === chatId
        && event.turnId === turn.turnId);
      expect(terminals).toHaveLength(1);
      expect(terminals[0]?.type).toBe('agent-run-finished');
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-L06.07-OPENCODE-SCRIPTED-01] retries one HTTP 500 with one durable advisory and no duplicate user rows', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('HTTP500_PROMPT');
    const reply = marker('HTTP500_REPLY');
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptFault({
      kind: 'http-error',
      status: 500,
      message: marker('HTTP500_FAULT'),
    });
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('opencode-http-500-retry', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: prompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);

      const transcript = await fixture.client.getMessages(chatId);
      expect(userContents(transcript.messages)).toEqual([prompt]);
      const retryNotices = messagesOfType(transcript.messages, 'transcript-notice');
      expect(retryNotices).toHaveLength(1);
      expect(retryNotices[0]).toMatchObject({ title: 'Provider retry' });
      expect((retryNotices[0] as { content: string }).content)
        .toContain('Model provider retrying');
      const native = await openCodeNativeSession(fixture, chatId);
      const rows = readOpenCodeSessionRows(native);
      expect(rows.messages.filter((row) => row.data.type === 'user')).toHaveLength(1);
      expect(rows.messages.filter((row) => row.data.type === 'assistant')).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('does not let a failed chat disturb a concurrent healthy chat', async () => {
    const testEnvironment = requireEnvironment();
    const healthyReply = marker('HEALTHY_REPLY');
    const held = testEnvironment.model.scriptHeldTurn([chatCompletionsText(healthyReply)]);
    testEnvironment.model.scriptFault({
      kind: 'http-error',
      status: 401,
      message: marker('CONCURRENT_FAULT'),
    });

    await withIntegrationFixture('opencode-concurrent-failure', async (fixture) => {
      const healthyChatId = fixture.newChatId();
      const failedChatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const healthy = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: healthyChatId,
        projectPath: fixture.dirs.project,
        command: marker('HEALTHY_PROMPT'),
      }));
      await held.requested;

      const failed = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: failedChatId,
        projectPath: fixture.dirs.project,
        command: marker('FAILED_PROMPT'),
      }));
      const failedTerminal = await fixture.client.waitForTurnTerminal(
        failedChatId,
        failed.turnId,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expect(failedTerminal.type).toBe('agent-run-failed');
      await fixture.client.waitForProcessing(failedChatId, false, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });

      held.release();
      await waitForVisibleResponse({
        fixture,
        chatId: healthyChatId,
        turnId: healthy.turnId,
        marker: healthyReply,
        afterIndex: cursor,
      });

      const healthyTranscript = await fixture.client.getMessages(healthyChatId);
      expect(messagesOfType(healthyTranscript.messages, 'error')).toEqual([]);
      expect(assistantContents(healthyTranscript.messages)).toEqual([healthyReply]);
      const failedTranscript = await fixture.client.getMessages(failedChatId);
      expect(messagesOfType(failedTranscript.messages, 'error')).toHaveLength(1);
      expectSingleFailedTerminal(
        fixture.client.eventsSince(cursor),
        failedChatId,
        failed.turnId,
      );
      expectFinished((await fixture.client.waitForTurnTerminal(
        healthyChatId,
        healthy.turnId,
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      )).type);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test.each(['HTTP 401', 'service loss'])('rejects a one-shot model test on %s', async (failure) => {
    const { model, agentModel } = requireEnvironment();
    await withIntegrationFixture('opencode-failed-generation', async (fixture) => {
      const { client } = fixture;
      const selection = {
        executorId: client.executorId, agentId: 'opencode', model: agentModel, thinkingMode: 'none',
      } as const;
      await client.updateSettings({ ui: { commitMessage: selection } });
      const held = failure === 'service loss'
        ? model.scriptHeldTurn([chatCompletionsText(marker('UNDELIVERED_REPLY'))])
        : undefined;
      if (!held) model.scriptFault({ kind: 'http-error', status: 401, message: marker('UNAUTHORIZED') });
      try {
        const result = rejectionOf(client.post('/api/v1/app/generation/test', {
          target: 'commitMessage', configurationKey: generationModelTestConfigurationKey(selection),
        }));
        if (held) {
          await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'Missing one-shot model request');
          const supervisors = await readExecutionSupervisorStates(fixture);
          expect(supervisors).toHaveLength(1);
          await killScriptedOpenCodeProvider(supervisors[0]!);
        }
        expect(await withTimeout(result, LIVE_TURN_TIMEOUT_MS, () => 'One-shot failure was not reported'))
          .toMatchObject({ status: 502, body: { errorCode: 'GENERATION_TEST_FAILED' } });
        expect(model.requests()).toHaveLength(1);
      } finally {
        held?.release();
      }
    }, withScriptedOpenCode());
  }, 120_000);
});

function requireEnvironment(): ScriptedOpenCodeTestEnvironment {
  if (!environment) throw new Error('Scripted OpenCode environment was not initialized.');
  return environment;
}

function withScriptedOpenCode(): IntegrationFixtureOptions {
  return requireEnvironment();
}

function marker(label: string): string {
  return `SCRIPTED_OPENCODE_FAILURE_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}

function expectSingleFailedTerminal(
  events: readonly ServerWsMessage[],
  chatId: string,
  turnId: string,
): void {
  const terminals = events.filter((event) =>
    (event.type === 'agent-run-failed' || event.type === 'agent-run-finished')
    && event.chatId === chatId
    && event.turnId === turnId);
  expect(terminals).toHaveLength(1);
  expect(terminals[0]).toMatchObject({ type: 'agent-run-failed', chatId, turnId });
}

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { parseAgentTurnReceipt } from '../../../contract/agent-turn-receipt.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import {
  assistantContents,
  messagesOfType,
} from '../../support/chat-assertions.js';
import {
  chatCompletionsText,
  type FakeChatCompletionsModel,
} from '../../support/fake-chat-completions-model.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import {
  LIVE_TURN_TIMEOUT_MS,
  waitForInterruptedTurn,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  scriptedPiRunRequest,
  scriptedPiStartRequest,
  startScriptedPiTestEnvironment,
  type ScriptedPiTestEnvironment,
} from '../../support/scripted-pi.js';

// Locks Pi's provider-failure contract. Pi surfaces the final failure as an ErrorMessage and
// the Garcon-visible run fails only after agent_settled closes the four-attempt retry cycle.
const PI_ATTEMPTS_PER_PROCESS = 4;

let environment: ScriptedPiTestEnvironment | undefined;

describe('scripted Pi provider failures', () => {
  beforeEach(() => {
    environment = startScriptedPiTestEnvironment();
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test.each([
    'server_busy',
    'servers are currently busy',
    'The pending stream has been canceled',
    'upstream_stream_read_error',
    'stream disconnected before completion: stream closed before response.completed',
    'upstream response was cut short after the reply had begun',
    'request to https://synthetic.invalid/token failed, reason:',
    'Connection closed.',
    'read ECONNRESET',
  ])(
    'keeps the turn active while retrying %s and publishes only the recovered final response', async (message) => {
      const testEnvironment = requireEnvironment();
      const reply = marker('RETRY_REPLY');
      const requestCursor = testEnvironment.model.markRequests();
      testEnvironment.model.scriptFault({ kind: 'http-error', status: 400, message, code: 'invalid_request_error' });
      const retry = testEnvironment.model.scriptHeldTurn([chatCompletionsText(reply)]);

      await withIntegrationFixture('pi-scripted-retry-classification', async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await fixture.client.startChat(scriptedPiStartRequest({
          chatId, projectPath: fixture.dirs.project, command: marker('RETRY_PROMPT'),
        }));
        try {
          await retry.requested;
          expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
          expect(fixture.client.eventsSince(cursor).some((event) =>
            (event.type === 'agent-run-finished' || event.type === 'agent-run-failed')
            && event.chatId === chatId)).toBe(false);
        } finally {
          retry.release();
        }
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
        expect(JSON.stringify(messagesOfType((await fixture.client.getMessages(chatId)).messages, 'error')))
          .toContain(message);
        testEnvironment.model.assertSettled();
      }, withScriptedPi());
    }, 120_000,
  );

  test.each([
    'request id abc503def exceeded 1520421 bytes',
    'subscription_sharing_workplace_individual_usage_limit_exceeded: rate limit',
  ])('does not retry a non-transient error containing %s', async (message) => {
    const testEnvironment = requireEnvironment();
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptFault({ kind: 'http-error', status: 400, message, code: 'invalid_request_error' });

    await withIntegrationFixture('pi-scripted-non-transient-failure', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedPiStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('NON_TRANSIENT_PROMPT'),
      }));
      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(terminal.type).toBe('agent-run-failed');
      await expectFailedReceipt(fixture, chatId, turn.turnId);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(1);
      expect(JSON.stringify(messagesOfType((await fixture.client.getMessages(chatId)).messages, 'error')))
        .toContain(message);

      const reply = marker('NON_TRANSIENT_RECOVERY_REPLY');
      testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(scriptedPiRunRequest({
        chatId, command: marker('NON_TRANSIENT_RECOVERY_PROMPT'),
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: recovery.turnId, marker: reply, afterIndex: recoveryCursor });
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, withScriptedPi());
  }, 120_000);

  test('compacts an HTTP 413 overflow and continues the same turn', async () => {
    environment?.dispose();
    environment = startScriptedPiTestEnvironment({ compaction: { keepRecentTokens: 1 } });
    const testEnvironment = environment;
    testEnvironment.model.scriptTurn([chatCompletionsText(marker('INITIAL_REPLY'))]);

    await withIntegrationFixture('pi-scripted-request-size-overflow', async (fixture) => {
      const chatId = fixture.newChatId();
      const initialCursor = fixture.client.markEvents();
      const initial = await fixture.client.startChat(scriptedPiStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('INITIAL_PROMPT'),
      }));
      expect((await fixture.client.waitForTurnTerminal(chatId, initial.turnId, {
        afterIndex: initialCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-finished');

      const requestCursor = testEnvironment.model.markRequests();
      const summary = marker('OVERFLOW_SUMMARY');
      const turnSummary = marker('OVERFLOW_TURN_SUMMARY');
      const reply = marker('OVERFLOW_REPLY');
      testEnvironment.model.scriptFault({
        kind: 'http-error', status: 413, message: 'failed to parse request', code: 'invalid_request_error',
      });
      testEnvironment.model.scriptTurn([chatCompletionsText(summary)]);
      testEnvironment.model.scriptTurn([chatCompletionsText(turnSummary)]);
      const recovered = testEnvironment.model.scriptHeldTurn([chatCompletionsText(reply)]);
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.runChat(scriptedPiRunRequest({ chatId, command: marker('OVERFLOW_PROMPT') }));
      try {
        await recovered.requested;
        const requests = testEnvironment.model.requestsSince(requestCursor);
        expect(requests).toHaveLength(4);
        expect(JSON.stringify(requests[1]!.body.messages)).toContain('conversation to summarize');
        expect(JSON.stringify(requests[2]!.body.messages)).toContain('Only summarize information explicitly present above');
        expect(JSON.stringify(requests[3]!.body.messages)).toContain(summary);
        expect(JSON.stringify(requests[3]!.body.messages)).toContain(turnSummary);
        await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some(({ message }) => message.type === 'compaction' && message.summary.includes(summary)),
          'overflow compaction boundary', { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
        expect(fixture.client.eventsSince(cursor).some((event) =>
          (event.type === 'agent-run-finished' || event.type === 'agent-run-failed')
          && event.chatId === chatId)).toBe(false);
        expect(messagesOfType((await fixture.client.getMessages(chatId)).messages, 'compaction')).toEqual([
          expect.objectContaining({ trigger: 'auto', summary: expect.stringContaining(summary) }),
        ]);
      } finally {
        recovered.release();
      }
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      expect(messagesOfType((await fixture.client.getMessages(chatId)).messages, 'compaction')).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, withScriptedPi());
  }, 120_000);

  test.each([
    [500, 'scripted http failure'],
    [400, 'server_busy'],
  ] as const)('surfaces exhausted HTTP %i retries (%s), fails the turn, and recovers', async (status, faultMessage) => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('HTTP500_PROMPT');
    const recoveryReply = marker('HTTP500_RECOVERY_REPLY');
    const requestCursor = testEnvironment.model.markRequests();
    for (let attempt = 0; attempt < PI_ATTEMPTS_PER_PROCESS; attempt += 1) {
      testEnvironment.model.scriptFault({
        kind: 'http-error',
        status,
        message: faultMessage,
      });
    }

    await withIntegrationFixture('pi-scripted-http-500', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedPiStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: prompt,
      }));
      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(terminal.type).toBe('agent-run-failed');
      await expectFailedReceipt(fixture, chatId, turn.turnId);
      const errors = messagesOfType(
        (await fixture.client.getMessages(chatId)).messages,
        'error',
      );
      expect(errors.length).toBeGreaterThanOrEqual(1);
      expect(JSON.stringify(errors)).toContain(faultMessage);
      expect(assistantContents((await fixture.client.getMessages(chatId)).messages)
        .some((content) => content.includes(prompt))).toBe(false);
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });

      await waitForNewRequestCount(
        testEnvironment.model,
        requestCursor,
        PI_ATTEMPTS_PER_PROCESS,
      );
      testEnvironment.model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(scriptedPiRunRequest({
        chatId,
        command: marker('HTTP500_RECOVERY_PROMPT'),
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: recovery.turnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });
      testEnvironment.model.assertSettled();
    }, withScriptedPi());
  }, 240_000);

  test('kills a retrying process during backoff and admits a clean successor', async () => {
    const testEnvironment = requireEnvironment();
    const initialReply = marker('BEFORE_RETRY');
    const recoveryReply = marker('AFTER_RETRY_STOP');
    testEnvironment.model.scriptTurn([chatCompletionsText(initialReply)]);
    await withIntegrationFixture('pi-scripted-retry-stop', async (fixture) => {
      const chatId = fixture.newChatId();
      const initialCursor = fixture.client.markEvents();
      const initial = await fixture.client.startChat(scriptedPiStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('BOOTSTRAP'),
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: initial.turnId, marker: initialReply, afterIndex: initialCursor });

      const requestCursor = testEnvironment.model.markRequests();
      testEnvironment.model.scriptFault({ kind: 'http-error', status: 400, message: 'server_busy' });
      const cursor = fixture.client.markEvents();
      const retrying = await fixture.client.runChat(scriptedPiRunRequest({ chatId, command: marker('RETRY_STOP') }));
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages'
          && event.chatId === chatId
          && event.messages.some((entry) => entry.message.type === 'error'
            && JSON.stringify(entry.message).includes('server_busy')),
        'retryable provider error', { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(1);
      const stopped = await fixture.client.stopChat({ clientRequestId: crypto.randomUUID(), chatId });
      expect(stopped.outcome).toBe('interrupt-requested');
      await fixture.client.waitForProcessing(chatId, false, { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS });
      await waitForInterruptedTurn(fixture.client, chatId, retrying.turnId, cursor);
      expect(fixture.client.eventsSince(cursor)).not.toContainEqual(expect.objectContaining({
        type: 'agent-run-failed', chatId, turnId: retrying.turnId,
      }));

      testEnvironment.model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(scriptedPiRunRequest({ chatId, command: marker('RETRY_STOP_RECOVERY') }));
      await waitForVisibleResponse({ fixture, chatId, turnId: recovery.turnId, marker: recoveryReply, afterIndex: recoveryCursor });
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      async prepareWorkspace(directories) {
        await testEnvironment.prepareWorkspace(directories);
        await writeFile(join(directories.home, '.pi', 'agent', 'settings.json'), JSON.stringify({
          retry: { baseDelayMs: 60_000 },
        }));
      },
    });
  }, 120_000);

  test('surfaces a truncated stream the same way and recovers', async () => {
    const testEnvironment = requireEnvironment();
    const recoveryReply = marker('TRUNCATED_RECOVERY_REPLY');
    const requestCursor = testEnvironment.model.markRequests();
    for (let attempt = 0; attempt < PI_ATTEMPTS_PER_PROCESS; attempt += 1) {
      testEnvironment.model.scriptFault({
        kind: 'stream-error',
        message: 'scripted stream truncation',
      });
    }

    await withIntegrationFixture('pi-scripted-truncated-stream', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedPiStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('TRUNCATED_PROMPT'),
      }));
      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(terminal.type).toBe('agent-run-failed');
      await expectFailedReceipt(fixture, chatId, turn.turnId);
      expect(messagesOfType(
        (await fixture.client.getMessages(chatId)).messages,
        'error',
      ).length).toBeGreaterThanOrEqual(1);
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });

      await waitForNewRequestCount(
        testEnvironment.model,
        requestCursor,
        PI_ATTEMPTS_PER_PROCESS,
      );
      testEnvironment.model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(scriptedPiRunRequest({
        chatId,
        command: marker('TRUNCATED_RECOVERY_PROMPT'),
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: recovery.turnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });
      testEnvironment.model.assertSettled();
    }, withScriptedPi());
  }, 240_000);

  test('never wedges the chat when the model has no scripted response', async () => {
    const testEnvironment = requireEnvironment();
    const requestCursor = testEnvironment.model.markRequests();
    // With no scripted turn, every retry receives a 500 and records a protocol violation.
    // The run still settles and the bounded retry appetite remains observable.
    await withIntegrationFixture('pi-scripted-exhaustion', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedPiStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('EXHAUSTION_PROMPT'),
      }));
      const terminal = await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(terminal.type).toBe('agent-run-failed');
      await expectFailedReceipt(fixture, chatId, turn.turnId);
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(testEnvironment.model.protocolViolations().length).toBeGreaterThanOrEqual(1);

      await waitForNewRequestCount(
        testEnvironment.model,
        requestCursor,
        PI_ATTEMPTS_PER_PROCESS,
      );
      // The violations above were provoked on purpose; clear them before recovery.
      testEnvironment.model.clearProtocolViolations();

      const recoveryReply = marker('EXHAUSTION_RECOVERY_REPLY');
      testEnvironment.model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(scriptedPiRunRequest({
        chatId,
        command: marker('EXHAUSTION_RECOVERY_PROMPT'),
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: recovery.turnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });
      testEnvironment.model.assertSettled();
    }, withScriptedPi());
  }, 240_000);
});

async function expectFailedReceipt(fixture: IntegrationFixture, chatId: string, turnId: string | undefined): Promise<void> {
  if (!turnId) throw new Error('Missing admitted turn');
  const receipt = parseAgentTurnReceipt(await fixture.client.get(
    `/api/v1/chats/turn-receipt?chatId=${chatId}&turnId=${turnId}`,
  ));
  expect(receipt).toMatchObject({
    state: 'failed',
    output: { availability: 'unavailable', reason: 'no-final-response' },
  });
}

function requireEnvironment(): ScriptedPiTestEnvironment {
  if (!environment) throw new Error('Scripted Pi environment was not initialized.');
  return environment;
}

function withScriptedPi(): {
  serverEnvironment: Record<string, string>;
  prepareWorkspace: ScriptedPiTestEnvironment['prepareWorkspace'];
} {
  const testEnvironment = requireEnvironment();
  return {
    serverEnvironment: testEnvironment.serverEnvironment,
    prepareWorkspace: testEnvironment.prepareWorkspace,
  };
}

function marker(label: string): string {
  return `SCRIPTED_PI_FAILURES_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}

// Waits for one complete retry cycle before another scripted turn is installed.
async function waitForNewRequestCount(
  model: FakeChatCompletionsModel,
  cursor: number,
  count: number,
  timeoutMs: number = LIVE_TURN_TIMEOUT_MS,
): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (model.requestsSince(cursor).length >= count) return;
    await Bun.sleep(250);
  }
  throw new Error(
    `Pi never made ${count} new model requests (saw ${model.requestsSince(cursor).length}).`,
  );
}

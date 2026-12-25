import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  AskUserQuestionAnswerPayload,
  AskUserQuestionSkippedResponse,
} from '../../../contract/ask-user-question-response.js';
import type { AskUserQuestionToolUseMessage, ToolResultMessage } from '../../../contract/chat-types.js';
import type { PermissionMode } from '../../../contract/chat-modes.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import {
  antigravityLedgerProbeOptions,
  antigravityObservation,
  antigravityObservations,
  watchAntigravityLedger,
} from '../../support/antigravity-ledger-probe.js';
import { assistantContents, messagesOfType, userContents } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import {
  geminiFunctionCall,
  geminiText,
  type FakeGeminiModel,
  type RecordedGeminiRequest,
} from '../../support/fake-gemini-model.js';
import type { ChatMessagesPage, GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS, waitForVisibleResponse } from '../../support/live-agent.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  ANTIGRAVITY_BINARY,
  antigravityAgentSessionId,
  scriptedAntigravityRunRequest,
  scriptedAntigravityStartRequest,
  startScriptedAntigravityTestEnvironment,
  type ScriptedAntigravityTestEnvironment,
} from '../../support/scripted-antigravity.js';

const TURN_TIMEOUT_MS = 120_000;

interface NativeQuestion {
  question: string;
  options: string[];
  is_multi_select: boolean;
}

interface AnswerScenario {
  name: string;
  callId: string;
  questions: NativeQuestion[];
  answers: AskUserQuestionAnswerPayload[];
  output: string;
  toolUseResult: Record<string, unknown>;
}

const SINGLE_QUESTION: NativeQuestion = {
  question: 'Pick color',
  options: ['Blue', 'Green'],
  is_multi_select: false,
};
const BLUE_ANSWERS: AskUserQuestionAnswerPayload[] = [{ questionId: 'q1', selectedOptionIds: ['1'] }];
const BLUE_RESULT = { answers: { q1: 'Blue' } };

const ANSWER_SCENARIOS: AnswerScenario[] = [
  {
    name: 'a selected option',
    callId: 'ask-selected-option',
    questions: [SINGLE_QUESTION],
    answers: BLUE_ANSWERS,
    output: 'A1: Blue',
    toolUseResult: BLUE_RESULT,
  },
  {
    name: 'free text',
    callId: 'ask-free-text',
    questions: [SINGLE_QUESTION],
    answers: [{ questionId: 'q1', selectedOptionIds: [], text: 'Free text' }],
    output: 'A1: Free text',
    toolUseResult: { answers: { q1: 'Free text' }, textAnswers: { q1: 'Free text' } },
  },
  {
    name: 'multiple questions with multi-select and free text',
    callId: 'ask-multiple-questions',
    questions: [
      SINGLE_QUESTION,
      { question: 'Pick several', options: ['One', 'Two', 'Three'], is_multi_select: true },
      SINGLE_QUESTION,
    ],
    answers: [
      { questionId: 'q1', selectedOptionIds: ['1'] },
      { questionId: 'q2', selectedOptionIds: ['1', '3'] },
      { questionId: 'q3', selectedOptionIds: [], text: 'Free text' },
    ],
    output: 'A1: Blue\nA2: One, Three\nA3: Free text',
    toolUseResult: {
      answers: { q1: 'Blue', q2: ['One', 'Three'], q3: 'Free text' },
      textAnswers: { q3: 'Free text' },
    },
  },
];

interface PendingQuestion {
  permissionOccurrenceId: string;
  runId: string;
  tool: AskUserQuestionToolUseMessage;
}

let environment: ScriptedAntigravityTestEnvironment | undefined;

function requireEnvironment(): ScriptedAntigravityTestEnvironment {
  if (!environment) throw new Error('Scripted Antigravity environment was not started.');
  return environment;
}

function marker(name: string): string {
  return `${name}_${crypto.randomUUID().slice(0, 8)}`;
}

function expectFunctionOutput(request: RecordedGeminiRequest, callId: string, output: string): void {
  const responses = request.functionResponses.filter((response) => response.id === callId);
  expect(responses).toHaveLength(1);
  expect(responses[0]).toMatchObject({ id: callId, name: 'ask_question', response: { output } });
}

function expectNormalizedQuestions(tool: AskUserQuestionToolUseMessage, questions: readonly NativeQuestion[]): void {
  expect(tool.questions).toMatchObject(questions.map((question, index) => ({
    id: `q${index + 1}`,
    prompt: question.question,
    options: question.options.map((label, optionIndex) => ({ id: String(optionIndex + 1), label })),
    allowMultiple: question.is_multi_select,
    allowFreeText: true,
  })));
}

function questionCall(callId: string, questions: NativeQuestion[] = [SINGLE_QUESTION]) {
  return geminiFunctionCall(callId, 'ask_question', { questions });
}

function scriptQuestionExchange(
  model: FakeGeminiModel,
  exchange: { callId: string; output: string; reply: string; questions?: NativeQuestion[] },
): void {
  let originalUserTexts: readonly string[] = [];
  model.scriptTurn((request) => {
    originalUserTexts = request.userTexts;
    return [questionCall(exchange.callId, exchange.questions)];
  });
  model.scriptTurn((request) => {
    expectFunctionOutput(request, exchange.callId, exchange.output);
    expect(request.userTexts).toEqual(originalUserTexts);
    return [geminiText(exchange.reply)];
  });
}

function expectQuestionTool(page: ChatMessagesPage, toolId: string): AskUserQuestionToolUseMessage {
  const tools = messagesOfType(page.messages, 'ask-user-question-tool-use')
    .filter((tool) => tool.toolId === toolId);
  expect(tools).toHaveLength(1);
  return tools[0]!;
}

function expectQuestionResult(page: ChatMessagesPage, toolId: string): ToolResultMessage {
  const results = messagesOfType(page.messages, 'tool-result')
    .filter((result) => result.toolId === toolId);
  expect(results).toHaveLength(1);
  return results[0]!;
}

async function startQuestionChat(
  fixture: IntegrationFixture,
  chatId: string,
  command: string,
  permissionMode: PermissionMode = 'default',
) {
  const { client } = fixture;
  const cursor = client.markEvents();
  const turn = await client.startChat(scriptedAntigravityStartRequest({
    chatId,
    projectPath: fixture.executionDirs.project,
    command,
    permissionMode,
  }));
  return { cursor, turn };
}

async function waitForQuestion(
  client: GarconTestClient,
  chatId: string,
  afterIndex: number,
): Promise<PendingQuestion> {
  const row = await client.waitForTransientPermission(
    chatId,
    (candidate) => candidate.message.type === 'permission-request'
      && candidate.message.requestedTool.type === 'ask-user-question-tool-use',
    { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS },
  );
  if (row.message.type !== 'permission-request'
    || row.message.requestedTool.type !== 'ask-user-question-tool-use') {
    throw new Error('Antigravity question permission request was not found.');
  }
  return {
    permissionOccurrenceId: row.message.permissionOccurrenceId,
    runId: row.runId,
    tool: row.message.requestedTool,
  };
}

async function answerQuestion(
  client: GarconTestClient,
  chatId: string,
  pending: PendingQuestion,
  answers: AskUserQuestionAnswerPayload[],
  questions: NativeQuestion[],
): Promise<void> {
  expectNormalizedQuestions(pending.tool, questions);
  expect((await client.sendPermissionDecision({
    clientRequestId: crypto.randomUUID(),
    chatId,
    permissionOccurrenceId: pending.permissionOccurrenceId,
    allow: true,
    alwaysAllow: false,
    response: { type: 'ask-user-question-response', outcome: 'answered', answers },
  })).status).toBe('accepted');
}

function expectAnsweredLifecycle(
  page: ChatMessagesPage,
  pending: PendingQuestion,
  answers: AskUserQuestionAnswerPayload[],
  toolUseResult: Record<string, unknown>,
): void {
  const requests = messagesOfType(page.messages, 'permission-request')
    .filter((request) => request.permissionOccurrenceId === pending.permissionOccurrenceId);
  expect(requests).toHaveLength(1);
  expect(requests[0]?.requestedTool.type).toBe('ask-user-question-tool-use');
  expect(messagesOfType(page.messages, 'permission-resolved')
    .filter((resolved) => resolved.permissionOccurrenceId === pending.permissionOccurrenceId))
    .toEqual([expect.objectContaining({
      allowed: true,
      questionResponse: { type: 'ask-user-question-response', outcome: 'answered', answers },
    })]);
  expectQuestionTool(page, pending.tool.toolId);
  const result = expectQuestionResult(page, pending.tool.toolId);
  expect(result.isError).toBe(false);
  expect(result.content.toolUseResult).toEqual(toolUseResult);
  expect(messagesOfType(page.messages, 'unknown-tool-use')).toEqual([]);
}

describe.skipIf(!ANTIGRAVITY_BINARY)('scripted Antigravity questions', () => {
  beforeEach(() => {
    environment = startScriptedAntigravityTestEnvironment();
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test.each(ANSWER_SCENARIOS)('returns $name to the model in the same turn', async (scenario) => {
    const { model, serverEnvironment, prepareWorkspace } = requireEnvironment();
    const prompt = marker('QUESTION_PROMPT');
    const reply = marker('QUESTION_REPLY');
    scriptQuestionExchange(model, { ...scenario, reply });

    await withIntegrationFixture('antigravity-scripted-question-answer', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const { cursor, turn } = await startQuestionChat(fixture, chatId, prompt);
      const pending = await waitForQuestion(client, chatId, cursor);
      expect(pending.tool.toolId).toBe(scenario.callId);
      await answerQuestion(client, chatId, pending, scenario.answers, scenario.questions);

      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      const page = await client.getMessages(chatId);
      expectAnsweredLifecycle(page, pending, scenario.answers, scenario.toolUseResult);
      expect(userContents(page.messages)).toEqual([prompt]);
      expect(assistantContents(page.messages)).toEqual([reply]);
      expect((await client.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
      expect(model.requests()).toHaveLength(2);
      model.assertSettled();
    }, { serverEnvironment, prepareWorkspace });
  }, TURN_TIMEOUT_MS);

  test('returns a skipped outcome and preserves its missing answer on native Reload', async () => {
    const testEnvironment = requireEnvironment();
    const { model } = testEnvironment;
    const callId = 'ask-skipped';
    const reply = marker('SKIPPED_REPLY');
    const skipped: AskUserQuestionSkippedResponse = {
      type: 'ask-user-question-response',
      outcome: 'skipped',
      reason: 'Synthetic skip',
    };
    scriptQuestionExchange(model, { callId, output: 'A1: User Skipped', reply });

    await withIntegrationFixture('antigravity-scripted-question-skip', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      await watchAntigravityLedger(fixture, chatId);
      const { cursor, turn } = await startQuestionChat(
        fixture, chatId, 'Skip the synthetic question.', 'bypassPermissions',
      );
      const pending = await waitForQuestion(client, chatId, cursor);
      expectNormalizedQuestions(pending.tool, [SINGLE_QUESTION]);
      expect((await client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: pending.permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
        response: skipped,
      })).status).toBe('accepted');

      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      const page = await client.getMessages(chatId);
      expect(messagesOfType(page.messages, 'permission-resolved')).toEqual([expect.objectContaining({
        permissionOccurrenceId: pending.permissionOccurrenceId,
        allowed: false,
        questionResponse: skipped,
      })]);
      const result = expectQuestionResult(page, callId);
      expect(result.isError).toBe(false);
      expect(result.content.toolUseResult).toEqual({ answers: {} });
      expect((await client.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
      expect(model.requests()).toHaveLength(2);
      const sessionId = await antigravityAgentSessionId(fixture, chatId);

      await fixture.restartGarcon();
      const observationsBefore = (await antigravityObservations(fixture)).length;
      await fixture.client.reloadChat(chatId);
      const reloaded = await fixture.client.getMessages(chatId);
      expect(reloaded.transcriptViewId).not.toBe(page.transcriptViewId);
      expect(await antigravityAgentSessionId(fixture, chatId)).toBe(sessionId);
      expectNormalizedQuestions(expectQuestionTool(reloaded, callId), [SINGLE_QUESTION]);
      const replayedResult = expectQuestionResult(reloaded, callId);
      expect(replayedResult.isError).toBe(false);
      expect(replayedResult.content).not.toHaveProperty('toolUseResult.answers');
      expect(messagesOfType(reloaded.messages, 'permission-request')).toEqual([]);
      expect(messagesOfType(reloaded.messages, 'permission-resolved')).toEqual([]);
      expect((await fixture.client.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
      const reloadObservations = (await antigravityObservations(fixture)).slice(observationsBefore);
      expect(reloadObservations.map((entry) => entry.method)).toContain('session/load');
      expect(model.requests()).toHaveLength(2);
      model.assertSettled();
    }, { ...antigravityLedgerProbeOptions(testEnvironment), executorReadiness: 'primary-and-bulk' });
  }, TURN_TIMEOUT_MS);

  test('cancels an outstanding question on Stop and rejects its stale answer', async () => {
    const testEnvironment = requireEnvironment();
    const { model } = testEnvironment;
    const recoveryPrompt = marker('STOPPED_QUESTION_FOLLOW_UP');
    const recoveryReply = marker('STOPPED_QUESTION_FOLLOW_UP_REPLY');
    let originalUserTexts: readonly string[] = [];
    model.scriptTurn((request) => {
      originalUserTexts = request.userTexts;
      return [questionCall('ask-stopped')];
    });
    const recovery = model.scriptHeldTurn([geminiText(recoveryReply)]);

    await withIntegrationFixture('antigravity-scripted-question-stop', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      await watchAntigravityLedger(fixture, chatId);
      const { cursor } = await startQuestionChat(fixture, chatId, 'Stop the synthetic question.');
      const pending = await waitForQuestion(client, chatId, cursor);
      expectNormalizedQuestions(pending.tool, [SINGLE_QUESTION]);
      const sessionId = await antigravityAgentSessionId(fixture, chatId);
      const beforeStop = await client.getChatSnapshot(chatId, 0);
      const control = {
        serverInstanceId: beforeStop.transientFeed.serverInstanceId,
        chatId,
        runId: pending.runId,
        permissionOccurrenceId: pending.permissionOccurrenceId,
      };

      const stopCursor = client.markEvents();
      await writeFile(join(fixture.executionDirs.home, 'agy-record-cancel'), '');
      expect((await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() })).outcome)
        .toBe('interrupt-requested');
      await antigravityObservation(fixture, 'session/cancel', LIVE_TURN_TIMEOUT_MS);
      await client.waitForProcessing(chatId, false, { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS });
      await client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
          && event.messages.some((entry) => entry.message.type === 'permission-cancelled'
            && entry.message.permissionOccurrenceId === pending.permissionOccurrenceId),
        'Antigravity question cancellation',
        { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );

      const stopped = await client.getMessages(chatId);
      expect(messagesOfType(stopped.messages, 'permission-request')
        .filter((request) => request.permissionOccurrenceId === pending.permissionOccurrenceId)).toHaveLength(1);
      expect(messagesOfType(stopped.messages, 'permission-cancelled')
        .filter((cancelled) => cancelled.permissionOccurrenceId === pending.permissionOccurrenceId)).toHaveLength(1);
      expect(messagesOfType(stopped.messages, 'permission-resolved')).toEqual([]);
      expect((await client.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
      expect(await rejectionOf(client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: pending.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
        control,
        response: {
          type: 'ask-user-question-response',
          outcome: 'answered',
          answers: BLUE_ANSWERS,
        },
      }))).toMatchObject({ status: 409, body: { errorCode: 'PERMISSION_NOT_ACTIONABLE', retryable: false } });
      expect(model.requests()).toHaveLength(1);

      const recoveryCursor = client.markEvents();
      const next = await client.runChat(scriptedAntigravityRunRequest({ chatId, command: recoveryPrompt }));
      try {
        const request = await withTimeout(
          recovery.requested,
          LIVE_TURN_TIMEOUT_MS,
          () => 'agy did not dispatch the post-Stop follow-up',
        );
        expect(request.userTexts).toEqual([...originalUserTexts, expect.stringContaining(recoveryPrompt)]);
        expect(request.userTexts.join('\n').split(recoveryPrompt)).toHaveLength(2);
      } finally {
        recovery.release();
      }
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: next.turnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });
      expect(await antigravityAgentSessionId(fixture, chatId)).toBe(sessionId);
      expect(model.requests()).toHaveLength(2);
      model.assertSettled();
    }, antigravityLedgerProbeOptions(testEnvironment)).finally(() => recovery.release());
  }, TURN_TIMEOUT_MS);

  test('holds queued steering until the outstanding question is answered', async () => {
    const testEnvironment = requireEnvironment();
    const { model } = testEnvironment;
    const callId = 'ask-steered';
    const prompt = marker('QUESTION_STEER_PROMPT');
    const steering = marker('QUESTION_STEER_GUIDANCE');
    const reply = marker('QUESTION_STEER_REPLY');
    model.scriptTurn([questionCall(callId)]);
    const second = model.scriptHeldTurn((request) => {
      expectFunctionOutput(request, callId, 'A1: Blue');
      const includesSteering = request.userTexts.join('\n').includes(steering);
      return [geminiText(includesSteering ? reply : 'Synthetic reply before steering.')];
    });

    await withIntegrationFixture('antigravity-scripted-question-steer', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      await watchAntigravityLedger(fixture, chatId);
      const { cursor, turn } = await startQuestionChat(fixture, chatId, prompt);
      const pending = await waitForQuestion(client, chatId, cursor);
      const queued = await client.steer({
        clientRequestId: crypto.randomUUID(),
        clientMessageId: crypto.randomUUID(),
        chatId,
        content: steering,
        whenTurnUnavailable: 'queue',
      });
      if (queued.delivery !== 'queued') throw new Error('Expected steering to wait for the question.');
      expect((await client.getExecutionControl(chatId)).queue.entries.map((entry) => [entry.content, entry.kind]))
        .toEqual([[steering, 'steer']]);
      expect(userContents((await client.getMessages(chatId)).messages)).toEqual([prompt]);
      expect(model.requests()).toHaveLength(1);

      await answerQuestion(client, chatId, pending, BLUE_ANSWERS, [SINGLE_QUESTION]);
      const secondRequest = await withTimeout(
        second.requested,
        LIVE_TURN_TIMEOUT_MS,
        () => 'agy did not send the answered question to the model',
      );
      const secondIncludesSteering = secondRequest.userTexts.join('\n').includes(steering);
      try {
        await antigravityObservation(fixture, 'session/prompt', LIVE_TURN_TIMEOUT_MS, steering);
        if (!secondIncludesSteering) {
          model.scriptTurn((request) => {
            expect(request.userTexts.join('\n').split(steering)).toHaveLength(2);
            return [geminiText(reply)];
          });
        }
      } finally {
        second.release();
      }
      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });

      const page = await client.getMessages(chatId);
      expectAnsweredLifecycle(page, pending, BLUE_ANSWERS, BLUE_RESULT);
      expect(userContents(page.messages)).toEqual([prompt, steering]);
      expect(assistantContents(page.messages).at(-1)).toContain(reply);
      expect((await client.getExecutionControl(chatId)).queue.entries).toEqual([]);
      expect(model.requests()).toHaveLength(secondIncludesSteering ? 2 : 3);
      model.assertSettled();
    }, antigravityLedgerProbeOptions(testEnvironment)).finally(() => second.release());
  }, TURN_TIMEOUT_MS);

  test('asks for tool approval before the question on the same tool call', async () => {
    const { model, serverEnvironment, prepareWorkspace } = requireEnvironment();
    const callId = 'ask-after-approval';
    const reply = marker('APPROVED_QUESTION_REPLY');
    model.scriptTurn([questionCall(callId)]);
    model.scriptTurn((request) => {
      expectFunctionOutput(request, callId, 'A1: Blue');
      return [geminiText(reply)];
    });

    await withIntegrationFixture('antigravity-scripted-question-approval', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const { cursor, turn } = await startQuestionChat(fixture, chatId, 'Approve and answer the synthetic question.');
      const approvalRow = await client.waitForTransientPermission(
        chatId,
        (row) => row.message.type === 'permission-request'
          && row.message.requestedTool.type === 'external-tool-use',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      if (approvalRow.message.type !== 'permission-request'
        || approvalRow.message.requestedTool.type !== 'external-tool-use') {
        throw new Error('Antigravity tool approval request was not found.');
      }
      const approval = approvalRow.message;
      expect(approval.requestedTool).toMatchObject({
        toolId: callId,
        name: 'ask_question',
        namespace: 'antigravity',
        input: { questions: [SINGLE_QUESTION] },
      });
      expect(model.requests()).toHaveLength(1);

      const approvalCursor = client.markEvents();
      expect((await client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: approval.permissionOccurrenceId,
        allow: true,
        alwaysAllow: false,
      })).status).toBe('accepted');
      const pending = await waitForQuestion(client, chatId, approvalCursor);
      expect(pending.tool.toolId).toBe(callId);
      expect(pending.runId).toBe(approvalRow.runId);
      expect(pending.permissionOccurrenceId).not.toBe(approval.permissionOccurrenceId);
      await answerQuestion(client, chatId, pending, BLUE_ANSWERS, [SINGLE_QUESTION]);

      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      const page = await client.getMessages(chatId);
      expectAnsweredLifecycle(page, pending, BLUE_ANSWERS, BLUE_RESULT);
      expect(messagesOfType(page.messages, 'permission-request').map((request) => request.requestedTool.type))
        .toEqual(['external-tool-use', 'ask-user-question-tool-use']);
      expect(messagesOfType(page.messages, 'permission-resolved')).toMatchObject([
        { permissionOccurrenceId: approval.permissionOccurrenceId, allowed: true },
        { permissionOccurrenceId: pending.permissionOccurrenceId, allowed: true },
      ]);
      expect((await client.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
      model.assertSettled();
    }, {
      serverEnvironment,
      async prepareWorkspace(directories) {
        await prepareWorkspace(directories);
        const config = join(directories.home, '.gemini', 'config');
        await mkdir(config, { recursive: true });
        await writeFile(join(config, 'hooks.json'), JSON.stringify({
          test: {
            PreToolUse: [{
              matcher: 'ask_question',
              hooks: [{
                type: 'command',
                command: 'echo \'{"decision":"ask","reason":"Synthetic approval"}\'',
              }],
            }],
          },
        }), { mode: 0o600 });
      },
    });
  }, TURN_TIMEOUT_MS);
});

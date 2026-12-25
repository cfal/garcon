import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { AskUserQuestionAnswerPayload } from '../../../contract/ask-user-question-response.js';
import type { AskUserQuestionToolUseMessage } from '../../../contract/chat-types.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import {
  antigravityLedgerProbeOptions,
  antigravityObservation,
  antigravityObservations,
  watchAntigravityLedger,
} from '../../support/antigravity-ledger-probe.js';
import { assistantContents, messagesOfType, userContents } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import { geminiFunctionCall, geminiText, type RecordedGeminiRequest } from '../../support/fake-gemini-model.js';
import type { ChatMessagesPage, GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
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
const SINGLE_QUESTION = {
  question: 'Pick color',
  options: ['Blue', 'Green'],
  is_multi_select: false,
};

interface NativeQuestion {
  question: string;
  options: string[];
  is_multi_select: boolean;
}

interface AnswerSpec {
  optionLabels?: readonly string[];
  text?: string;
}

interface AnswerScenario {
  name: string;
  callId: string;
  questions: NativeQuestion[];
  answers: AnswerSpec[];
  output: string;
  toolUseResult: Record<string, unknown>;
}

const ANSWER_SCENARIOS: AnswerScenario[] = [
  {
    name: 'a selected option',
    callId: 'ask-selected-option',
    questions: [SINGLE_QUESTION],
    answers: [{ optionLabels: ['Blue'] }],
    output: 'A1: Blue',
    toolUseResult: { answers: { q1: 'Blue' } },
  },
  {
    name: 'free text',
    callId: 'ask-free-text',
    questions: [SINGLE_QUESTION],
    answers: [{ text: 'Free text' }],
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
      { optionLabels: ['Blue'] },
      { optionLabels: ['One', 'Three'] },
      { text: 'Free text' },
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

function dynamicAnswers(tool: AskUserQuestionToolUseMessage, specs: readonly AnswerSpec[]): AskUserQuestionAnswerPayload[] {
  if (tool.questions.length !== specs.length) throw new Error('Question and answer counts differ.');
  return tool.questions.map((question, index) => {
    const spec = specs[index]!;
    const selectedOptionIds = (spec.optionLabels ?? []).map((label) => {
      const option = question.options.find((candidate) => candidate.label === label);
      if (!option) throw new Error(`Question ${question.id} has no ${label} option.`);
      return option.id;
    });
    return {
      questionId: question.id,
      selectedOptionIds,
      ...(spec.text === undefined ? {} : { text: spec.text }),
    };
  });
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
): Promise<void> {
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
  expect(messagesOfType(page.messages, 'ask-user-question-tool-use')
    .filter((tool) => tool.toolId === pending.tool.toolId)).toHaveLength(1);
  const results = messagesOfType(page.messages, 'tool-result')
    .filter((result) => result.toolId === pending.tool.toolId);
  expect(results).toHaveLength(1);
  expect(results[0]?.isError).toBe(false);
  expect(results[0]?.content.toolUseResult).toEqual(toolUseResult);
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
    let originalUserTexts: readonly string[] = [];
    model.scriptTurn((request) => {
      originalUserTexts = request.userTexts;
      return [geminiFunctionCall(scenario.callId, 'ask_question', { questions: scenario.questions })];
    });
    model.scriptTurn((request) => {
      expectFunctionOutput(request, scenario.callId, scenario.output);
      expect(request.userTexts).toEqual(originalUserTexts);
      return [geminiText(reply)];
    });

    await withIntegrationFixture('antigravity-scripted-question-answer', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const cursor = client.markEvents();
      const turn = await client.startChat(scriptedAntigravityStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: prompt,
      }));
      const pending = await waitForQuestion(client, chatId, cursor);
      expect(pending.tool.toolId).toBe(scenario.callId);
      expectNormalizedQuestions(pending.tool, scenario.questions);
      const answers = dynamicAnswers(pending.tool, scenario.answers);
      await answerQuestion(client, chatId, pending, answers);

      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      const page = await client.getMessages(chatId);
      expectAnsweredLifecycle(page, pending, answers, scenario.toolUseResult);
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
    let originalUserTexts: readonly string[] = [];
    model.scriptTurn((request) => {
      originalUserTexts = request.userTexts;
      return [geminiFunctionCall(callId, 'ask_question', { questions: [SINGLE_QUESTION] })];
    });
    model.scriptTurn((request) => {
      expectFunctionOutput(request, callId, 'A1: User Skipped');
      expect(request.userTexts).toEqual(originalUserTexts);
      return [geminiText(reply)];
    });

    await withIntegrationFixture('antigravity-scripted-question-skip', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      await watchAntigravityLedger(fixture, chatId);
      const cursor = client.markEvents();
      const turn = await client.startChat(scriptedAntigravityStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: 'Skip the synthetic question.',
        permissionMode: 'bypassPermissions',
      }));
      const pending = await waitForQuestion(client, chatId, cursor);
      expectNormalizedQuestions(pending.tool, [SINGLE_QUESTION]);
      expect((await client.sendPermissionDecision({
        clientRequestId: crypto.randomUUID(),
        chatId,
        permissionOccurrenceId: pending.permissionOccurrenceId,
        allow: false,
        alwaysAllow: false,
        response: {
          type: 'ask-user-question-response',
          outcome: 'skipped',
          reason: 'Synthetic skip',
        },
      })).status).toBe('accepted');

      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      const page = await client.getMessages(chatId);
      expect(messagesOfType(page.messages, 'permission-resolved')).toEqual([expect.objectContaining({
        permissionOccurrenceId: pending.permissionOccurrenceId,
        allowed: false,
        questionResponse: {
          type: 'ask-user-question-response',
          outcome: 'skipped',
          reason: 'Synthetic skip',
        },
      })]);
      const results = messagesOfType(page.messages, 'tool-result').filter((result) => result.toolId === callId);
      expect(results).toHaveLength(1);
      expect(results[0]?.isError).toBe(false);
      expect(results[0]?.content.toolUseResult).toEqual({ answers: {} });
      expect((await client.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
      expect(model.requests()).toHaveLength(2);
      const sessionId = await antigravityAgentSessionId(fixture, chatId);

      await fixture.restartGarcon();
      const observationsBefore = (await antigravityObservations(fixture)).length;
      await fixture.client.reloadChat(chatId);
      const reloaded = await fixture.client.getMessages(chatId);
      expect(reloaded.transcriptViewId).not.toBe(page.transcriptViewId);
      expect(await antigravityAgentSessionId(fixture, chatId)).toBe(sessionId);
      const replayedQuestions = messagesOfType(reloaded.messages, 'ask-user-question-tool-use')
        .filter((tool) => tool.toolId === callId);
      expect(replayedQuestions).toHaveLength(1);
      expectNormalizedQuestions(replayedQuestions[0]!, [SINGLE_QUESTION]);
      const replayedResults = messagesOfType(reloaded.messages, 'tool-result')
        .filter((result) => result.toolId === callId);
      expect(replayedResults).toHaveLength(1);
      expect(replayedResults[0]?.isError).toBe(false);
      expect(replayedResults[0]?.content).not.toHaveProperty('toolUseResult.answers');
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
    const callId = 'ask-stopped';
    const prompt = 'Stop the synthetic question.';
    const recoveryPrompt = marker('STOPPED_QUESTION_FOLLOW_UP');
    const recoveryReply = marker('STOPPED_QUESTION_FOLLOW_UP_REPLY');
    let originalUserTexts: readonly string[] = [];
    model.scriptTurn((request) => {
      originalUserTexts = request.userTexts;
      return [geminiFunctionCall(callId, 'ask_question', { questions: [SINGLE_QUESTION] })];
    });
    const recovery = model.scriptHeldTurn([geminiText(recoveryReply)]);

    await withIntegrationFixture('antigravity-scripted-question-stop', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      await watchAntigravityLedger(fixture, chatId);
      const cursor = client.markEvents();
      await client.startChat(scriptedAntigravityStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: prompt,
      }));
      const pending = await waitForQuestion(client, chatId, cursor);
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
          answers: dynamicAnswers(pending.tool, [{ optionLabels: ['Blue'] }]),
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
      expect((await client.waitForTurnTerminal(chatId, next.turnId, {
        afterIndex: recoveryCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-finished');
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
    model.scriptTurn([geminiFunctionCall(callId, 'ask_question', { questions: [SINGLE_QUESTION] })]);
    const second = model.scriptHeldTurn((request) => {
      expectFunctionOutput(request, callId, 'A1: Blue');
      const includesSteering = request.userTexts.join('\n').includes(steering);
      return [geminiText(includesSteering ? reply : 'Synthetic reply before steering.')];
    });

    await withIntegrationFixture('antigravity-scripted-question-steer', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      await watchAntigravityLedger(fixture, chatId);
      const cursor = client.markEvents();
      const turn = await client.startChat(scriptedAntigravityStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: prompt,
      }));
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

      const answers = dynamicAnswers(pending.tool, [{ optionLabels: ['Blue'] }]);
      await answerQuestion(client, chatId, pending, answers);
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
      expect((await client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-finished');

      const page = await client.getMessages(chatId);
      expectAnsweredLifecycle(page, pending, answers, { answers: { q1: 'Blue' } });
      expect(userContents(page.messages)).toEqual([prompt, steering]);
      expect(assistantContents(page.messages).at(-1)).toContain(reply);
      expect((await client.getExecutionControl(chatId)).queue.entries).toEqual([]);
      expect(model.requests()).toHaveLength(secondIncludesSteering ? 2 : 3);
      model.assertSettled();
    }, antigravityLedgerProbeOptions(testEnvironment)).finally(() => second.release());
  }, TURN_TIMEOUT_MS);

  test('asks for tool approval before the question on the same tool call', async () => {
    const testEnvironment = requireEnvironment();
    const callId = 'ask-after-approval';
    const reply = marker('APPROVED_QUESTION_REPLY');
    testEnvironment.model.scriptTurn([
      geminiFunctionCall(callId, 'ask_question', { questions: [SINGLE_QUESTION] }),
    ]);
    testEnvironment.model.scriptTurn((request) => {
      expectFunctionOutput(request, callId, 'A1: Blue');
      return [geminiText(reply)];
    });

    await withIntegrationFixture('antigravity-scripted-question-approval', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const cursor = client.markEvents();
      const turn = await client.startChat(scriptedAntigravityStartRequest({
        chatId,
        projectPath: fixture.executionDirs.project,
        command: 'Approve and answer the synthetic question.',
      }));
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
      expect(testEnvironment.model.requests()).toHaveLength(1);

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
      expectNormalizedQuestions(pending.tool, [SINGLE_QUESTION]);
      const answers = dynamicAnswers(pending.tool, [{ optionLabels: ['Blue'] }]);
      await answerQuestion(client, chatId, pending, answers);

      await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
      const page = await client.getMessages(chatId);
      expectAnsweredLifecycle(page, pending, answers, { answers: { q1: 'Blue' } });
      expect(messagesOfType(page.messages, 'permission-request').map((request) => request.requestedTool.type))
        .toEqual(['external-tool-use', 'ask-user-question-tool-use']);
      expect(messagesOfType(page.messages, 'permission-resolved')).toMatchObject([
        { permissionOccurrenceId: approval.permissionOccurrenceId, allowed: true },
        { permissionOccurrenceId: pending.permissionOccurrenceId, allowed: true },
      ]);
      expect((await client.getChatSnapshot(chatId, 0)).transientFeed.rows).toEqual([]);
      testEnvironment.model.assertSettled();
    }, {
      serverEnvironment: testEnvironment.serverEnvironment,
      async prepareWorkspace(directories) {
        await testEnvironment.prepareWorkspace(directories);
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

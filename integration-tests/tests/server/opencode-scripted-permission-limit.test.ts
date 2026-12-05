import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import type { PermissionRequestMessage } from '../../../contract/chat-types.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { messagesOfType } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import { executionBackend } from '../../support/execution-backend.js';
import { chatCompletionsText, chatCompletionsToolUse } from '../../support/fake-chat-completions-model.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS, waitForVisibleResponse } from '../../support/live-agent.js';
import {
  openCodePaths,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';

const native = process.env.GARCON_TEST_CONTROLLER === 'rust'
  && (executionBackend() === 'in-process' || process.env.GARCON_TEST_WORKER === 'rust');
const NOTICE_TITLE = 'Pending permission limit reached';
const NOTICE_CONTENT = 'A permission or question request was automatically denied because this chat already has 16 pending requests. Resolve any remaining pending requests or continue once the turn settles.';
const WAIT = { timeoutMs: LIVE_TURN_TIMEOUT_MS };

describe.skipIf(process.platform !== 'linux' || !native)('scripted OpenCode pending request limit', () => {
  let environment: ScriptedOpenCodeTestEnvironment;
  beforeEach(() => { environment = startScriptedOpenCodeTestEnvironment(); });
  afterEach(() => { environment?.dispose(); });

  test('rejects only the excess question and refills the slot on the same turn', async () => {
    const release = Promise.withResolvers<void>();
    const questions = Array.from({ length: 17 }, (_, index) => `Question ${index + 1}?`);
    const refill = 'Refill the pending slot?';
    const reply = 'SCRIPTED_OPENCODE_QUESTION_LIMIT_DONE';
    const questionCall = (prompt: string, id: string) => chatCompletionsToolUse(id, 'question', {
      questions: [{ header: 'Select', question: prompt, options: [
        { label: 'Continue', description: 'Accept the question.' },
        { label: 'Alternate', description: 'Choose an alternative.' },
      ] }],
    });
    const toolCalls = new Map(questions.map((prompt, index) => [prompt, `call_limit_${index}`]));
    environment.model.scriptSplitTurn(
      [...toolCalls].map(([prompt, id]) => questionCall(prompt, id)),
      [questionCall(refill, 'call_limit_refill')],
      release.promise,
    );
    try {
      await withIntegrationFixture('opencode-question-limit', async (fixture) => {
        const { client } = fixture;
        const chatId = fixture.newChatId();
        const cursor = client.markEvents();
        const turn = await client.startChat(scriptedOpenCodeStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: 'Request concurrent answers.',
        }));
        try {
          await waitForOverflow(client, chatId, cursor);
          const initial = await pendingRequests(client, chatId);
          expect(initial).toHaveLength(16);
          const seen = new Set(initial.map(questionPrompt));
          expect(seen.size).toBe(16);
          const omitted = questions.filter(prompt => !seen.has(prompt));
          expect(omitted).toHaveLength(1);

          const first = initial[0]!;
          const rest = initial.slice(1);
          await answerQuestion(client, chatId, first);
          await client.waitForEvent(
            (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
              && event.messages.some(({ message }) => message.type === 'permission-resolved'
                && message.permissionOccurrenceId === first.permissionOccurrenceId),
            'the first question resolution before refilling its slot',
            { ...WAIT, afterIndex: cursor },
          );
          release.resolve();
          const replacement = await client.waitForTransientPermission(chatId, row =>
            row.message.type === 'permission-request' && questionPrompt(row.message) === refill,
          { ...WAIT, afterIndex: cursor });
          const current = await pendingRequests(client, chatId);
          expect(current.map(row => row.permissionOccurrenceId).sort()).toEqual([
            ...rest.map(row => row.permissionOccurrenceId),
            replacement.permissionOccurrenceId,
          ].sort());
          for (const request of current) {
            await answerQuestion(client, chatId, request);
          }

          expect(await client.waitForTurnTerminal(chatId, turn.turnId, { ...WAIT, afterIndex: cursor }))
            .toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
          const transcript = await client.getMessages(chatId);
          const visible = messagesOfType(transcript.messages, 'permission-request');
          expect(visible.map(questionPrompt).sort()).toEqual([...seen, refill].sort());
          expect(messagesOfType(transcript.messages, 'permission-resolved')
            .map(row => [row.permissionOccurrenceId, row.allowed]).sort()).toEqual(
            visible.map(row => [row.permissionOccurrenceId, true]).sort(),
          );
          expect(messagesOfType(transcript.messages, 'permission-cancelled')).toEqual([]);
          expect(messagesOfType(transcript.messages, 'permission-expired')).toEqual([]);
          expect(await pendingRequests(client, chatId)).toEqual([]);
          expectNotice(transcript.messages);
          const rows = broadcastRows(client, chatId, cursor);
          expect(messagesOfType(rows, 'permission-request').map(questionPrompt).sort()).toEqual([...seen, refill].sort());
          expect(messagesOfType(rows, 'permission-cancelled')).toEqual([]);
          expect(messagesOfType(rows, 'permission-expired')).toEqual([]);
          expectNotice(rows);

          const results = messagesOfType(transcript.messages, 'tool-result');
          expect(results).toHaveLength(18);
          for (const [prompt, id] of [...toolCalls, [refill, 'call_limit_refill'] as const]) {
            const denied = omitted.includes(prompt);
            expect(results.find(result => result.toolId === id)).toMatchObject({
              isError: denied,
              content: { raw: expect.stringContaining(denied ? 'The user dismissed this question' : `"${prompt}"="Continue"`) },
            });
          }
          // OpenCode stops sampling after a rejected question, but still settles the other tools.
          expect(environment.model.requests()).toHaveLength(1);
          environment.model.scriptTurn([chatCompletionsText(reply)]);
          const nextCursor = client.markEvents();
          const next = await client.runChat(scriptedOpenCodeRunRequest({ chatId, command: 'Continue after the questions.' }));
          await waitForVisibleResponse({ fixture, chatId, turnId: next.turnId, marker: reply, afterIndex: nextCursor });
        } finally {
          release.resolve();
        }
      }, environment);
    } finally {
      release.resolve();
    }
  }, 120_000);

  test('auto-denies the excess approval and shows the native cascade at turn settlement', async () => {
    const markers = Array.from({ length: 17 }, (_, index) => `approval-${index + 1}`);
    const callId = 'call_parallel_approvals';
    const reply = 'SCRIPTED_OPENCODE_APPROVAL_LIMIT_DONE';
    environment.model.scriptTurn([chatCompletionsToolUse(callId, 'parallel_approvals', {})]);
    const held = environment.model.scriptHeldTurn([chatCompletionsText(reply)]);
    try {
      await withIntegrationFixture('opencode-approval-limit', async (fixture) => {
        const { client } = fixture;
        const chatId = fixture.newChatId();
        const cursor = client.markEvents();
        const turn = await client.startChat(scriptedOpenCodeStartRequest({
          chatId, projectPath: fixture.executionDirs.project,
          command: 'Request concurrent approvals.', permissionMode: 'default',
        }));
        try {
          await waitForOverflow(client, chatId, cursor);
          const result = await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () =>
            'OpenCode did not return the tool result after automatic rejection.');
          const visible = await pendingRequests(client, chatId);
          expect(visible).toHaveLength(16);
          const seen = new Set(visible.map(approvalMarker));
          expect(seen.size).toBe(16);
          expect(result.toolResults).toHaveLength(1);
          const [output] = result.toolResults;
          expect(output?.toolCallId).toBe(callId);
          expect(JSON.parse(output!.content)).toEqual(Object.fromEntries(markers.map(marker => [
            marker,
            seen.has(marker) ? 'cascade' : 'auto-denied',
          ])));
          expect(messagesOfType((await client.getMessages(chatId)).messages, 'permission-cancelled')).toEqual([]);

          held.release();
          await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
          const transcript = await client.getMessages(chatId);
          const ids = visible.map(row => row.permissionOccurrenceId).sort();
          expect(messagesOfType(transcript.messages, 'permission-request').map(row => row.permissionOccurrenceId).sort())
            .toEqual(ids);
          expect(messagesOfType(transcript.messages, 'permission-cancelled').map(row => row.permissionOccurrenceId).sort())
            .toEqual(ids);
          expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual([]);
          expect(messagesOfType(transcript.messages, 'permission-expired')).toEqual([]);
          expect(await pendingRequests(client, chatId)).toEqual([]);
          expectNotice(transcript.messages);
          const rows = broadcastRows(client, chatId, cursor);
          expect(messagesOfType(rows, 'permission-request').map(row => row.permissionOccurrenceId).sort()).toEqual(ids);
          expect(messagesOfType(rows, 'permission-cancelled').map(row => row.permissionOccurrenceId).sort()).toEqual(ids);
          expect(messagesOfType(rows, 'permission-expired')).toEqual([]);
          expectNotice(rows);
        } finally {
          held.release();
        }
      }, {
        ...environment,
        async prepareWorkspace(dirs) {
          await environment.prepareWorkspace(dirs);
          const tools = join(openCodePaths(dirs).globalConfig, 'tools');
          await mkdir(tools, { recursive: true });
          await writeFile(join(tools, 'parallel_approvals.js'), `
export default {
  description: 'Request concurrent approvals without running commands.',
  args: {},
  async execute(_args, context) {
    const markers = ${JSON.stringify(markers)};
    const results = await Promise.all(markers.map(async (marker) => {
      try {
        await context.ask({ permission: 'bash', patterns: [marker], always: [], metadata: { command: marker } });
        return [marker, 'allowed'];
      } catch (error) {
        return [marker, String(error).includes('User denied tool use') ? 'auto-denied' : 'cascade'];
      }
    }));
    return JSON.stringify(Object.fromEntries(results));
  },
};
`);
        },
      });
    } finally {
      held.release();
    }
  }, 120_000);
});

async function pendingRequests(client: GarconTestClient, chatId: string): Promise<PermissionRequestMessage[]> {
  const snapshot = await client.getChatSnapshot(chatId, 0);
  return snapshot.transientFeed.rows.flatMap(row =>
    row.message.type === 'permission-request' ? [row.message] : []);
}

function questionPrompt(message: PermissionRequestMessage): string {
  const tool = message.requestedTool;
  if (tool.type !== 'ask-user-question-tool-use' || !tool.questions[0]) {
    throw new Error('Expected an OpenCode question.');
  }
  return tool.questions[0].prompt;
}

async function answerQuestion(client: GarconTestClient, chatId: string, message: PermissionRequestMessage): Promise<void> {
  const tool = message.requestedTool;
  const question = tool.type === 'ask-user-question-tool-use' && tool.questions[0];
  const option = question && question.options[0];
  if (!question || !option) throw new Error('Expected an answerable OpenCode question.');
  expect((await client.sendPermissionDecision({
    clientRequestId: crypto.randomUUID(),
    chatId,
    permissionOccurrenceId: message.permissionOccurrenceId,
    allow: true,
    alwaysAllow: false,
    response: {
      type: 'ask-user-question-response',
      outcome: 'answered',
      answers: [{ questionId: question.id, selectedOptionIds: [option.id] }],
    },
  })).status).toBe('accepted');
}

function approvalMarker(message: PermissionRequestMessage): string {
  const tool = message.requestedTool;
  const patterns = tool.type === 'request-permissions-tool-use' && tool.permissions.patterns;
  if (!Array.isArray(patterns) || typeof patterns[0] !== 'string') {
    throw new Error('Expected the approval marker in the OpenCode permission.');
  }
  return patterns[0];
}

function broadcastRows(client: GarconTestClient, chatId: string, cursor: number): ChatMessagesMessage['messages'] {
  return client.eventsSince(cursor).flatMap(event =>
    event.type === 'chat-messages' && event.chatId === chatId ? event.messages : []);
}

function expectNotice(rows: ChatMessagesMessage['messages']): void {
  expect(messagesOfType(rows, 'transcript-notice').filter(row => row.title === NOTICE_TITLE))
    .toEqual([expect.objectContaining({ content: NOTICE_CONTENT })]);
}

async function waitForOverflow(client: GarconTestClient, chatId: string, cursor: number): Promise<void> {
  await client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
      && (event.messages.some(entry => entry.message.type === 'transcript-notice' && entry.message.title === NOTICE_TITLE)
        || messagesOfType(broadcastRows(client, chatId, cursor), 'permission-request').length > 16),
    'the overflow notice or an unexpected seventeenth request',
    { ...WAIT, afterIndex: cursor },
  );
  const rows = broadcastRows(client, chatId, cursor);
  expect(messagesOfType(rows, 'permission-request')).toHaveLength(16);
  expectNotice(rows);
}

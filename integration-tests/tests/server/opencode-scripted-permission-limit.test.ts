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
import { withApprovalTools } from '../../support/opencode-approval-fixture.js';
import {
  openCodePaths,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';

const native = (process.env.GARCON_TEST_CONTROLLER ?? 'rust') === 'rust'
  && (executionBackend() === 'local' || (process.env.GARCON_TEST_WORKER ?? 'rust') === 'rust');
const NOTICE_TITLE = 'Pending permission limit reached';
const NOTICE_CONTENT = 'A permission or question request was automatically denied because this chat already has 16 pending requests. Resolve any remaining pending requests or continue once the turn settles.';
const WAIT = { timeoutMs: LIVE_TURN_TIMEOUT_MS };

describe.skipIf(process.platform !== 'linux' || !native)('scripted OpenCode pending request limit', () => {
  let environment: ScriptedOpenCodeTestEnvironment;
  beforeEach(() => { environment = startScriptedOpenCodeTestEnvironment(); });
  afterEach(() => { environment?.dispose(); });

  test('rejects only the excess question and refills the slot on the same turn', async () => {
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
    const release = Promise.withResolvers<void>();
    const gate = Bun.serve({
      hostname: '127.0.0.1',
      port: 0,
      idleTimeout: 0,
      async fetch() {
        await release.promise;
        return new Response(null, { status: 204 });
      },
    });
    environment.model.scriptTurn([
      ...[...toolCalls].map(([prompt, id]) => questionCall(prompt, id)),
      questionCall(refill, 'call_limit_refill'),
    ]);
    environment.model.scriptTurn([chatCompletionsText('Questions answered')]);
    try {
      await withIntegrationFixture('opencode-question-limit', async (fixture) => {
        const { client } = fixture;
        const chatId = fixture.newChatId();
        const cursor = client.markEvents();
        const turn = await client.startChat(scriptedOpenCodeStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: 'Request concurrent answers.',
        }));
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
        for (const request of current) await answerQuestion(client, chatId, request);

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
            content: { raw: expect.stringContaining(denied ? 'Question declined' : `"${prompt}"="Continue"`) },
          });
        }
        expect(environment.model.requests()).toHaveLength(2);
        environment.model.scriptTurn([chatCompletionsText(reply)]);
        const nextCursor = client.markEvents();
        const next = await client.runChat(scriptedOpenCodeRunRequest({ chatId, command: 'Continue after the questions.' }));
        await waitForVisibleResponse({ fixture, chatId, turnId: next.turnId, marker: reply, afterIndex: nextCursor });
      }, {
        ...environment,
        async prepareWorkspace(dirs) {
          await environment.prepareWorkspace(dirs);
          const plugins = join(openCodePaths(dirs).globalConfig, 'plugins');
          await mkdir(plugins, { recursive: true });
          await writeFile(join(plugins, 'hold-refill.js'), `
export default {
  id: 'hold-refill',
  async setup(ctx) {
    await ctx.tool.hook('execute.before', async ({ tool, input }) => {
      if (tool === 'question' && input.questions[0].question === ${JSON.stringify(refill)}) {
        await fetch('http://127.0.0.1:${gate.port}/');
      }
    });
  },
};
`);
        },
      });
    } finally {
      release.resolve();
      gate.stop(true);
    }
  }, 120_000);

  test('auto-denies the excess approval and frees the cascaded slots before turn settlement', async () => {
    const markers = Array.from({ length: 17 }, (_, index) => `approval-${index + 1}`);
    const callId = 'call_parallel_approvals';
    const refill = 'fresh-approval';
    const reply = 'SCRIPTED_OPENCODE_APPROVAL_LIMIT_DONE';
    environment.model.scriptTurn([chatCompletionsToolUse(callId, 'parallel_approvals', {})]);
    const held = environment.model.scriptHeldTurn([chatCompletionsToolUse('call_refill_approval', 'refill_approval', {})]);
    environment.model.scriptTurn([chatCompletionsText(reply)]);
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
          await client.waitForEvent(
            (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
              && event.messages.some(({ message }) => message.type === 'tool-result' && message.toolId === callId),
            'the parallel approval tool result', { ...WAIT, afterIndex: cursor },
          );
          const rowsWhileHeld = broadcastRows(client, chatId, cursor);
          const visible = messagesOfType(rowsWhileHeld, 'permission-request');
          expect(visible).toHaveLength(16);
          const seen = new Set(visible.map(approvalMarker));
          expect(seen.size).toBe(16);
          expect(result.toolResults).toHaveLength(1);
          const [output] = result.toolResults;
          expect(output?.toolCallId).toBe(callId);
          expect(JSON.parse(output!.content)).toEqual(Object.fromEntries(markers.map(marker => [
            marker,
            'Tool.Error: User denied tool use',
          ])));
          const ids = visible.map(row => row.permissionOccurrenceId).sort();
          expect(await pendingRequests(client, chatId)).toEqual([]);
          expect(messagesOfType(rowsWhileHeld, 'permission-cancelled').map(row => row.permissionOccurrenceId).sort()).toEqual(ids);
          const heldTranscript = await client.getMessages(chatId);
          expect(messagesOfType(heldTranscript.messages, 'permission-cancelled').map(row => row.permissionOccurrenceId).sort()).toEqual(ids);
          expect(messagesOfType(heldTranscript.messages, 'permission-resolved')).toEqual([]);

          held.release();
          const replacement = await client.waitForTransientPermission(chatId, row => approvalMarker(row.message) === refill,
            { ...WAIT, afterIndex: cursor });
          expect((await pendingRequests(client, chatId)).map(row => row.permissionOccurrenceId))
            .toEqual([replacement.permissionOccurrenceId]);
          expect(await client.sendPermissionDecision({
            clientRequestId: crypto.randomUUID(), chatId,
            permissionOccurrenceId: replacement.permissionOccurrenceId, allow: true, alwaysAllow: false,
          })).toMatchObject({ status: 'accepted' });
          await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: reply, afterIndex: cursor });
          const transcript = await client.getMessages(chatId);
          const requested = [...ids, replacement.permissionOccurrenceId].sort();
          expect(messagesOfType(transcript.messages, 'permission-request').map(row => row.permissionOccurrenceId).sort())
            .toEqual(requested);
          expect(messagesOfType(transcript.messages, 'permission-cancelled').map(row => row.permissionOccurrenceId).sort())
            .toEqual(ids);
          expect(messagesOfType(transcript.messages, 'permission-resolved')).toEqual([
            expect.objectContaining({ permissionOccurrenceId: replacement.permissionOccurrenceId, allowed: true }),
          ]);
          expect(messagesOfType(transcript.messages, 'tool-result').find(row => row.toolId === 'call_refill_approval'))
            .toMatchObject({ isError: false });
          expect(messagesOfType(transcript.messages, 'permission-expired')).toEqual([]);
          expect(await pendingRequests(client, chatId)).toEqual([]);
          expectNotice(transcript.messages);
          const rows = broadcastRows(client, chatId, cursor);
          expect(messagesOfType(rows, 'permission-request').map(row => row.permissionOccurrenceId).sort()).toEqual(requested);
          expect(messagesOfType(rows, 'permission-cancelled').map(row => row.permissionOccurrenceId).sort()).toEqual(ids);
          expect(messagesOfType(rows, 'permission-expired')).toEqual([]);
          expectNotice(rows);
        } finally {
          held.release();
        }
      }, withApprovalTools(environment, { parallel_approvals: markers, refill_approval: [refill] }));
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

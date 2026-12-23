import { afterAll, afterEach, beforeAll, describe, expect, test } from 'bun:test';
import { parseAgentTurnReceipt, type AgentTurnReceipt } from '../../../contract/agent-turn-receipt.js';
import type { TranscriptExportResponse } from '../../../contract/chat-export-contracts.js';
import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import type { TranscriptMessage } from '../../../contract/chat-view.js';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import type { PrimaryWsServerMessage } from '../../../contract/ws-protocol.js';
import { assistantContents, messagesOfType, userContents } from '../../support/chat-assertions.js';
import {
  claudeModelInputText,
  claudeText,
  claudeThinking,
  claudeToolUse,
  type ClaudeScriptedBlock,
  type FakeClaudeModel,
  type RecordedClaudeModelRequest,
} from '../../support/fake-claude-model.js';
import { directScriptRunner, prepareScriptWorkspace, resultFromModelInput } from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import {
  LIVE_TURN_TIMEOUT_MS,
  reloadUntilNativeContains,
  reloadUntilNativeHasRows,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import { liveClaudeStartRequest } from '../../support/live-claude.js';
import {
  startScriptedClaudeTestEnvironment,
  type ScriptedClaudeTestEnvironment,
} from '../../support/scripted-claude.js';

const PROMPT = 'Synthetic progress prompt.';
const NOTE = 'Checking the synthetic fixture before the tool call.';
const DIRECTIVE_NOTE = `${NOTE}\n<garcon-get-chat-id />`;
const SCRIPT_NOTE = `${NOTE}\n<garcon-script>\nreturn chat_id()\n</garcon-script>`;
const FINAL_REPLY = 'Synthetic final answer.';
const RECEIVED = 'Synthetic script result received.';
const REQUEST_ID = 'req_scripted_progress';
const NO_VISIBLE_OUTPUT = '[Your previous response had no visible output. Please continue and produce a user-visible response.]';
const NO_RESPONSE_ERROR = 'Claude CLI completed the submitted message without producing a response.';

type NoteRow = 'assistant-progress' | 'thinking';

interface UpdateCase {
  readonly name: string;
  readonly label: string;
  readonly model: string;
  readonly requestId?: string;
  readonly rowType: NoteRow;
}

const updateCases: readonly UpdateCase[] = [
  {
    name: 'request-id',
    label: 'a Claude model that returns a request ID',
    model: 'claude-opus-5-6',
    requestId: REQUEST_ID,
    rowType: 'assistant-progress',
  },
  {
    name: 'no-request-id',
    label: 'the same Claude model without a request ID',
    model: 'claude-opus-5-6',
    rowType: 'thinking',
  },
  {
    name: 'routed',
    label: 'a routed model that returns a request ID',
    model: 'glm-5.4',
    requestId: REQUEST_ID,
    rowType: 'thinking',
  },
];

interface ReadChatRow {
  readonly ordinal: number;
  readonly message: { readonly type: string; readonly content?: unknown };
}

let environment: ScriptedClaudeTestEnvironment | undefined;

function environmentOrFail(): ScriptedClaudeTestEnvironment {
  if (!environment) throw new Error('Scripted Claude environment was not initialized.');
  return environment;
}

function startChat(fixture: IntegrationFixture, chatId: string, model: string) {
  return fixture.client.startChat({
    ...liveClaudeStartRequest({
      chatId,
      projectPath: fixture.executionDirs.project,
      command: PROMPT,
      permissionMode: 'bypassPermissions',
    }),
    model,
  });
}

function scriptUpdateToolTurns(model: FakeClaudeModel, requestId: string | undefined): void {
  const first: ClaudeScriptedBlock[] = [
    claudeThinking(''),
    claudeThinking(DIRECTIVE_NOTE),
    claudeToolUse('toolu_progress_directive', 'Bash', { command: 'echo synthetic-tool-output-a' }),
  ];
  const second: ClaudeScriptedBlock[] = [
    claudeThinking(SCRIPT_NOTE),
    claudeToolUse('toolu_progress_script', 'Bash', { command: 'echo synthetic-tool-output-b' }),
  ];
  model.scriptTurn(first, { requestId });
  model.scriptTurn(second, { requestId });
}

function scriptUpdateTurn(model: FakeClaudeModel, requestId: string | undefined): void {
  scriptUpdateToolTurns(model, requestId);
  model.scriptTurn([claudeText(FINAL_REPLY)], { requestId });
}

function scriptNotesOnlyTurn(model: FakeClaudeModel, requestId: string | undefined): void {
  model.scriptTurn([claudeThinking(DIRECTIVE_NOTE)], { requestId });
  model.scriptTurn([claudeThinking(SCRIPT_NOTE)], { requestId });
}

async function turnReceipt(
  fixture: IntegrationFixture,
  chatId: string,
  turnId: string | undefined,
): Promise<AgentTurnReceipt> {
  if (!turnId) throw new Error(`Missing turn identity for ${chatId}`);
  return parseAgentTurnReceipt(await fixture.client.get(
    `/api/v1/chats/turn-receipt?chatId=${chatId}&turnId=${turnId}`,
  ));
}

function noteTexts(messages: readonly TranscriptMessage[], type: NoteRow): string[] {
  return messagesOfType(messages, type).map((message) => message.content);
}

function expectedNoteTexts(sample: UpdateCase, type: NoteRow): string[] {
  return sample.rowType === type ? [DIRECTIVE_NOTE, SCRIPT_NOTE] : [];
}

function transcriptSignature(messages: readonly TranscriptMessage[]): string[] {
  return messages.map(({ message }) =>
    `${message.type}:${'content' in message && typeof message.content === 'string' ? message.content : ''}`);
}

function liveMessages(events: readonly PrimaryWsServerMessage[], chatId: string): TranscriptMessage[] {
  return events
    .filter((event): event is ChatMessagesMessage =>
      event.type === 'chat-messages' && event.chatId === chatId)
    .flatMap((event) => event.messages);
}

function disclosureNotices(messages: readonly TranscriptMessage[]) {
  return messagesOfType(messages, 'transcript-notice')
    .filter((notice) => notice.detail?.type === 'chat-id-disclosure');
}

function scriptResultRows(messages: readonly TranscriptMessage[]): TranscriptMessage[] {
  return messages.filter(({ message }) =>
    message.type === 'tool-result' && parseGarconScriptResultContent(message.content) !== null);
}

function modelInput(requests: readonly RecordedClaudeModelRequest[]): string {
  return requests.map((request) => JSON.stringify(request.body.messages)).join('\n');
}

function readChatRows(result: Record<string, unknown>): ReadChatRow[] {
  expect(result).toMatchObject({ status: 'ok', effects: [] });
  return result.value as ReadChatRow[];
}

function noteRowTypes(rows: readonly ReadChatRow[]): string[] {
  return rows
    .filter(({ message }) => message.content === DIRECTIVE_NOTE || message.content === SCRIPT_NOTE)
    .map(({ message }) => message.type);
}

function occurrences(text: string, needle: string): number {
  return text.split(needle).length - 1;
}

async function exportMarkdown(fixture: IntegrationFixture, chatId: string, exclude = ''): Promise<string> {
  const response = await fixture.client.get<TranscriptExportResponse>(
    `/api/v1/chats/export?chatId=${chatId}&format=markdown${exclude}`,
  );
  return response.document;
}

describe('scripted Claude progress updates', () => {
  beforeAll(async () => {
    environment = await startScriptedClaudeTestEnvironment();
  });

  afterAll(() => {
    environment?.dispose();
  });

  afterEach(() => {
    environment?.model.reset();
  });

  test.each(updateCases)('$label: a readable thinking block is $rowType live, and its commands run nothing', async (sample) => {
    const { model, serverEnvironment } = environmentOrFail();
    scriptUpdateToolTurns(model, sample.requestId);
    const reply = model.scriptHeldTurn([claudeText(FINAL_REPLY)]);

    try {
      await withIntegrationFixture(`claude-scripted-progress-live-${sample.name}`, async (fixture) => {
        const chatId = fixture.newChatId();
        const requestStart = model.markRequests();
        const cursor = fixture.client.markEvents();
        const turn = await startChat(fixture, chatId, sample.model);
        await reply.requested;
        await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
            && event.messages.some((entry) => entry.message.type === 'tool-result'
              && entry.message.toolId === 'toolu_progress_script'),
          `the second tool result for ${chatId}`,
          { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
        try {
          const beforeReply = liveMessages(fixture.client.eventsSince(cursor), chatId);
          expect(noteTexts(beforeReply, 'assistant-progress'))
            .toEqual(expectedNoteTexts(sample, 'assistant-progress'));
          expect(noteTexts(beforeReply, 'thinking')).toEqual(expectedNoteTexts(sample, 'thinking'));
          expect(messagesOfType(beforeReply, 'assistant-message')).toEqual([]);
        } finally {
          reply.release();
        }
        await waitForVisibleResponse({
          fixture, chatId, turnId: turn.turnId, marker: FINAL_REPLY, afterIndex: cursor,
        });

        const live = await fixture.client.getMessages(chatId);
        expect(userContents(live.messages)).toEqual([PROMPT]);
        expect(noteTexts(live.messages, 'assistant-progress')).toEqual(
          expectedNoteTexts(sample, 'assistant-progress'),
        );
        expect(noteTexts(live.messages, 'thinking')).toEqual(expectedNoteTexts(sample, 'thinking'));
        expect(assistantContents(live.messages)).toEqual([FINAL_REPLY]);
        expect(await turnReceipt(fixture, chatId, turn.turnId)).toMatchObject({
          state: 'completed',
          output: { availability: 'available', text: FINAL_REPLY },
        });

        expect(disclosureNotices(live.messages)).toEqual([]);
        expect(scriptResultRows(live.messages)).toEqual([]);
        expect(messagesOfType(live.messages, 'garcon-script-tool-use')).toEqual([]);
        const requests = model.requestsSince(requestStart);
        expect(requests).toHaveLength(3);
        expect(modelInput(requests)).not.toContain('<garcon-chat-id>');
        expect(modelInput(requests)).not.toContain('<garcon-script-result>');

        const read = directScriptRunner(fixture, fixture.newChatId(), 'progress read');
        const isProgress = sample.rowType === 'assistant-progress';
        expect(noteRowTypes(readChatRows(await read(`return read_chat("${chatId}")["messages"]`))))
          .toEqual(isProgress ? [sample.rowType, sample.rowType] : []);
        expect(noteRowTypes(readChatRows(await read(
          `return read_chat("${chatId}", include=["reasoning"])["messages"]`,
        )))).toEqual([sample.rowType, sample.rowType]);
        expect(occurrences(await exportMarkdown(fixture, chatId, '&exclude=reasoning'), NOTE))
          .toBe(isProgress ? 2 : 0);
        expect(occurrences(await exportMarkdown(fixture, chatId), NOTE)).toBe(2);
        model.assertSettled();
      }, {
        serverEnvironment,
        prepareControllerWorkspace: prepareScriptWorkspace({ read_chat: 'allow', read_chat_details: 'allow' }),
      });
    } finally {
      reply.release();
    }
  }, 120_000);

  test.each(updateCases)('$label: a native reload returns the same $rowType rows', async (sample) => {
    const { model, serverEnvironment } = environmentOrFail();
    scriptUpdateTurn(model, sample.requestId);

    await withIntegrationFixture(`claude-scripted-progress-reload-${sample.name}`, async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await startChat(fixture, chatId, sample.model);
      await waitForVisibleResponse({
        fixture, chatId, turnId: turn.turnId, marker: FINAL_REPLY, afterIndex: cursor,
      });
      const live = await fixture.client.getMessages(chatId);

      await reloadUntilNativeContains(fixture, chatId, FINAL_REPLY);
      const reloaded = await fixture.client.getMessages(chatId);
      expect(transcriptSignature(reloaded.messages)).toEqual(transcriptSignature(live.messages));
      expect(noteTexts(reloaded.messages, 'assistant-progress')).toEqual(
        expectedNoteTexts(sample, 'assistant-progress'),
      );
      expect(noteTexts(reloaded.messages, 'thinking')).toEqual(expectedNoteTexts(sample, 'thinking'));
      model.assertSettled();
    }, { serverEnvironment });
  }, 120_000);

  test('a turn that first ends on a progress update continues and keeps the update as conversation', async () => {
    const { model, serverEnvironment } = environmentOrFail();
    model.scriptTurn([claudeThinking(DIRECTIVE_NOTE)], { requestId: REQUEST_ID });
    model.scriptTurn([claudeText(FINAL_REPLY)], { requestId: REQUEST_ID });

    await withIntegrationFixture('claude-scripted-progress-continuation', async (fixture) => {
      const chatId = fixture.newChatId();
      const requestStart = model.markRequests();
      const cursor = fixture.client.markEvents();
      const turn = await startChat(fixture, chatId, 'claude-opus-5-6');
      await waitForVisibleResponse({
        fixture, chatId, turnId: turn.turnId, marker: FINAL_REPLY, afterIndex: cursor,
      });

      const live = await fixture.client.getMessages(chatId);
      expect(noteTexts(live.messages, 'assistant-progress')).toEqual([DIRECTIVE_NOTE]);
      expect(noteTexts(live.messages, 'thinking')).toEqual([]);
      expect(userContents(live.messages)).toEqual([PROMPT]);
      expect(assistantContents(live.messages)).toEqual([FINAL_REPLY]);
      const requests = model.requestsSince(requestStart);
      expect(requests).toHaveLength(2);
      expect(modelInput(requests.slice(1))).toContain(NO_VISIBLE_OUTPUT);
      expect(await turnReceipt(fixture, chatId, turn.turnId)).toMatchObject({
        state: 'completed',
        output: { availability: 'available', text: FINAL_REPLY },
      });

      await reloadUntilNativeContains(fixture, chatId, FINAL_REPLY);
      const reloaded = await fixture.client.getMessages(chatId);
      expect(transcriptSignature(reloaded.messages)).toEqual(transcriptSignature(live.messages));
      expect(noteTexts(reloaded.messages, 'assistant-progress')).toEqual([DIRECTIVE_NOTE]);
      model.assertSettled();
    }, { serverEnvironment });
  }, 120_000);

  test('a turn that ends on progress updates alone finishes with no final response', async () => {
    const { model, serverEnvironment } = environmentOrFail();
    scriptNotesOnlyTurn(model, REQUEST_ID);

    await withIntegrationFixture('claude-scripted-progress-notes-only', async (fixture) => {
      const chatId = fixture.newChatId();
      const requestStart = model.markRequests();
      const cursor = fixture.client.markEvents();
      const turn = await startChat(fixture, chatId, 'claude-opus-5-6');
      expect(await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });

      const live = await fixture.client.getMessages(chatId);
      expect(noteTexts(live.messages, 'assistant-progress')).toEqual([DIRECTIVE_NOTE, SCRIPT_NOTE]);
      expect(assistantContents(live.messages)).toEqual([]);
      expect(JSON.stringify(live.messages)).not.toContain(NO_RESPONSE_ERROR);
      expect(model.requestsSince(requestStart)).toHaveLength(2);
      expect(await turnReceipt(fixture, chatId, turn.turnId)).toMatchObject({
        state: 'completed',
        output: { availability: 'unavailable', reason: 'no-final-response' },
      });

      const reloaded = await reloadUntilNativeHasRows(fixture, chatId,
        (rows) => noteTexts(rows, 'assistant-progress').length === 2, 'the progress updates');
      expect(transcriptSignature(reloaded.messages)).toEqual(transcriptSignature(live.messages));
      model.assertSettled();
    }, { serverEnvironment });
  }, 120_000);

  test.each(updateCases.filter((sample) => sample.rowType === 'thinking'))(
    '$label: a turn with only thinking rows and an empty result still fails',
    async (sample) => {
      const { model, serverEnvironment } = environmentOrFail();
      scriptNotesOnlyTurn(model, sample.requestId);

      await withIntegrationFixture(`claude-scripted-progress-thinking-only-${sample.name}`, async (fixture) => {
        const chatId = fixture.newChatId();
        const cursor = fixture.client.markEvents();
        const turn = await startChat(fixture, chatId, sample.model);
        expect(await fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        })).toMatchObject({ type: 'agent-run-failed', error: NO_RESPONSE_ERROR });
        await fixture.client.waitForProcessing(chatId, false, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });

        const live = await fixture.client.getMessages(chatId);
        expect(noteTexts(live.messages, 'thinking')).toEqual([DIRECTIVE_NOTE, SCRIPT_NOTE]);
        expect(assistantContents(live.messages)).toEqual([]);
        expect(await turnReceipt(fixture, chatId, turn.turnId)).toMatchObject({
          state: 'failed',
          error: NO_RESPONSE_ERROR,
          output: { availability: 'unavailable', reason: 'no-final-response' },
        });
        model.assertSettled();
      }, { serverEnvironment });
    },
    120_000,
  );

  test('the same chat ID request and script in assistant text do run', async () => {
    const { model, serverEnvironment } = environmentOrFail();
    model.scriptTurn([claudeText(DIRECTIVE_NOTE)], { requestId: REQUEST_ID });
    model.scriptTurn([claudeText(SCRIPT_NOTE)], { requestId: REQUEST_ID });
    model.scriptTurn([claudeText(RECEIVED)], { requestId: REQUEST_ID });

    await withIntegrationFixture('claude-scripted-progress-commands', async (fixture) => {
      const chatId = fixture.newChatId();
      const requestStart = model.markRequests();
      const cursor = fixture.client.markEvents();
      await startChat(fixture, chatId, 'claude-opus-5-6');
      const received = await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
          && event.messages.some((entry) => entry.message.type === 'assistant-message'
            && entry.message.content === RECEIVED),
        'the response to the script result',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: fixture.client.events().lastIndexOf(received) + 1,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });

      const page = await fixture.client.getMessages(chatId);
      expect(disclosureNotices(page.messages)).toEqual([expect.objectContaining({
        content: `Sent chat ID ${chatId} to agent.`,
        detail: { type: 'chat-id-disclosure' },
      })]);
      expect(messagesOfType(page.messages, 'garcon-script-tool-use')).toHaveLength(1);
      expect(scriptResultRows(page.messages)).toHaveLength(1);
      const requests = model.requestsSince(requestStart);
      expect(requests).toHaveLength(3);
      const [afterDirective, afterScript] = requests.slice(1);
      if (!afterDirective || !afterScript) throw new Error('Missing a request that follows a command');
      expect(JSON.stringify(afterDirective.body.messages)).toContain(`<garcon-chat-id>${chatId}</garcon-chat-id>`);
      expect(resultFromModelInput(claudeModelInputText(afterScript))).toMatchObject({
        status: 'ok',
        value: chatId,
      });
      model.assertSettled();
    }, {
      serverEnvironment,
      prepareControllerWorkspace: prepareScriptWorkspace(),
    });
  }, 120_000);
});

import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import type { TranscriptMessage } from '../../../contract/chat-view.js';
import type { ChatMessagesMessage, ChatSessionStoppedMessage } from '../../../contract/ws-events.js';
import {
  assistantContents,
  messagesOfType,
  userContents,
} from '../../support/chat-assertions.js';
import {
  chatCompletionsText,
  chatCompletionsToolUse,
  type ChatCompletionsFault,
  type HeldChatCompletionsTurn,
} from '../../support/fake-chat-completions-model.js';
import type { ChatMessagesPage } from '../../support/garcon-client.js';
import {
  withIntegrationFixture,
  type IntegrationFixture,
  type IntegrationFixtureOptions,
} from '../../support/integration-fixture.js';
import {
  LIVE_TURN_TIMEOUT_MS,
  reloadFromNativeHistory,
  waitForInterruptedTurn,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  openCodeNativeSession,
  readOpenCodeSessionRows,
  readExecutionSupervisorStates,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  waitForSupervisorExit,
  type OpenCodeSessionRows,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

const CHECKPOINT = '<conversation-checkpoint>';
const HIGH_USAGE = {
  prompt_tokens: 94_000,
  completion_tokens: 1_000,
  total_tokens: 95_000,
};

let environment: ScriptedOpenCodeTestEnvironment | undefined;

describe.skipIf(process.platform !== 'linux')('OpenCode V2 automatic compaction against a scripted model', () => {
  beforeEach(() => {
    environment = startScriptedOpenCodeTestEnvironment({ autoCompact: true });
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test('[TLV5-OPENCODE.01-SCRIPTED-01] [TLV5-OPENCODE.01-SCRIPTED-05] threshold compaction shows a boundary and pins native markers', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('THRESHOLD_PROMPT');
    const toolOutput = marker('THRESHOLD_TOOL_OUTPUT');
    const summary = marker('THRESHOLD_SUMMARY');
    const answer = marker('THRESHOLD_ANSWER');
    const command = `printf %s ${toolOutput}`;
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptTurn([chatCompletionsToolUse(
      'call_threshold_compaction',
      'shell',
      { command },
      { usage: HIGH_USAGE },
    )]);
    testEnvironment.model.scriptTurn([chatCompletionsText(`## Objective\n- ${summary}`)]);
    testEnvironment.model.scriptTurn([chatCompletionsText(answer)]);

    await withIntegrationFixture('opencode-scripted-threshold-compaction', async (fixture) => {
      const chatId = fixture.newChatId();
      const eventCursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: prompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: answer,
        afterIndex: eventCursor,
      });

      const live = await fixture.client.getMessages(chatId);
      expect(live.messages.map((entry) => entry.message.type)).toEqual([
        'user-message',
        'bash-tool-use',
        'tool-result',
        'compaction',
        'assistant-message',
      ]);
      expect(userContents(live.messages)).toEqual([prompt]);
      expect(assistantContents(live.messages)).toEqual([answer]);
      expect(messagesOfType(live.messages, 'bash-tool-use')).toEqual([
        expect.objectContaining({ command }),
      ]);
      expect(JSON.stringify(messagesOfType(live.messages, 'tool-result'))).toContain(toolOutput);
      expect(messagesOfType(live.messages, 'compaction')).toEqual([
        expect.objectContaining({ trigger: 'auto' }),
      ]);
      expectLiveCompactionBoundary(fixture, eventCursor, live, answer);
      expectCompactionInternalsHidden(live.messages, [summary]);
      expectTurnTerminalCount(fixture, eventCursor, chatId, turn.turnId, 'agent-run-finished');
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(3);

      const native = await openCodeNativeSession(fixture, chatId);
      expectNativeCompaction(readOpenCodeSessionRows(native));
      testEnvironment.model.assertSettled();

      const liveProjection = renderingProjection(live.messages);
      const previousSupervisors = await readExecutionSupervisorStates(fixture);
      expect(previousSupervisors).toHaveLength(1);
      await fixture.restartGarcon({
        beforeStart: () => waitForSupervisorExit(previousSupervisors),
      });
      const restored = await fixture.client.getMessages(chatId);
      expect(renderingProjection(restored.messages)).toEqual(liveProjection);

      await reloadFromNativeHistory(fixture, chatId);
      const imported = await fixture.client.getMessages(chatId);
      expect(imported.transcriptViewId).not.toBe(restored.transcriptViewId);
      expect(renderingProjection(imported.messages)).toEqual(liveProjection);
      expect(messagesOfType(imported.messages, 'compaction')).toHaveLength(1);
      expectCompactionInternalsHidden(imported.messages, [summary]);
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-OPENCODE.01-SCRIPTED-02] first-turn overflow compacts without replay and continues', async () => {
    await exerciseFirstTurnOverflow({
      kind: 'http-error',
      status: 400,
      message: marker('NO_REPLAY_OVERFLOW'),
      code: 'context_length_exceeded',
    });
  }, 120_000);

  test('compacts after an HTTP 400 request body overflow', async () => {
    await exerciseFirstTurnOverflow({ kind: 'http-error', status: 400, message: 'Request body too large' });
  }, 120_000);

  test('reports a multimodal size error without attempting compaction', async () => {
    const { model } = requireEnvironment();
    const message = 'multimodal data size is too large';
    model.scriptFault({ kind: 'http-error', status: 400, message });
    await withIntegrationFixture('opencode-media-limit', async (fixture) => {
      const chatId = fixture.newChatId();
      const afterIndex = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('MEDIA_LIMIT'),
      }));
      expect(await fixture.client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS }))
        .toMatchObject({ type: 'agent-run-failed', error: message });
      const page = await fixture.client.getMessages(chatId);
      expect(page.messages.map(({ message }) => message.type)).toEqual(['user-message', 'error']);
      expect(model.requests()).toHaveLength(1);
      model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-OPENCODE.01-SCRIPTED-03] overflow continues the same operation without replaying the user row', async () => {
    const testEnvironment = requireEnvironment();
    const firstPrompt = marker('REPLAY_FIRST_PROMPT');
    const firstAnswer = marker('REPLAY_FIRST_ANSWER');
    const secondPrompt = marker('REPLAY_SECOND_PROMPT');
    const overflow = marker('REPLAY_OVERFLOW');
    const summary = marker('REPLAY_SUMMARY');
    const secondAnswer = marker('REPLAY_SECOND_ANSWER');
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptTurn([chatCompletionsText(firstAnswer)]);
    testEnvironment.model.scriptFault({
      kind: 'http-error',
      status: 400,
      message: overflow,
      code: 'context_length_exceeded',
    });
    testEnvironment.model.scriptTurn([chatCompletionsText(`## Objective\n- ${summary}`)]);
    testEnvironment.model.scriptTurn([chatCompletionsText(secondAnswer)]);

    await withIntegrationFixture('opencode-scripted-overflow-replay', async (fixture) => {
      const chatId = fixture.newChatId();
      const firstCursor = fixture.client.markEvents();
      const firstTurn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: firstPrompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: firstTurn.turnId,
        marker: firstAnswer,
        afterIndex: firstCursor,
      });

      const secondCursor = fixture.client.markEvents();
      const secondTurn = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId,
        command: secondPrompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: secondTurn.turnId,
        marker: secondAnswer,
        afterIndex: secondCursor,
      });

      const transcript = await fixture.client.getMessages(chatId);
      expect(transcript.messages.map((entry) => entry.message.type)).toEqual([
        'user-message',
        'assistant-message',
        'user-message',
        'compaction',
        'assistant-message',
      ]);
      expect(userContents(transcript.messages)).toEqual([firstPrompt, secondPrompt]);
      expect(assistantContents(transcript.messages)).toEqual([firstAnswer, secondAnswer]);
      expect(messagesOfType(transcript.messages, 'compaction')).toEqual([
        expect.objectContaining({ trigger: 'auto' }),
      ]);
      expectLiveCompactionBoundary(fixture, secondCursor, transcript, secondAnswer);
      expectCompactionInternalsHidden(transcript.messages, [overflow, summary]);
      expectTurnTerminalCount(
        fixture,
        secondCursor,
        chatId,
        secondTurn.turnId,
        'agent-run-finished',
      );
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(4);

      const native = await openCodeNativeSession(fixture, chatId);
      const rows = readOpenCodeSessionRows(native);
      const prompts = rows.messages.filter((row) => row.data.text === secondPrompt);
      expect(prompts).toHaveLength(1);
      expect(prompts[0]?.id).toMatch(/^msg_[0-9a-f]{32}$/);
      expect(rows.messages.filter((row) => row.data.type === 'compaction')).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-OPENCODE.01-SCRIPTED-04] interruption during summary and continuation leaves the next turn clean', async () => {
    await exerciseInterruptedCompaction('summary');
    await exerciseInterruptedCompaction('continuation');
  }, 180_000);

  test('[TLV5-L07.09-OPENCODE-SCRIPTED-01] [TLV5-L11.03-OPENCODE-SCRIPTED-02] an uncompactable session fails visibly on its owning operation while a peer is held', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('UNCOMPACTABLE_PROMPT');
    const overflow = marker('UNCOMPACTABLE_OVERFLOW');
    const summaryOverflow = marker('UNCOMPACTABLE_SUMMARY_OVERFLOW');
    const peerPrompt = marker('UNCOMPACTABLE_PEER_PROMPT');
    const peerReply = marker('UNCOMPACTABLE_PEER_REPLY');
    const requestCursor = testEnvironment.model.markRequests();
    const heldPeer = testEnvironment.model.scriptHeldTurn([chatCompletionsText(peerReply)]);
    testEnvironment.model.scriptFault({
      kind: 'http-error',
      status: 400,
      message: overflow,
      code: 'context_length_exceeded',
    });
    testEnvironment.model.scriptFault({
      kind: 'http-error',
      status: 400,
      message: summaryOverflow,
      code: 'context_length_exceeded',
    });

    await withIntegrationFixture('opencode-scripted-uncompactable', async (fixture) => {
      const { client } = fixture;
      const peerId = fixture.newChatId();
      const peerCursor = client.markEvents();
      const peerLedger = transcriptLedgerPath(fixture.dirs.workspace, peerId);
      try {
        const peer = await client.startChat(scriptedOpenCodeStartRequest({
          chatId: peerId, projectPath: fixture.dirs.project, command: peerPrompt,
        }));
        const peerRequest = await heldPeer.requested;
        expect(peerRequest.lastUserText).toBe(peerPrompt);
        const peerNative = await openCodeNativeSession(fixture, peerId);
        expect(peerRequest.sessionIdHeader).toBe(peerNative.agentSessionId);
        const peerBefore = probeTranscriptLedger(peerLedger);
        expect(peerBefore.some(({ kind }) => kind === 'run-ended')).toBe(false);

        const chatId = fixture.newChatId();
        const eventCursor = client.markEvents();
        const turn = await client.startChat(scriptedOpenCodeStartRequest({
          chatId, projectPath: fixture.dirs.project, command: prompt,
        }));
        const terminal = await client.waitForTurnTerminal(chatId, turn.turnId, {
          afterIndex: eventCursor,
          timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
        expect(terminal).toMatchObject({ type: 'agent-run-failed', chatId, turnId: turn.turnId });
        await client.waitForProcessing(chatId, false, {
          afterIndex: eventCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });

        const transcript = await client.getMessages(chatId);
        expect(transcript.messages.map(({ message }) => message.type)).toEqual(['user-message', 'error']);
        expect(userContents(transcript.messages)).toEqual([prompt]);
        const error = transcript.messages[1]!;
        expect(error.message).toMatchObject({
          content: expect.stringContaining(
            'OpenCode compaction failed',
          ),
        });
        const live = client.eventsSince(eventCursor);
        const terminalIndex = live.indexOf(terminal);
        expect(terminalIndex).toBeGreaterThanOrEqual(0);
        const liveError = live.slice(0, terminalIndex)
          .flatMap(event => {
            if (event.type !== 'chat-messages' || event.chatId !== chatId) return [];
            expect(event.transcriptViewId).toBe(transcript.transcriptViewId);
            return event.messages.filter(({ message }) => message.type === 'error');
          });
        expect(liveError).toEqual([error]);
        const failed = probeTranscriptLedger(transcriptLedgerPath(fixture.dirs.workspace, chatId));
        expect(failed.filter(({ kind }) => kind === 'provider-row')).toEqual([
          expect.objectContaining({ ordinal: error.ordinal, value: expect.objectContaining({ type: 'error' }) }),
        ]);
        expect(failed.filter(({ kind }) => kind === 'run-ended')).toEqual([
          expect.objectContaining({
            ordinal: error.ordinal + 1,
            value: expect.objectContaining({ outcome: 'failed', origin: 'provider' }),
          }),
        ]);
        expectCompactionInternalsHidden(transcript.messages, [overflow, summaryOverflow]);
        expectTurnTerminalCount(fixture, eventCursor, chatId, turn.turnId, 'agent-run-failed');
        expect(probeTranscriptLedger(peerLedger)).toEqual(peerBefore);

        const failedNative = await openCodeNativeSession(fixture, chatId);
        expect(failedNative.agentSessionId).not.toBe(peerNative.agentSessionId);
        expect(await readExecutionSupervisorStates(fixture)).toHaveLength(1);
        expect(readOpenCodeSessionRows(failedNative).messages.some(({ data }) =>
          data.type === 'compaction' && data.reason === 'auto' && data.status === 'failed')).toBe(true);
        expect(testEnvironment.model.requestsSince(requestCursor).map(({ sessionIdHeader }) => sessionIdHeader))
          .toEqual([peerNative.agentSessionId, failedNative.agentSessionId, failedNative.agentSessionId]);
        heldPeer.release();
        await waitForVisibleResponse({ fixture, chatId: peerId, turnId: peer.turnId, marker: peerReply, afterIndex: peerCursor });
        const peerAfter = probeTranscriptLedger(peerLedger);
        expect(peerAfter.slice(0, peerBefore.length)).toEqual(peerBefore);
        expect(peerAfter.slice(peerBefore.length)).toEqual([
          expect.objectContaining({ kind: 'provider-row', value: expect.objectContaining({ content: peerReply }) }),
          expect.objectContaining({ kind: 'run-ended', value: expect.objectContaining({ outcome: 'finished' }) }),
        ]);
        testEnvironment.model.assertSettled();
      } finally {
        heldPeer.release();
      }
    }, withScriptedOpenCode());
  }, 120_000);

  test('manual compaction runs as its own turn with a boundary row and hidden internals', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('MANUAL_PROMPT');
    const answer = marker('MANUAL_ANSWER');
    const summary = marker('MANUAL_SUMMARY');
    const followUpPrompt = marker('MANUAL_FOLLOWUP_PROMPT');
    const followUpAnswer = marker('MANUAL_FOLLOWUP_ANSWER');
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptTurn([chatCompletionsText(answer)]);
    testEnvironment.model.scriptTurn([chatCompletionsText(`## Objective\n- ${summary}`)]);

    await withIntegrationFixture('opencode-manual-compaction', async (fixture) => {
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
        marker: answer,
        afterIndex: cursor,
      });

      const compactCursor = fixture.client.markEvents();
      const compact = await fixture.client.post<{ turnId: string }>('/api/v1/chats/compact', {
        clientRequestId: crypto.randomUUID(),
        chatId,
      });
      const compactTerminal = await fixture.client.waitForTurnTerminal(
        chatId,
        compact.turnId,
        { afterIndex: compactCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expect(compactTerminal.type).toBe('agent-run-finished');
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: compactCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });

      const compacted = await fixture.client.getMessages(chatId);
      const boundaries = messagesOfType(compacted.messages, 'compaction');
      expect(boundaries).toHaveLength(1);
      expect(boundaries[0]).toMatchObject({ trigger: 'manual' });
      expect(userContents(compacted.messages)).toEqual([prompt]);
      expect(assistantContents(compacted.messages)).toEqual([answer]);
      expect(JSON.stringify(compacted.messages)).not.toContain(summary);
      expect(JSON.stringify(compacted.messages)).not.toContain(CHECKPOINT);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(2);
      testEnvironment.model.assertSettled();

      const native = await openCodeNativeSession(fixture, chatId);
      const rows = readOpenCodeSessionRows(native);
      expect(rows.messages.some((row) => (
        row.data.type === 'compaction' && row.data.reason === 'manual' && row.data.status === 'completed'
      ))).toBe(true);

      await reloadFromNativeHistory(fixture, chatId);
      const imported = await fixture.client.getMessages(chatId);
      const importedBoundaries = messagesOfType(imported.messages, 'compaction');
      expect(importedBoundaries).toHaveLength(1);
      expect(importedBoundaries[0]).toMatchObject({ trigger: 'manual' });
      expect(JSON.stringify(imported.messages)).not.toContain(summary);

      testEnvironment.model.scriptTurn([chatCompletionsText(followUpAnswer)]);
      const followUpCursor = fixture.client.markEvents();
      const followUp = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId,
        command: followUpPrompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: followUp.turnId,
        marker: followUpAnswer,
        afterIndex: followUpCursor,
      });
      expect(userContents((await fixture.client.getMessages(chatId)).messages))
        .toEqual([prompt, followUpPrompt]);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('a transient summary fault is retried by the provider loop and still publishes one boundary', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('RETRIED_MANUAL_PROMPT');
    const answer = marker('RETRIED_MANUAL_ANSWER');
    const summaryFault = marker('RETRIED_MANUAL_FAULT');
    const summary = marker('RETRIED_MANUAL_SUMMARY');
    const requestCursor = testEnvironment.model.markRequests();
    testEnvironment.model.scriptTurn([chatCompletionsText(answer)]);
    testEnvironment.model.scriptFault({
      kind: 'http-error',
      status: 500,
      message: summaryFault,
    });
    testEnvironment.model.scriptTurn([chatCompletionsText(`## Objective\n- ${summary}`)]);

    await withIntegrationFixture('opencode-manual-compaction-retried', async (fixture) => {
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
        marker: answer,
        afterIndex: cursor,
      });

      const compactCursor = fixture.client.markEvents();
      const compact = await fixture.client.post<{ turnId: string }>('/api/v1/chats/compact', {
        clientRequestId: crypto.randomUUID(),
        chatId,
      });
      const terminal = await fixture.client.waitForTurnTerminal(
        chatId,
        compact.turnId,
        { afterIndex: compactCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expect(terminal.type).toBe('agent-run-finished');
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: compactCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });

      const transcript = await fixture.client.getMessages(chatId);
      const boundaries = messagesOfType(transcript.messages, 'compaction');
      expect(boundaries).toHaveLength(1);
      expect(boundaries[0]).toMatchObject({ trigger: 'manual' });
      expect(JSON.stringify(transcript.messages)).not.toContain(summary);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(3);
      testEnvironment.model.assertSettled();

      await reloadFromNativeHistory(fixture, chatId);
      const imported = await fixture.client.getMessages(chatId);
      expect(messagesOfType(imported.messages, 'compaction')).toHaveLength(1);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('repeated manual compactions each publish one boundary row', async () => {
    const testEnvironment = requireEnvironment();
    const prompt = marker('REPEATED_PROMPT');
    const answer = marker('REPEATED_ANSWER');
    const firstSummary = marker('REPEATED_FIRST_SUMMARY');
    const secondSummary = marker('REPEATED_SECOND_SUMMARY');
    testEnvironment.model.scriptTurn([chatCompletionsText(answer)]);
    testEnvironment.model.scriptTurn([chatCompletionsText(`## Objective\n- ${firstSummary}`)]);
    const between = marker('BETWEEN_COMPACTIONS');
    testEnvironment.model.scriptTurn([chatCompletionsText(between)]);
    testEnvironment.model.scriptTurn([chatCompletionsText(`## Objective\n- ${secondSummary}`)]);

    await withIntegrationFixture('opencode-manual-compaction-repeated', async (fixture) => {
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
        marker: answer,
        afterIndex: cursor,
      });

      for (const summary of [firstSummary, secondSummary]) {
        const compactCursor = fixture.client.markEvents();
        const compact = await fixture.client.post<{ turnId: string }>('/api/v1/chats/compact', {
          clientRequestId: crypto.randomUUID(),
          chatId,
        });
        const terminal = await fixture.client.waitForTurnTerminal(
          chatId,
          compact.turnId,
          { afterIndex: compactCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
        expect(terminal.type).toBe('agent-run-finished');
        await fixture.client.waitForProcessing(chatId, false, {
          afterIndex: compactCursor,
          timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
        if (summary === firstSummary) {
          const afterIndex = fixture.client.markEvents();
          const next = await fixture.client.runChat(scriptedOpenCodeRunRequest({ chatId, command: marker('NEXT') }));
          await waitForVisibleResponse({ fixture, chatId, turnId: next.turnId, marker: between, afterIndex });
        }
      }

      const transcript = await fixture.client.getMessages(chatId);
      const boundaries = messagesOfType(transcript.messages, 'compaction');
      expect(boundaries).toHaveLength(2);
      expect(boundaries.every((boundary) => boundary.trigger === 'manual')).toBe(true);
      expect(JSON.stringify(transcript.messages)).not.toContain(firstSummary);
      expect(JSON.stringify(transcript.messages)).not.toContain(secondSummary);

      await reloadFromNativeHistory(fixture, chatId);
      const imported = await fixture.client.getMessages(chatId);
      expect(messagesOfType(imported.messages, 'compaction')).toHaveLength(2);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('keeps a fresh fork notice for the user and stops manual compaction without an error', async () => {
    const { model } = requireEnvironment();
    const answer = marker('SOURCE');
    const forkAnswer = marker('FORK');
    const resumed = marker('RESUMED');
    model.scriptTurn([chatCompletionsText(answer)]);
    await withIntegrationFixture('opencode-manual-fork-stop', async fixture => {
      const { client } = fixture;
      const sourceChatId = fixture.newChatId();
      const chatId = fixture.newChatId();
      const cursor = client.markEvents();
      const source = await client.startChat(scriptedOpenCodeStartRequest({
        chatId: sourceChatId, projectPath: fixture.dirs.project, command: 'Start a session.',
      }));
      await waitForVisibleResponse({ fixture, chatId: sourceChatId, turnId: source.turnId, marker: answer, afterIndex: cursor });
      await client.forkChat({ sourceChatId, chatId });
      const compact = () => client.post<{ turnId: string }>('/api/v1/chats/compact', {
        chatId, clientRequestId: crypto.randomUUID(),
      });
      const before = client.markEvents();
      const refused = await compact();
      const failure = await client.waitForTurnTerminal(chatId, refused.turnId, {
        afterIndex: before, timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      expect(failure).toMatchObject({ type: 'agent-run-failed', error: expect.stringContaining('first prompt') });
      expect(model.requests()).toHaveLength(1);
      const run = async (command: string, response: string) => {
        model.scriptTurn([chatCompletionsText(response)]);
        const afterIndex = client.markEvents();
        const turn = await client.runChat(scriptedOpenCodeRunRequest({ chatId, command }));
        await waitForVisibleResponse({ fixture, chatId, turnId: turn.turnId, marker: response, afterIndex });
      };
      await run('Continue the fork.', forkAnswer);
      const held = model.scriptHeldTurn([chatCompletionsText('Unexpected summary')]);
      const stopCursor = client.markEvents();
      try {
        const active = await compact();
        await held.requested;
        await stopChat(fixture, chatId, active.turnId);
        expect(client.eventsSince(stopCursor).filter(event =>
          event.type === 'agent-run-failed' && event.turnId === active.turnId,
        )).toHaveLength(0);
        await run('After interrupted compaction.', resumed);
      } finally {
        held.release();
      }
      const transcript = await client.getMessages(chatId);
      expect(messagesOfType(transcript.messages, 'compaction')).toHaveLength(0);
      expect(assistantContents(transcript.messages)).toEqual([answer, forkAnswer, resumed]);
      expect(model.requests()).toHaveLength(4);
      model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);
});

async function exerciseFirstTurnOverflow(
  fault: Extract<ChatCompletionsFault, { kind: 'http-error' }>,
): Promise<void> {
  const testEnvironment = requireEnvironment();
  const prompt = marker('NO_REPLAY_PROMPT');
  const summary = marker('NO_REPLAY_SUMMARY');
  const answer = marker('NO_REPLAY_ANSWER');
  const requestCursor = testEnvironment.model.markRequests();
  testEnvironment.model.scriptFault(fault);
  testEnvironment.model.scriptTurn([chatCompletionsText(`## Objective\n- ${summary}`)]);
  testEnvironment.model.scriptTurn([chatCompletionsText(answer)]);

  await withIntegrationFixture('opencode-scripted-overflow-no-replay', async (fixture) => {
    const chatId = fixture.newChatId();
    const eventCursor = fixture.client.markEvents();
    const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
      chatId,
      projectPath: fixture.dirs.project,
      command: prompt,
    }));
    await waitForVisibleResponse({
      fixture,
      chatId,
      turnId: turn.turnId,
      marker: answer,
      afterIndex: eventCursor,
    });

    const transcript = await fixture.client.getMessages(chatId);
    expect(transcript.messages.map((entry) => entry.message.type)).toEqual([
      'user-message',
      'compaction',
      'assistant-message',
    ]);
    expect(userContents(transcript.messages)).toEqual([prompt]);
    expect(assistantContents(transcript.messages)).toEqual([answer]);
    expect(messagesOfType(transcript.messages, 'compaction')).toEqual([
      expect.objectContaining({ trigger: 'auto', summary: '' }),
    ]);
    expectLiveCompactionBoundary(fixture, eventCursor, transcript, answer);
    expect(messagesOfType(transcript.messages, 'error')).toEqual([]);
    expectCompactionInternalsHidden(transcript.messages, [fault.message, summary]);
    expectTurnTerminalCount(fixture, eventCursor, chatId, turn.turnId, 'agent-run-finished');
    const requests = testEnvironment.model.requestsSince(requestCursor);
    expect(requests).toHaveLength(3);
    expect(requests[0].lastUserText).toBe(prompt);
    expect(requests[2].lastUserText).toContain(CHECKPOINT);
    const native = await openCodeNativeSession(fixture, chatId);
    expectNativeCompaction(readOpenCodeSessionRows(native));
    testEnvironment.model.assertSettled();
  }, withScriptedOpenCode());
}

async function exerciseInterruptedCompaction(
  phase: 'summary' | 'continuation',
): Promise<void> {
  const testEnvironment = requireEnvironment();
  const prompt = marker(`${phase.toUpperCase()}_INTERRUPTED_PROMPT`);
  const overflow = marker(`${phase.toUpperCase()}_INTERRUPTED_OVERFLOW`);
  const summary = marker(`${phase.toUpperCase()}_INTERRUPTED_SUMMARY`);
  const stoppedAnswer = marker(`${phase.toUpperCase()}_INTERRUPTED_ANSWER`);
  const recoveryPrompt = marker(`${phase.toUpperCase()}_RECOVERY_PROMPT`);
  const recoverySummary = marker(`${phase.toUpperCase()}_RECOVERY_SUMMARY`);
  const recoveryAnswer = marker(`${phase.toUpperCase()}_RECOVERY_ANSWER`);
  const requestCursor = testEnvironment.model.markRequests();
  testEnvironment.model.scriptFault({
    kind: 'http-error',
    status: 400,
    message: overflow,
    code: 'context_length_exceeded',
  });
  let held: HeldChatCompletionsTurn;
  if (phase === 'summary') {
    held = testEnvironment.model.scriptHeldTurn([chatCompletionsText(`## Objective\n- ${summary}`)]);
  } else {
    testEnvironment.model.scriptTurn([chatCompletionsText(`## Objective\n- ${summary}`)]);
    held = testEnvironment.model.scriptHeldTurn([chatCompletionsText(stoppedAnswer)]);
  }

  await withIntegrationFixture(`opencode-scripted-interrupt-${phase}`, async (fixture) => {
    try {
      const chatId = fixture.newChatId();
      const eventCursor = fixture.client.markEvents();
      const started = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: prompt,
      }));
      await held.requested;

      const native = await openCodeNativeSession(fixture, chatId);
      const rowsAtInterrupt = readOpenCodeSessionRows(native);
      const boundary = rowsAtInterrupt.messages.find((row) => row.data.type === 'compaction');
      expect(boundary?.data.reason).toBe('auto');
      expect(boundary?.data.status === 'completed').toBe(phase === 'continuation');

      if (phase === 'continuation') {
        await fixture.client.waitForEvent(
          (event): event is ChatMessagesMessage =>
            event.type === 'chat-messages'
            && event.chatId === chatId
            && event.messages.some(({ message }) => (
              message.type === 'compaction' && message.trigger === 'auto'
            )),
          'committed OpenCode automatic compaction before Stop',
          { afterIndex: eventCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
      }

      await stopChat(fixture, chatId, started.turnId);
      const stopped = await fixture.client.getMessages(chatId);
      expect(userContents(stopped.messages)).toEqual([prompt]);
      expect(assistantContents(stopped.messages)).toEqual([]);
      expect(messagesOfType(stopped.messages, 'error')).toEqual([]);
      expect(messagesOfType(stopped.messages, 'compaction')).toEqual(
        phase === 'continuation'
          ? [expect.objectContaining({ trigger: 'auto' })]
          : [],
      );
      expectCompactionInternalsHidden(stopped.messages, [overflow, summary, stoppedAnswer]);
      await reloadFromNativeHistory(fixture, chatId);
      const reloaded = await fixture.client.getMessages(chatId);
      expect(messagesOfType(reloaded.messages, 'compaction')).toHaveLength(phase === 'continuation' ? 1 : 0);
      expectCompactionInternalsHidden(reloaded.messages, [overflow, summary, stoppedAnswer]);

      testEnvironment.model.scriptTurn([chatCompletionsText(recoveryAnswer)]);
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId,
        command: recoveryPrompt,
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: recovery.turnId,
        marker: recoveryAnswer,
        afterIndex: recoveryCursor,
      });

      const recovered = await fixture.client.getMessages(chatId);
      expect(userContents(recovered.messages)).toEqual([prompt, recoveryPrompt]);
      expect(assistantContents(recovered.messages)).toEqual([recoveryAnswer]);
      expect(messagesOfType(recovered.messages, 'error')).toEqual([]);
      expect(messagesOfType(recovered.messages, 'compaction')).toHaveLength(phase === 'continuation' ? 1 : 0);
      expectCompactionInternalsHidden(recovered.messages, [
        overflow,
        summary,
        stoppedAnswer,
        recoverySummary,
      ]);
      expect(testEnvironment.model.requestsSince(requestCursor)).toHaveLength(phase === 'continuation' ? 4 : 3);
    } finally {
      held.release();
    }
    testEnvironment.model.assertSettled();
  }, withScriptedOpenCode());
}

async function stopChat(fixture: IntegrationFixture, chatId: string, turnId: string | undefined): Promise<void> {
  const stopCursor = fixture.client.markEvents();
  const stopped = await fixture.client.stopChat({
    clientRequestId: crypto.randomUUID(),
    chatId,
  });
  expect(stopped.outcome).toBe('interrupt-requested');
  await fixture.client.waitForProcessing(chatId, false, {
    afterIndex: stopCursor,
    timeoutMs: LIVE_TURN_TIMEOUT_MS,
  });
  await fixture.client.waitForEvent(
    (event): event is ChatSessionStoppedMessage =>
      event.type === 'chat-session-stopped'
      && event.chatId === chatId
      && event.intent === 'stop',
    'OpenCode compaction stop confirmation',
    { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
  );
  await waitForInterruptedTurn(fixture.client, chatId, turnId, stopCursor);
}

function expectNativeCompaction(rows: OpenCodeSessionRows): void {
  const controls = rows.messages.filter((row) => row.data.type === 'compaction');
  expect(controls).toHaveLength(1);
  const control = controls[0]!;
  expect(control.data).toMatchObject({ reason: 'auto', status: 'completed' });
  expect(control.id).toMatch(/^msg_/);
  const continued = rows.messages.slice(rows.messages.indexOf(control) + 1);
  expect(continued.map((row) => row.data.type)).toEqual(['assistant', 'idle']);
  expect(continued.at(-1)?.data.outcome).toBe('succeeded');
}

function expectCompactionInternalsHidden(
  messages: readonly TranscriptMessage[],
  markers: readonly string[],
): void {
  const rendered = JSON.stringify(messages.map((entry) => entry.message));
  for (const value of [...markers, CHECKPOINT]) {
    expect(rendered).not.toContain(value);
  }
}

function expectLiveCompactionBoundary(
  fixture: IntegrationFixture,
  eventCursor: number,
  page: ChatMessagesPage,
  continuedAnswer: string,
): void {
  const belongsToContinuation = ({ message }: TranscriptMessage) => message.type === 'compaction'
    || (message.type === 'assistant-message' && message.content === continuedAnswer);
  const live = fixture.client.eventsSince(eventCursor).flatMap((event) => {
    if (event.type !== 'chat-messages' || event.chatId !== page.chatId) return [];
    const rows = event.messages.filter(belongsToContinuation);
    if (rows.length > 0) expect(event.transcriptViewId).toBe(page.transcriptViewId);
    return rows;
  });
  expect(live.map(({ message }) => message.type)).toEqual(['compaction', 'assistant-message']);
  expect(live).toEqual(page.messages.filter(belongsToContinuation));
}

function expectTurnTerminalCount(
  fixture: IntegrationFixture,
  eventCursor: number,
  chatId: string,
  turnId: string | undefined,
  expectedType: 'agent-run-finished' | 'agent-run-failed',
): void {
  const terminals = fixture.client.eventsSince(eventCursor).filter((event) => (
    (event.type === 'agent-run-finished' || event.type === 'agent-run-failed')
    && event.chatId === chatId
    && event.turnId === turnId
  ));
  expect(terminals).toEqual([
    expect.objectContaining({ type: expectedType, chatId, turnId }),
  ]);
}

function renderingProjection(messages: readonly TranscriptMessage[]): unknown[] {
  return messages.map(({ message }) => {
    if (message.type === 'user-message') {
      const { timestamp: _timestamp, metadata: _metadata, ...rendered } = message;
      return rendered;
    }
    const { timestamp: _timestamp, ...rendered } = message;
    return rendered;
  });
}

function requireEnvironment(): ScriptedOpenCodeTestEnvironment {
  if (!environment) throw new Error('Scripted OpenCode environment was not initialized.');
  return environment;
}

function withScriptedOpenCode(): IntegrationFixtureOptions {
  return requireEnvironment();
}

function marker(label: string): string {
  return `SCRIPTED_OPENCODE_COMPACTION_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}

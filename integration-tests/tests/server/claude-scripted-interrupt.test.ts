import { Database } from 'bun:sqlite';
import { isRecord } from '../../../contract/json.js';
import type { ChatMessagesMessage, ChatOperationalNoticeMessage, ServerWsMessage } from '../../../contract/ws-events.js';
import { access, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, test } from 'bun:test';
import {
  assistantContents,
  countUserContent,
  messagesOfType,
  userContents,
} from '../../support/chat-assertions.js';
import {
  claudeText,
  claudeToolUse,
} from '../../support/fake-claude-model.js';
import { withTimeout } from '../../support/deferred.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import {
  expectStoppedTurnEventOrder,
  LIVE_TURN_TIMEOUT_MS,
  reloadFromNativeHistory,
  waitForInterruptedTurn,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import {
  liveClaudeRunRequest,
  liveClaudeStartRequest,
} from '../../support/live-claude.js';
import { createLiveClaudeProtocolProbe } from '../../support/live-claude-protocol-probe.js';
import { waitForPersistedNativeSession } from '../../support/persisted-chat.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  startScriptedClaudeTestEnvironment,
  type ScriptedClaudeTestEnvironment,
} from '../../support/scripted-claude.js';
import { droppedTranscriptSinkWarnings } from '../../support/transcript-sink-warnings.js';

describe('scripted Claude interrupt lifecycle', () => {
  let environment: ScriptedClaudeTestEnvironment | undefined;

  beforeAll(async () => {
    environment = await startScriptedClaudeTestEnvironment();
  });

  afterAll(() => {
    environment?.dispose();
  });

  test('stops an active command and preserves later delivery', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const stoppedReply = marker('SHOULD_NOT_COMPLETE');
    const recoveryReply = marker('RECOVERY_REPLY');
    const stoppedPrompt = marker('STOPPED_PROMPT');
    const recoveryPrompt = marker('RECOVERY_PROMPT');
    const startedFile = '.claude-scripted-stop-started';
    const command = `touch ${startedFile} && sleep 30`;
    const serverEnvironment = { ...testEnvironment.serverEnvironment };
    const protocolProbe = createLiveClaudeProtocolProbe(serverEnvironment);
    testEnvironment.model.scriptTurn([
      claudeToolUse('toolu_stopped', 'Bash', { command }),
    ]);

    await withIntegrationFixture('claude-scripted-interrupt', async (fixture) => {
      const chatId = fixture.newChatId();
      const active = await fixture.client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: stoppedPrompt,
        permissionMode: 'bypassPermissions',
      }));
      if (!active.turnId) throw new Error('Claude start response omitted its turn id.');
      await waitForFile(join(fixture.dirs.project, startedFile));
      await protocolProbe.waitForInputStarted();

      const stopCursor = fixture.client.markEvents();
      const clientRequestId = crypto.randomUUID();
      const stopped = await Promise.all([
        fixture.client.stopChat({ clientRequestId, chatId }),
        fixture.client.stopChat({ clientRequestId, chatId }),
      ]);
      expect(stopped.map((response) => response.outcome)).toEqual([
        'interrupt-requested',
        'interrupt-requested',
      ]);
      expect(stopped.map((response) => response.status).sort()).toEqual([
        'accepted',
        'duplicate',
      ]);
      await fixture.client.waitForProcessing(chatId, false, {
        afterIndex: stopCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      await fixture.client.waitForEvent(
        (event): event is ServerWsMessage => event.type === 'chat-session-stopped'
          && event.chatId === chatId,
        `${chatId} chat-session-stopped`,
        { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      await waitForInterruptedTurn(fixture.client, chatId, active.turnId, stopCursor);
      expectStoppedTurnEventOrder(
        fixture.client.eventsSince(stopCursor),
        chatId,
        active.turnId,
      );
      expect(fixture.client.eventsSince(stopCursor).filter((event) =>
        event.type === 'chat-session-stopped'
        && event.chatId === chatId
        && event.intent === 'stop')).toHaveLength(1);
      expect((await protocolProbe.waitForTerminal()).reason).toBe('aborted_tools');
      expect(await protocolProbe.waitForInterruptReceipt()).toEqual({
        cancelledCount: 0,
        stillQueuedCount: 0,
      });
      expect(await protocolProbe.readInterruptReceipts()).toHaveLength(1);
      const stoppedTranscript = await fixture.client.getMessages(chatId);
      expect(assistantContents(stoppedTranscript.messages).join('\n'))
        .not.toContain(stoppedReply);
      const bash = messagesOfType(stoppedTranscript.messages, 'bash-tool-use')
        .find((message) => message.command === command);
      if (!bash) throw new Error('Scripted Claude stopped Bash tool use was not rendered.');
      expect(messagesOfType(stoppedTranscript.messages, 'tool-result')
        .find((message) => message.toolId === bash.toolId)?.isError).toBe(true);

      testEnvironment.model.scriptTurn([claudeText(recoveryReply)]);
      const recoveryCursor = fixture.client.markEvents();
      const recovery = await fixture.client.runChat(liveClaudeRunRequest({
        chatId,
        command: recoveryPrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: recovery.turnId,
        marker: recoveryReply,
        afterIndex: recoveryCursor,
      });
      testEnvironment.model.assertSettled();
    }, {
      prepareWorkspace: protocolProbe.prepareWorkspace,
      serverEnvironment,
    });
  });

  test('[TLV5-L05.03-CLAUDE-SCRIPTED-01] [TLV5-L07.06-CLAUDE-SCRIPTED-01] commits held Claude output after the core interruption', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model } = environment;
    const lateReply = 'CLAUDE_OUTPUT_HELD_AT_PROVIDER_BOUNDARY';
    const successorReply = 'CLAUDE_OUTPUT_FROM_SUCCESSOR';
    const serverEnvironment = { ...environment.serverEnvironment };
    const protocolProbe = createLiveClaudeProtocolProbe(serverEnvironment, { holdAssistantContent: lateReply });
    model.scriptTurn([claudeText(lateReply)]);

    await withIntegrationFixture('claude-scripted-output-after-interruption', async (fixture) => {
      const { client, dirs, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      const cursor = client.markEvents();
      const rows = () => {
        const database = new Database(join(dirs.workspace, 'transcript-ledgers', chatId, 'ledger.sqlite'), { readonly: true });
        try {
          return database.query<{ ordinal: number; kind: string; payload: string }, []>(`
            SELECT r.ordinal, r.kind, r.payload_json AS payload
            FROM transcript_rows r JOIN transcript_views v ON v.view_id = r.view_id
            WHERE v.status = 'current'
            ORDER BY r.ordinal
          `).all();
        } finally {
          database.close();
        }
      };
      await client.startChat(liveClaudeStartRequest({
        chatId, command: 'Hold the first scripted output.', projectPath: executionDirs.project,
        permissionMode: 'bypassPermissions',
      }));
      let terminalOrdinal: number;
      try {
        await protocolProbe.waitForAssistantHeld();
        await protocolProbe.waitForInputStarted();
        const stopped = await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() });
        expect(stopped.outcome).toBe('interrupt-requested');
        const committed = rows();
        const terminal = committed.at(-1);
        if (!terminal || terminal.kind !== 'run-ended') throw new Error('Stop did not commit a terminal row.');
        expect(JSON.parse(terminal.payload)).toMatchObject({ value: { outcome: 'interrupted', origin: 'core' } });
        expect(committed.filter(({ kind }) => kind === 'run-ended')).toHaveLength(1);
        expect(committed.every(({ kind }) => kind !== 'provider-row')).toBe(true);
        terminalOrdinal = terminal.ordinal;
      } finally {
        await protocolProbe.releaseHeldAssistant();
      }

      const delivered = await client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages'
          && event.chatId === chatId
          && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === lateReply),
        'held Claude output on its original view',
        { afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      const lateRow = delivered.messages.find(({ message }) => message.type === 'assistant-message'
        && message.content === lateReply);
      if (!lateRow) throw new Error('The held Claude output was missing from its broadcast.');
      expect(lateRow.ordinal).toBeGreaterThan(terminalOrdinal);
      const settled = await client.getMessages(chatId);
      expect(delivered.transcriptViewId).toBe(settled.transcriptViewId);
      expect(settled.messages.filter(({ ordinal }) => ordinal === lateRow.ordinal)).toEqual([lateRow]);

      model.scriptTurn([claudeText(successorReply)]);
      const afterIndex = client.markEvents();
      const successor = await client.runChat(liveClaudeRunRequest({
        chatId, command: 'Start a distinct successor.', permissionMode: 'bypassPermissions',
      }));
      expect((await client.waitForTurnTerminal(chatId, successor.turnId, { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
        .toBe('agent-run-finished');
      expect(rows().filter(({ kind }) => kind === 'run-ended').map(({ payload }) => JSON.parse(payload).value))
        .toEqual([
          expect.objectContaining({ outcome: 'interrupted', origin: 'core' }),
          expect.objectContaining({ outcome: 'finished', origin: 'provider' }),
        ]);
      expect(assistantContents((await client.getMessages(chatId)).messages)).toEqual([lateReply, successorReply]);
      model.assertSettled();
    }, { serverEnvironment, prepareWorkspace: protocolProbe.prepareWorkspace });
  }, 120_000);

  test('[TLV5-A01-CLAUDE-SCRIPTED-01] reconciles persisted Claude output withheld at a controller crash only on Reload', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model } = environment;
    const basePrompt = 'Synthetic Claude crash baseline';
    const baseReply = 'SCRIPTED_CLAUDE_CRASH_BASELINE';
    const lostPrompt = 'Synthetic Claude prompt before the controller crash';
    const lostReply = 'SCRIPTED_CLAUDE_CRASH_NATIVE_ONLY';
    const serverEnvironment = { ...environment.serverEnvironment };
    const protocol = createLiveClaudeProtocolProbe(serverEnvironment, { holdAssistantContent: lostReply });
    const modelCursor = model.markRequests();
    model.scriptTurn([claudeText(baseReply)]);
    const held = model.scriptHeldTurn([claudeText(lostReply)]);

    await withIntegrationFixture('claude-scripted-crash-native-output', async (fixture) => {
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const baseline = await fixture.client.startChat(liveClaudeStartRequest({
        chatId, command: basePrompt, projectPath: fixture.executionDirs.project,
        permissionMode: 'bypassPermissions',
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: baseline.turnId, afterIndex: cursor, marker: baseReply });
      const binding = await waitForPersistedNativeSession({ directories: fixture.dirs, chatId, agentId: 'claude' });
      const path = binding.nativeSession?.value.path;
      if (typeof path !== 'string') throw new Error('Claude did not record its native transcript path.');

      try {
        await fixture.client.runChat(liveClaudeRunRequest({ chatId, command: lostPrompt, permissionMode: 'bypassPermissions' }));
        await held.requested;
        held.release();
        await protocol.waitForAssistantHeld();
        await waitForNativeReply(path, lostReply);

        const committed = await fixture.client.getMessages(chatId);
        expect(userContents(committed.messages)).toEqual([basePrompt, lostPrompt]);
        expect(assistantContents(committed.messages)).toEqual([baseReply]);
        await fixture.crashAndRestartGarcon({ beforeStart: protocol.releaseHeldAssistant });

        const restored = await fixture.client.getMessages(chatId);
        expect(restored.transcriptViewId).toBe(committed.transcriptViewId);
        expect(restored.lastOrdinal).toBe(committed.lastOrdinal);
        expect(restored.messages).toEqual(committed.messages);
        for (const activationNumber of [1, 2]) {
          const afterIndex = fixture.client.markEvents();
          const rawStart = fixture.client.rawEvents().length;
          const activation = await fixture.client.getMessages(chatId, { purpose: 'activation' });
          expect(activation.transcriptViewId).toBe(committed.transcriptViewId);
          expect(activation.lastOrdinal).toBe(committed.lastOrdinal);
          expect(activation.messages).toEqual(committed.messages);
          await fixture.client.waitForEvent(
            (event): event is ChatOperationalNoticeMessage => event.type === 'chat-operational-notice' && event.chatId === chatId
              && event.noticeType === 'warning' && event.detail?.type === 'native-transcript-drift',
            `native drift warning after activation ${activationNumber}`,
            { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS },
          );
          expect(fixture.client.rawEvents().slice(rawStart).filter((raw) =>
            isRecord(raw) && raw.type === 'chat-operational-notice' && raw.chatId === chatId,
          )).toEqual([{
            type: 'chat-operational-notice',
            chatId,
            noticeType: 'warning',
            content: 'The transcript may have changed outside Garcon. Consider reloading from native history.',
            timestamp: expect.any(String),
            detail: { type: 'native-transcript-drift' },
          }]);
        }
        const notReconciled = await fixture.client.getMessages(chatId);
        expect(notReconciled.lastOrdinal).toBe(committed.lastOrdinal);
        expect(notReconciled.messages).toEqual(committed.messages);

        await fixture.client.reloadChat(chatId);
        const reloaded = await fixture.client.getMessages(chatId);
        expect(reloaded.transcriptViewId).not.toBe(committed.transcriptViewId);
        expect(userContents(reloaded.messages)).toEqual([basePrompt, lostPrompt]);
        expect(assistantContents(reloaded.messages)).toEqual([baseReply, lostReply]);
        expect(model.requestsSince(modelCursor)).toHaveLength(2);
        model.assertSettled();
      } finally {
        held.release();
        await protocol.releaseHeldAssistant();
      }
    }, { serverEnvironment, prepareWorkspace: protocol.prepareWorkspace });
  }, 120_000);

  test('[TLV5-L07.03-CLAUDE-SCRIPTED-01] fences a held Claude reply at the applicable Reload boundary', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const { model } = environment;
    const modelCursor = model.markRequests();
    const reply = 'Synthetic retained old-source response';
    const next = 'Synthetic response from the resumed operation';
    const serverEnvironment = { ...environment.serverEnvironment };
    const protocol = createLiveClaudeProtocolProbe(serverEnvironment, { holdAssistantContent: reply });
    model.scriptTurn([claudeText(reply)]);
    await withIntegrationFixture('claude-scripted-reload-held-source', async (fixture) => {
      const { client, dirs, executionDirs } = fixture;
      const chatId = fixture.newChatId();
      try {
        await client.startChat(liveClaudeStartRequest({
          chatId, command: 'Keep this synthetic response held at native stdout.',
          projectPath: executionDirs.project, permissionMode: 'bypassPermissions',
        }));
        await protocol.waitForAssistantHeld();
        await protocol.waitForInputStarted();
        const binding = await waitForPersistedNativeSession({ directories: dirs, chatId, agentId: 'claude' });
        const path = binding.nativeSession?.value.path;
        if (typeof path !== 'string') throw new Error('Claude did not record its native transcript path.');
        await waitForNativeReply(path, reply);
        const original = await client.getMessages(chatId);
        expect(assistantContents(original.messages)).toEqual([]);
        const stop = await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() });
        expect(stop.outcome).toBe('interrupt-requested');
        // The executor's history RPC fences native execution that has not drained.
        const stopped = await client.getMessages(chatId);
        expect(await rejectionOf(client.reloadChat(chatId))).toMatchObject({ response: {
          chatId,
          code: 'HISTORY_LOAD_FAILED',
          message: 'The turn is still running on the executor. Reload from native history after it finishes.',
        } });
        expect(await client.getMessages(chatId)).toEqual(stopped);
        // The released reply reaches only the stopped operation's retired sink.
        const logStart = fixture.executionLogs.length;
        await protocol.releaseHeldAssistant();
        await reloadFromNativeHistory(fixture, chatId);
        const replaced = await client.getMessages(chatId);
        expect(replaced.transcriptViewId).not.toBe(original.transcriptViewId);
        expect(assistantContents(replaced.messages)).toEqual([reply]);
        const afterIndex = client.markEvents();
        model.scriptTurn([claudeText(next)]);
        const request = liveClaudeRunRequest({
          chatId, command: 'Resume the same native Claude history.', permissionMode: 'bypassPermissions',
        });
        const resumed = await client.runChat(request);
        const admitted = await client.getMessages(chatId);
        expect(admitted.transcriptViewId).toBe(replaced.transcriptViewId);
        expect(admitted.messages.at(-1)?.message).toMatchObject({
          type: 'user-message', metadata: { clientMessageId: request.clientMessageId },
        });
        await waitForVisibleResponse({ fixture, chatId, turnId: resumed.turnId, marker: next, afterIndex });
        // Only the successor reached the model after the interrupted operation drained.
        expect(model.requestsSince(modelCursor)).toHaveLength(2);
        const final = await client.getMessages(chatId);
        expect(final.transcriptViewId).toBe(replaced.transcriptViewId);
        expect(final.messages.slice(0, replaced.messages.length)).toEqual(replaced.messages);
        expect(assistantContents(final.messages)).toEqual([reply, next]);
        const current = await waitForPersistedNativeSession({ directories: dirs, chatId, agentId: 'claude' });
        expect(current.agentSessionId).toBe(binding.agentSessionId);
        expect(current.nativeSession).toEqual(binding.nativeSession);
        const retired = () => droppedTranscriptSinkWarnings(fixture.executionLogs.slice(logStart), 'claude')
          .filter(fields => fields.chatId === chatId && fields.eventType === 'rows');
        await withTimeout((async () => { while (retired().length === 0) await Bun.sleep(20); })(), 5_000,
          () => 'the released reply never reached the retired sink');
        expect(retired()).toHaveLength(1);
        expect(fixture.executionLogs.slice(logStart).join('\n')).not.toContain(reply);
        model.assertSettled();
      } finally {
        await protocol.releaseHeldAssistant();
      }
    }, { serverEnvironment, prepareWorkspace: protocol.prepareWorkspace });
  }, 120_000);

  test('interrupts an active command and sends its queued successor exactly once', async () => {
    if (!environment) throw new Error('Scripted Claude environment was not initialized.');
    const testEnvironment = environment;
    const activePrompt = marker('INTERRUPT_AND_SEND_ACTIVE_PROMPT');
    const successorPrompt = marker('INTERRUPT_AND_SEND_SUCCESSOR_PROMPT');
    const successorReply = marker('INTERRUPT_AND_SEND_SUCCESSOR_REPLY');
    const startedFile = '.claude-scripted-interrupt-and-send-started';
    const command = `touch ${startedFile} && sleep 30`;
    const serverEnvironment = { ...testEnvironment.serverEnvironment };
    const protocolProbe = createLiveClaudeProtocolProbe(serverEnvironment);
    testEnvironment.model.scriptTurn([
      claudeToolUse('toolu_interrupt_and_send', 'Bash', { command }),
    ]);
    testEnvironment.model.scriptTurn([claudeText(successorReply)]);

    await withIntegrationFixture('claude-scripted-interrupt-and-send', async (fixture) => {
      const chatId = fixture.newChatId();
      const activeCursor = fixture.client.markEvents();
      const active = await fixture.client.startChat(liveClaudeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: activePrompt,
        permissionMode: 'bypassPermissions',
      }));
      await waitForFile(join(fixture.dirs.project, startedFile));
      await protocolProbe.waitForInputStarted();

      const queued = await fixture.client.enqueueNew(chatId, successorPrompt);
      expect(queued.control.queue.entries.map((entry) => entry.content)).toEqual([
        successorPrompt,
      ]);
      const interruptCursor = fixture.client.markEvents();
      expect((await fixture.client.interruptAndSend({
        clientRequestId: crypto.randomUUID(),
        chatId,
      })).outcome).toBe('interrupt-requested');
      expect((await fixture.client.waitForTurnTerminal(chatId, active.turnId, {
        afterIndex: activeCursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-finished');
      expect((await protocolProbe.waitForTerminal()).reason).toBe('aborted_tools');
      expect(await protocolProbe.waitForInterruptReceipt()).toEqual({
        cancelledCount: 0,
        stillQueuedCount: 0,
      });

      const successorInput = await fixture.client.waitForCommittedUserInput(
        chatId,
        successorPrompt,
        { afterIndex: interruptCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      expect((await fixture.client.waitForTurnTerminal(chatId, undefined, {
        afterIndex: fixture.client.events().lastIndexOf(successorInput) + 1,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      })).type).toBe('agent-run-finished');
      expect(fixture.client.eventsSince(interruptCursor).filter((event) =>
        event.type === 'chat-session-stopped'
        && event.chatId === chatId
        && event.intent === 'interrupt-and-send')).toHaveLength(1);

      const transcript = await fixture.client.getMessages(chatId);
      expect(countUserContent(transcript.messages, successorPrompt)).toBe(1);
      expect(assistantContents(transcript.messages)).toContain(successorReply);
      expect((await fixture.client.getExecutionControl(chatId)).queue.entries).toEqual([]);
      const bash = messagesOfType(transcript.messages, 'bash-tool-use')
        .find((message) => message.command === command);
      if (!bash) throw new Error('Scripted Claude interrupted Bash tool use was not rendered.');
      expect(messagesOfType(transcript.messages, 'tool-result')
        .find((message) => message.toolId === bash.toolId)?.isError).toBe(true);
      testEnvironment.model.assertSettled();
    }, {
      prepareWorkspace: protocolProbe.prepareWorkspace,
      serverEnvironment,
    });
  }, 60_000);
});

function marker(label: string): string {
  return `SCRIPTED_CLAUDE_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}

async function waitForFile(path: string): Promise<void> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    try {
      await access(path);
      return;
    } catch {
      await Bun.sleep(25);
    }
  }
  throw new Error(`Claude never created ${path}.`);
}

async function waitForNativeReply(path: string, reply: string): Promise<void> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  while (Date.now() < deadline) {
    try {
      if ((await readFile(path, 'utf8')).includes(reply)) return;
    } catch (error) {
      if (!isRecord(error) || error.code !== 'ENOENT') throw error;
    }
    await Bun.sleep(25);
  }
  throw new Error('Claude never persisted its held reply to native history.');
}

import { Database } from 'bun:sqlite';
import { describe, expect, test } from 'bun:test';
import type { AgentHandoffCommandRequest } from '../../../contract/chat-command-contracts.js';
import type {
  ChatExecutionControlUpdatedMessage,
  ChatMessagesMessage,
  ChatOperationalNoticeMessage,
} from '../../../contract/ws-events.js';
import { NATIVE_TRANSCRIPT_DRIFT_NOTICE } from '../../support/ledger-fixture.js';
import { expectedCarriedInput } from '../../support/carried-context.js';
import { assistantContents, userContents } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import { remoteLaneBackends, type ExecutionBackend } from '../../support/execution-backend.js';
import { chatCompletionsText, chatCompletionsToolUse } from '../../support/fake-chat-completions-model.js';
import { GarconApiError } from '../../support/garcon-client.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS, reloadFromNativeHistory, waitForVisibleResponse } from '../../support/live-agent.js';
import type { OpenCodeRequestObservation } from '../../support/opencode-process-supervisor.js';
import { OpenCodeTransportController } from '../../support/opencode-transport-controller.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  holdOpenCodeTurnAfterTool,
  openCodeNativeSession,
  readExecutionSupervisorStates,
  readOpenCodeSessionRows,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  waitForSupervisorExit,
  type OpenCodeNativeSession,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

function dispatchRows(request: OpenCodeRequestObservation) {
  if (!request.ledger || 'error' in request.ledger) {
    throw new Error(`No transcript snapshot for ${request.method} ${request.path}: ${JSON.stringify(request.ledger)}`);
  }
  return request.ledger.rows;
}

function assertCommittedInput(
  request: OpenCodeRequestObservation,
  clientMessageId: string,
  content: string,
  steer: boolean,
) {
  const admitted = dispatchRows(request).filter((row) => row.clientMessageId === clientMessageId);
  expect(admitted).toHaveLength(1);
  expect(admitted[0]).toMatchObject({
    kind: 'user-input',
    value: { clientMessageId, steer, message: { type: 'user-message', content } },
  });
}

async function withLedgerFixture(
  name: string,
  run: (fixture: IntegrationFixture, environment: ScriptedOpenCodeTestEnvironment) => Promise<void>,
  executionBackend?: ExecutionBackend,
): Promise<void> {
  const environment = startScriptedOpenCodeTestEnvironment({ proxy: true });
  let scenarioFailed = false;
  try {
    await withIntegrationFixture(name, (fixture) => run(fixture, environment), {
      ...environment,
      executionBackend,
    });
  } catch (error) {
    scenarioFailed = true;
    throw error;
  } finally {
    try {
      environment.dispose();
    } catch (disposeError) {
      if (!scenarioFailed) throw disposeError;
      console.error(disposeError);
    }
  }
}

function replaceNativeOpenCodeReply(native: OpenCodeNativeSession, before: string, after: string): void {
  const part = readOpenCodeSessionRows(native).parts.find(({ data }) => data.text === before);
  if (!part) throw new Error('Reply was not persisted by OpenCode.');
  const db = new Database(native.databasePath);
  try {
    const { changes } = db.query("UPDATE session_part SET data = json_set(data, '$.text', ?) WHERE message_id = ? AND session_id = ? AND json_extract(data, '$.text') = ?")
      .run(after, part.message_id, native.agentSessionId, before);
    expect(changes).toBe(1);
  } finally {
    db.close();
  }
  expect(readOpenCodeSessionRows(native).parts.find(({ id }) => id === part.id)?.data.text).toBe(after);
}

describe.skipIf(process.platform !== 'linux')('OpenCode scripted ledger', () => {
  for (const backend of remoteLaneBackends()) {
    test(`[TLV5-L07.04-OPENCODE-SCRIPTED-01] routes equal replies on one worker stream by native session (${backend})`, async () => {
      await withLedgerFixture(`opencode-shared-stream-${backend}`, async (fixture, { model }) => {
        const { client } = fixture;
        const transport = OpenCodeTransportController.forFixture(fixture);
        const eventCursor = client.markEvents();
        const chatA = fixture.newChatId();
        const chatB = fixture.newChatId();
        const promptA = 'Synthetic first prompt on the shared stream';
        const promptB = 'Synthetic second prompt on the shared stream';
        const reply = 'Synthetic identical reply';
        const heldA = model.scriptHeldTurn([chatCompletionsText(reply)]);
        const heldB = model.scriptHeldTurn([chatCompletionsText(reply)]);
        const start = (chatId: string, command: string) => client.startChat(scriptedOpenCodeStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command,
        }));
        const assistantFanout = () => client.eventsSince(eventCursor).flatMap(event => event.type === 'chat-messages'
          ? event.messages.filter(row => row.message.type === 'assistant-message').map(row => ({
              chatId: event.chatId, transcriptViewId: event.transcriptViewId, ordinal: row.ordinal, message: row.message,
            }))
          : []);
        const readReply = async (chatId: string) => {
          const page = await client.getMessages(chatId);
          const replies = page.messages.filter(row => row.message.type === 'assistant-message');
          expect(replies).toHaveLength(1);
          const row = replies[0]!;
          expect(row.message).toMatchObject({ content: reply });
          const durable = probeTranscriptLedger(transcriptLedgerPath(fixture.dirs.workspace, chatId))
            .filter(entry => entry.kind === 'provider-row' && entry.value.type === 'assistant-message');
          expect(durable.map(entry => entry.ordinal)).toEqual([row.ordinal]);
          return { chatId, transcriptViewId: page.transcriptViewId, ordinal: row.ordinal, message: row.message };
        };
        try {
          const turnA = await start(chatA, promptA);
          expect((await heldA.requested).lastUserText).toBe(promptA);
          const sharedStream = await transport.activeGlobalConnectionId();
          const turnB = await start(chatB, promptB);
          expect((await heldB.requested).lastUserText).toBe(promptB);
          const nativeA = await openCodeNativeSession(fixture, chatA);
          const nativeB = await openCodeNativeSession(fixture, chatB);
          expect(nativeA.agentSessionId).not.toBe(nativeB.agentSessionId);
          expect((await transport.connections()).filter(c => !c.closed).map(c => c.id)).toEqual([sharedStream]);
          const beforeA = await client.getMessages(chatA);

          heldB.release();
          expect((await client.waitForTurnTerminal(chatB, turnB.turnId, { afterIndex: eventCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
            .toBe('agent-run-finished');
          const second = await readReply(chatB);
          expect(assistantFanout()).toEqual([second]);
          expect(await client.getMessages(chatA)).toEqual(beforeA);

          heldA.release();
          expect((await client.waitForTurnTerminal(chatA, turnA.turnId, { afterIndex: eventCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS })).type)
            .toBe('agent-run-finished');
          const first = await readReply(chatA);
          expect(first.ordinal).toBe(second.ordinal);
          expect(first.transcriptViewId).not.toBe(second.transcriptViewId);
          expect(assistantFanout()).toEqual([second, first]);
          expect((await transport.connections()).filter(c => !c.closed).map(c => c.id)).toEqual([sharedStream]);
          model.assertSettled();
        } finally {
          heldA.release();
          heldB.release();
        }
      }, backend);
    }, 120_000);

    test(`[TLV5-L07.07-OPENCODE-SCRIPTED-01] preserves an established worker source after a second create is refused (${backend})`, async () => {
      await withLedgerFixture(`opencode-refused-create-${backend}`, async (fixture, { model }) => {
        const { client } = fixture;
        const transport = OpenCodeTransportController.forFixture(fixture);
        const chatId = fixture.newChatId();
        const refusedChat = fixture.newChatId();
        const request = (id: string, command: string) => scriptedOpenCodeStartRequest({
          chatId: id, projectPath: fixture.executionDirs.project, command,
        });
        const prompt = 'Synthetic established input';
        const reply = 'Synthetic established reply';
        const followup = 'Synthetic resumed reply';
        const refusal = 'Synthetic OpenCode session creation refusal';
        const held = model.scriptHeldTurn([chatCompletionsText(reply)]);
        try {
          const eventCursor = client.markEvents();
          const established = await client.startChat(request(chatId, prompt));
          expect((await held.requested).lastUserText).toBe(prompt);
          const native = await openCodeNativeSession(fixture, chatId);
          const stream = await transport.activeGlobalConnectionId();
          const running = async () => (await readExecutionSupervisorStates(fixture)).filter(state => state.status === 'running');
          const processes = await running();
          expect(processes).toHaveLength(1);
          const processGeneration = processes[0]!.generationId;
          const before = await client.getMessages(chatId);

          await transport.refuseNextPost('/session', refusal);
          const failed = await rejectionOf(client.startChat(request(refusedChat, 'Synthetic refused input'), 'refusedOpenCodeStart'));
          expect(failed).toBeInstanceOf(GarconApiError);
          expect(failed).toMatchObject({ status: 500, body: { errorCode: 'INTERNAL_ERROR' } });
          expect(await transport.waitForRefusedPost()).toMatchObject({ method: 'POST', path: '/session' });
          expect((await client.reconnectState([])).processing).toEqual({ outcome: 'snapshot', chats: [{ chatId, phase: 'running' }] });
          expect(await client.getMessages(chatId)).toEqual(before);
          expect(model.requests()).toHaveLength(1);

          held.release();
          await waitForVisibleResponse({ fixture, chatId, turnId: established.turnId, marker: reply, afterIndex: eventCursor });
          model.scriptTurn([chatCompletionsText(followup)]);
          const resumeCursor = client.markEvents();
          const resumed = await client.runChat(scriptedOpenCodeRunRequest({ chatId, command: 'Synthetic resumed input' }));
          await waitForVisibleResponse({ fixture, chatId, turnId: resumed.turnId, marker: followup, afterIndex: resumeCursor });

          expect((await running()).map(state => state.generationId)).toEqual([processGeneration]);
          expect(await transport.activeGlobalConnectionId()).toBe(stream);
          expect((await openCodeNativeSession(fixture, chatId)).agentSessionId).toBe(native.agentSessionId);
          expect((await transport.requests()).filter(r => r.method === 'POST' && r.path === '/session').map(r => r.refused ?? false))
            .toEqual([false, true]);
          expect(assistantContents((await client.getMessages(chatId)).messages)).toEqual([reply, followup]);
          model.assertSettled();
        } finally {
          held.release();
        }
      }, backend);
    }, 120_000);
  }

  test('[TLV5-L04.01-OPENCODE-SCRIPTED-01] commits exact input before OpenCode start and resume dispatch', async () => {
    await withLedgerFixture('opencode-ledger-start', async (fixture, { model }) => {
      const chatId = fixture.newChatId();
      const transport = OpenCodeTransportController.forFixture(fixture);
      const ledger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
      await transport.observeDispatchLedger(ledger);
      const initial = 'Synthetic initial OpenCode ledger input';
      const reply = 'Synthetic initial OpenCode ledger reply';
      const toolOutput = 'synthetic-opencode-cts-tool';
      model.scriptTurn([chatCompletionsToolUse('opencode_cts_tool', 'shell', { command: `printf %s ${toolOutput}` })]);
      model.scriptTurn([chatCompletionsText(reply)]);
      const start = scriptedOpenCodeStartRequest({ chatId, projectPath: fixture.dirs.project, command: initial });
      const firstCursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(start);
      const { agentSessionId } = await openCodeNativeSession(fixture, chatId);
      const session = await transport.waitForRequest('POST', '/session');
      expect(session.path).toBe('/session');
      assertCommittedInput(session, start.clientMessageId, initial, false);
      const messagePath = `/session/${agentSessionId}/prompt`;
      assertCommittedInput(await transport.waitForRequest('POST', messagePath), start.clientMessageId, initial, false);

      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: reply, afterIndex: firstCursor });
      const firstRows = probeTranscriptLedger(ledger);
      const sessionRows = firstRows.filter(({ kind }) => kind === 'session');
      expect(sessionRows).toHaveLength(1);
      const firstOutput = firstRows.find(({ kind }) => kind === 'provider-row');
      expect(firstOutput?.ordinal).toBeGreaterThan(sessionRows[0]!.ordinal);
      const tool = firstRows.find(({ kind, value }) => kind === 'provider-row' && value.type === 'bash-tool-use');
      expect(tool?.value).toMatchObject({ command: `printf %s ${toolOutput}` });
      const result = firstRows.find(({ kind, value }) => kind === 'provider-row' && value.type === 'tool-result');
      expect(result?.value.toolId).toBe(tool?.value.toolId);
      expect(result?.ordinal).toBeGreaterThan(tool!.ordinal);
      const answer = firstRows.find(({ kind, value }) => kind === 'provider-row' && value.content === reply);
      expect(answer?.ordinal).toBeGreaterThan(result!.ordinal);
      expect(firstRows.at(-1)).toMatchObject({ kind: 'run-ended', value: { outcome: 'finished' } });
      expect(firstRows.at(-1)!.ordinal).toBeGreaterThan(answer!.ordinal);

      const resumed = 'Synthetic resumed OpenCode ledger input';
      const resumedReply = 'Synthetic resumed OpenCode ledger reply';
      model.scriptTurn([chatCompletionsText(resumedReply)]);
      const resume = scriptedOpenCodeRunRequest({ chatId, command: resumed });
      const resumeCursor = fixture.client.markEvents();
      const second = await fixture.client.runChat(resume);
      await waitForVisibleResponse({ fixture, chatId, turnId: second.turnId, marker: resumedReply, afterIndex: resumeCursor });
      const dispatches = await transport.waitForRequests('POST', messagePath, 2);
      expect(dispatches).toHaveLength(2);
      assertCommittedInput(dispatches[1]!, resume.clientMessageId, resumed, false);
      const settled = probeTranscriptLedger(ledger);
      expect(settled.slice(0, firstRows.length)).toEqual(firstRows);
      expect(settled.filter(({ kind }) => kind === 'session')).toEqual(sessionRows);
    });
  }, 120_000);

  test('[TLV5-L04.02-OPENCODE-SCRIPTED-01] commits exact steer input before OpenCode prompt-async dispatch', async () => {
    await withLedgerFixture('opencode-ledger-steer', async (fixture, { model }) => {
      const chatId = fixture.newChatId();
      const transport = OpenCodeTransportController.forFixture(fixture);
      await transport.observeDispatchLedger(transcriptLedgerPath(fixture.dirs.workspace, chatId));
      const held = holdOpenCodeTurnAfterTool(fixture, model, [
        chatCompletionsToolUse('opencode_steer_tool', 'shell', { command: 'printf %s synthetic-steer-output' }),
      ], chatId);
      const cursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: 'Synthetic held OpenCode ledger input',
      }));
      const reply = 'Synthetic steered OpenCode ledger reply';
      const steer = {
        chatId, clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
        content: 'Synthetic OpenCode ledger steer input',
      };
      try {
        await held.requested;
        const { agentSessionId } = await openCodeNativeSession(fixture, chatId);
        expect(await fixture.client.steer(steer)).toMatchObject({ status: 'accepted', turnId: first.turnId });
        const attempt = await transport.waitForRequest('POST', `/session/${agentSessionId}/prompt`, 1);
        assertCommittedInput(attempt, steer.clientMessageId, steer.content, true);
        expect(dispatchRows(attempt).some(({ kind }) => kind === 'run-ended')).toBe(false);
        model.scriptTurn([chatCompletionsText(reply)]);
      } finally {
        held.release();
      }
      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: reply, afterIndex: cursor });
      expect(model.requests()).toHaveLength(3);
      expect(model.requests()[2]?.lastUserText).toBe(steer.content);
    });
  }, 120_000);

  test('[TLV5-L05.05-OPENCODE-SCRIPTED-01] keeps a native delta flushed during shutdown out of the Garcon ledger', async () => {
    await withLedgerFixture('opencode-crash-before-persist', async (fixture, { model }) => {
      const chatId = fixture.newChatId();
      const firstReply = 'Synthetic settled OpenCode reply';
      model.scriptTurn([chatCompletionsText(firstReply)]);
      const cursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: 'Synthetic first OpenCode input',
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: firstReply, afterIndex: cursor });
      const native = await openCodeNativeSession(fixture, chatId);
      const transport = OpenCodeTransportController.forFixture(fixture);
      const connection = await transport.activeGlobalConnectionId();
      const lostDelta = 'SYNTHETIC_UNPERSISTED_OPENCODE_DELTA';
      await transport.holdGlobalStreamThroughMarkers(connection, lostDelta, lostDelta);
      model.scriptFault({ kind: 'stream-stall', text: lostDelta });

      const input = 'Synthetic OpenCode input before crash';
      const start = scriptedOpenCodeRunRequest({ chatId, command: input });
      await fixture.client.runChat(start);
      await transport.waitForStartMarkerHeld(connection);
      const ledger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
      const before = probeTranscriptLedger(ledger);
      expect(before.at(-1)).toMatchObject({
        kind: 'user-input', clientMessageId: start.clientMessageId,
        value: { message: { content: input } },
      });
      expect(before.filter(({ kind }) => kind === 'run-ended')).toHaveLength(1);
      expect(JSON.stringify(before)).not.toContain(lostDelta);
      expect(JSON.stringify(readOpenCodeSessionRows(native).parts)).not.toContain(lostDelta);

      const supervisors = await readExecutionSupervisorStates(fixture);
      expect(supervisors).toHaveLength(1);
      await fixture.crashAndRestartGarcon({ beforeStart: () => waitForSupervisorExit(supervisors) });
      expect(await openCodeNativeSession(fixture, chatId)).toEqual(native);
      expect(JSON.stringify(readOpenCodeSessionRows(native).parts)).toContain(lostDelta);
      expect(probeTranscriptLedger(ledger)).toEqual(before);
      const page = await fixture.client.getMessages(chatId);
      expect(assistantContents(page.messages)).toEqual([firstReply]);
      expect(page.resendCandidates).toEqual([{ ordinal: before.at(-1)!.ordinal, content: input, attachmentNames: [] }]);
      expect((await fixture.client.listChats()).sessions.find(({ id }) => id === chatId)?.isProcessing).toBe(false);
      expect((await fixture.client.getExecutionControl(chatId)).queue.entries).toEqual([]);
      expect(model.requests()).toHaveLength(2);
    });
  }, 120_000);

  test('[TLV5-L01.01-OPENCODE-SCRIPTED-01] [TLV5-L02.04-OPENCODE-SCRIPTED-01] keeps live addresses and carryover ledger-only across a handoff with native drift', async () => {
    await withLedgerFixture('opencode-live-views-during-native-drift', async (fixture, { model }) => {
      const chatId = fixture.newChatId();
      const sourceInput = 'Synthetic live-view source input';
      const sourceReply = 'Synthetic committed live-view reply';
      const nativeOnly = 'SYNTHETIC_EXTERNAL_OPENCODE_REPLACEMENT';
      model.scriptTurn([chatCompletionsText(sourceReply)]);
      const cursor = fixture.client.markEvents();
      const first = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: sourceInput,
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: sourceReply, afterIndex: cursor });
      const native = await openCodeNativeSession(fixture, chatId);
      const before = await fixture.client.getMessages(chatId);
      const view = before.transcriptViewId;
      const newest = await fixture.client.getMessages(chatId, { limit: 1 });
      expect(newest.transcriptViewId).toBe(view);
      if (newest.nextBeforeOrdinal === null) throw new Error('Source did not produce a usable page cursor.');
      const oldCursor = { transcriptViewId: view, beforeOrdinal: newest.nextBeforeOrdinal };
      const older = await fixture.client.getMessages(chatId, oldCursor);
      await fixture.client.waitForStartupPreferences('beforeNativeDriftObserver');
      const observer = await fixture.connectObserver('native-drift-live');
      expect((await observer.subscribe(chatId, view, 0)).messages).toEqual(before.messages);
      const liveCursor = observer.markEvents();

      replaceNativeOpenCodeReply(native, sourceReply, nativeOnly);

      const transport = OpenCodeTransportController.forFixture(fixture);
      const historyPath = `/session/${native.agentSessionId}/message`;
      await transport.holdNextResponse(historyPath);
      const historyCalls = async () => (await transport.requests()).filter(({ method, path }) => (
        method === 'GET' && path === historyPath
      )).length;
      const historyCount = await historyCalls();
      expect(await fixture.client.getMessages(chatId)).toEqual(before);
      expect((await fixture.client.getChatSnapshot(chatId, 20)).transcript).toMatchObject({
        availability: 'available', transcriptViewId: view, messages: before.messages, lastOrdinal: before.lastOrdinal,
      });
      const replay = await fixture.connectObserver('native-drift-replay');
      expect((await replay.subscribe(chatId, view, 0, before.lastOrdinal)).messages).toEqual(before.messages);
      await transport.holdNextResponse(historyPath);
      expect(await historyCalls()).toBe(historyCount);

      const successor = fixture.directAgents.anthropic;
      const targetInput = 'Synthetic successor input on an open socket';
      const targetReply = 'Synthetic successor output on an open socket';
      const held = fixture.fakeProviders.anthropic.holdNext({ model: successor.provider.model });
      let handoff;
      try {
        handoff = await fixture.client.handoffDirectChat({ chatId, content: targetInput, agent: successor });
        expect((await held.received).lastUserText).toBe(expectedCarriedInput([sourceInput, sourceReply], targetInput));
      } finally {
        expect(held.releaseText(targetReply)).toBe(true);
      }
      await observer.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
          && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === targetReply),
        'successor rows on the original live subscription',
        { afterIndex: liveCursor },
      );
      expect((await observer.waitForTurnTerminal(chatId, handoff.turnId, { afterIndex: liveCursor })).type)
        .toBe('agent-run-finished');
      const live = observer.eventsSince(liveCursor).filter((event): event is ChatMessagesMessage =>
        event.type === 'chat-messages' && event.chatId === chatId);
      expect(new Set(live.map(({ transcriptViewId }) => transcriptViewId))).toEqual(new Set([view]));
      const after = await fixture.client.getMessages(chatId);
      expect(after.transcriptViewId).toBe(view);
      expect(after.messages.slice(0, before.messages.length)).toEqual(before.messages);
      expect(live.flatMap(({ messages }) => messages)).toEqual(after.messages.slice(before.messages.length));
      expect(JSON.stringify(after)).not.toContain(nativeOnly);
      expect((await fixture.client.getMessages(chatId, oldCursor)).messages).toEqual(older.messages);
    });
  }, 120_000);

  test('[TLV5-L10.02-OPENCODE-SCRIPTED-01] reloads only the current OpenCode session after switching away and back', async () => {
    await withLedgerFixture('opencode-reload-current-binding', async (fixture, { model, agentModel }) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const first = 'Synthetic input to retired OpenCode session';
      const firstReply = 'Synthetic frozen OpenCode reply';
      const middle = 'Synthetic input to intermediate provider';
      const middleReply = 'Synthetic frozen intermediate reply';
      const last = 'Synthetic input to current OpenCode session';
      const lastReply = 'Synthetic current OpenCode reply';
      model.scriptTurn([chatCompletionsText(firstReply)]);
      const initialCursor = client.markEvents();
      const initial = await client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: first,
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: initial.turnId, marker: firstReply, afterIndex: initialCursor });
      const retired = await openCodeNativeSession(fixture, chatId);

      const direct = fixture.directAgents.anthropic;
      const middleCursor = client.markEvents();
      const held = fixture.fakeProviders.anthropic.holdNext({ model: direct.provider.model });
      let intermediate;
      try {
        intermediate = await client.handoffDirectChat({ chatId, content: middle, agent: direct });
        await held.received;
      } finally {
        expect(held.releaseText(middleReply)).toBe(true);
      }
      await waitForVisibleResponse({ fixture, chatId, turnId: intermediate.turnId, marker: middleReply, afterIndex: middleCursor });

      const { chat } = await client.getChatSnapshot(chatId, 0);
      const request = {
        chatId, clientRequestId: crypto.randomUUID(),
        handoff: {
          expectedAgentOwnershipEpoch: chat.agentOwnershipEpoch,
          target: { agentId: 'opencode', model: agentModel, permissionMode: 'bypassPermissions', thinkingMode: 'none' },
        },
      } satisfies AgentHandoffCommandRequest;
      const handoffStart = client.exchanges().length;
      await client.post('/api/v1/chats/agent-handoff', request);
      expect(client.exchanges().slice(handoffStart).map((exchange) => [exchange.method, exchange.path, exchange.status]))
        .toEqual([['POST', '/api/v1/chats/agent-handoff', 200]]);
      expect((await client.getChatSnapshot(chatId)).chat).toMatchObject({
        agentId: 'opencode', permissionMode: 'bypassPermissions',
      });
      const frozen = await client.getMessages(chatId);
      expect(frozen.messages.map(({ message }) => message.type)).toEqual([
        'user-message', 'assistant-message', 'agent-switch', 'user-message',
        'transcript-notice', 'assistant-message', 'agent-switch',
      ]);
      const prefix = frozen.messages.filter(({ message }) => message.type !== 'transcript-notice')
        .map(({ message }, index) => ({ ordinal: index + 1, message }));
      model.scriptTurn([chatCompletionsText(lastReply)]);
      const lastCursor = client.markEvents();
      const continued = await client.runChat(scriptedOpenCodeRunRequest({ chatId, command: last }));
      await waitForVisibleResponse({ fixture, chatId, turnId: continued.turnId, marker: lastReply, afterIndex: lastCursor });
      const current = await openCodeNativeSession(fixture, chatId);
      expect(current.agentSessionId).not.toBe(retired.agentSessionId);

      const oldNativeOnly = 'Synthetic edit in retired OpenCode history';
      const currentEdit = 'Synthetic edit in current OpenCode history';
      replaceNativeOpenCodeReply(retired, firstReply, oldNativeOnly);
      replaceNativeOpenCodeReply(current, lastReply, currentEdit);
      const before = await client.getMessages(chatId);
      expect(assistantContents(before.messages)).toEqual([firstReply, middleReply, lastReply]);
      await reloadFromNativeHistory(fixture, chatId);
      const reloaded = await client.getMessages(chatId);
      expect(reloaded.transcriptViewId).not.toBe(before.transcriptViewId);
      expect(reloaded.messages.slice(0, prefix.length)).toEqual(prefix);
      expect(reloaded.messages.map(({ message }) => message.type)).toEqual([
        ...prefix.map(({ message }) => message.type), 'user-message', 'assistant-message',
      ]);
      expect(userContents(reloaded.messages)).toEqual([first, middle, last]);
      expect(assistantContents(reloaded.messages)).toEqual([firstReply, middleReply, currentEdit]);
      expect((await openCodeNativeSession(fixture, chatId)).agentSessionId).toBe(current.agentSessionId);
    });
  }, 120_000);

  test('[TLV5-A01-OPENCODE-SCRIPTED-01] [TLV5-L09.05-OPENCODE-SCRIPTED-01] warns after a crash before publishing a persisted reply and only imports it on Reload', async () => {
    await withLedgerFixture('opencode-crash-after-native-persist', async (fixture, { model }) => {
      const chatId = fixture.newChatId();
      const firstInput = 'Synthetic baseline input before controller crash';
      const firstReply = 'Synthetic baseline reply before controller crash';
      const lostInput = 'Synthetic next input before controller crash';
      const lostReply = 'SYNTHETIC_PERSISTED_BUT_UNPUBLISHED_OPENCODE_REPLY';
      model.scriptTurn([chatCompletionsText(firstReply)]);
      const cursor = fixture.client.markEvents();
      const start = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: firstInput,
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: start.turnId, marker: firstReply, afterIndex: cursor });
      const baseline = await fixture.client.getMessages(chatId);
      const baselineReply = baseline.messages.find(({ message }) => message.type === 'assistant-message');
      if (!baselineReply) throw new Error('No persisted baseline reply.');
      const native = await openCodeNativeSession(fixture, chatId);
      const transport = OpenCodeTransportController.forFixture(fixture);
      const connection = await transport.activeGlobalConnectionId();
      await transport.holdGlobalStreamThroughMarkers(connection, lostReply, lostReply);
      model.scriptTurn([chatCompletionsText(lostReply)]);
      const resume = scriptedOpenCodeRunRequest({ chatId, command: lostInput });
      await fixture.client.runChat(resume);
      await transport.waitForStartMarkerHeld(connection);

      const persistedReply = () => {
        const rows = readOpenCodeSessionRows(native);
        const part = rows.parts.find(({ data }) => data.text === lostReply);
        return rows.messages.find(({ id, data }) => id === part?.message_id && data.type === 'assistant');
      };
      const until = Date.now() + LIVE_TURN_TIMEOUT_MS;
      while (!persistedReply() && Date.now() < until) await Bun.sleep(25);
      expect(persistedReply()?.time_created ?? 0).toBeGreaterThan(Date.parse(baselineReply.message.timestamp));
      const ledger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
      const before = probeTranscriptLedger(ledger);
      expect(before.at(-1)).toMatchObject({ kind: 'user-input', clientMessageId: resume.clientMessageId });
      expect(before.filter(({ kind }) => kind === 'run-ended')).toHaveLength(1);
      expect(JSON.stringify(before)).not.toContain(lostReply);
      const beforePage = await fixture.client.getMessages(chatId);
      expect(beforePage.resendCandidates).toEqual([]);
      const restoredPage = {
        ...beforePage,
        resendCandidates: [{ ordinal: before.at(-1)!.ordinal, content: lostInput, attachmentNames: [] }],
      };

      const supervisors = await readExecutionSupervisorStates(fixture);
      expect(supervisors).toHaveLength(1);
      await fixture.crashAndRestartGarcon({ beforeStart: () => waitForSupervisorExit(supervisors) });
      expect(await openCodeNativeSession(fixture, chatId)).toEqual(native);
      expect(persistedReply()).toBeDefined();
      expect(probeTranscriptLedger(ledger)).toEqual(before);
      const { client } = fixture;
      expect(await client.getMessages(chatId)).toEqual(restoredPage);
      const waitForWarning = async (afterIndex: number) => {
        const { timestamp, ...notice } = await client.waitForEvent(
          (event): event is ChatOperationalNoticeMessage => event.type === 'chat-operational-notice' && event.chatId === chatId,
          'fixed native drift warning for withheld OpenCode output', { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS },
        );
        expect(Number.isFinite(Date.parse(timestamp))).toBe(true);
        expect(notice).toEqual({
          type: 'chat-operational-notice', chatId, noticeType: 'warning', content: NATIVE_TRANSCRIPT_DRIFT_NOTICE,
          detail: { type: 'native-transcript-drift' },
        });
      };
      const firstCheck = client.markEvents();
      expect(await client.getMessages(chatId, { purpose: 'activation' })).toEqual(restoredPage);
      await waitForWarning(firstCheck);

      const restarted = OpenCodeTransportController.forFixture(fixture);
      const historyPath = `/session/${native.agentSessionId}/message`;
      await restarted.holdNextResponse(historyPath);
      const secondCheck = client.markEvents();
      expect(await client.getMessages(chatId, { purpose: 'activation' })).toEqual(restoredPage);
      const response = await restarted.waitForResponseHeld(historyPath);
      expect(probeTranscriptLedger(ledger)).toEqual(before);
      await restarted.releaseResponse(response);
      await waitForWarning(secondCheck);
      expect(probeTranscriptLedger(ledger)).toEqual(before);
      expect(await client.getMessages(chatId)).toEqual(restoredPage);

      await reloadFromNativeHistory(fixture, chatId);
      const reloaded = await client.getMessages(chatId);
      expect(reloaded.transcriptViewId).not.toBe(beforePage.transcriptViewId);
      expect(userContents(reloaded.messages)).toEqual([firstInput, lostInput]);
      expect(assistantContents(reloaded.messages)).toEqual([firstReply, lostReply]);
      expect(client.eventsSince(firstCheck).filter((event) =>
        event.type === 'chat-operational-notice' && event.chatId === chatId)).toHaveLength(2);
      expect(model.requests()).toHaveLength(2);
    });
  }, 120_000);

  test('[TLV5-L11.03-OPENCODE-SCRIPTED-01] settles a peer OpenCode turn while a separate handoff compaction is held and fails', async () => {
    await withLedgerFixture('opencode-peer-during-failed-handoff', async (fixture, { model }) => {
      const { client } = fixture;
      const source = fixture.directAgents.openAi;
      const target = fixture.directAgents.anthropic;
      const sourceId = fixture.newChatId();
      const payload = '\u754c'.repeat(8_000);
      for (let index = 0; index < 8; index += 1) {
        const input = { chatId: sourceId, agent: source, content: `Synthetic handoff input ${index}: ${payload}` };
        const turn = index === 0
          ? await client.startDirectChat({ ...input, projectPath: fixture.executionDirs.project })
          : await client.runDirectChat(input);
        expect((await client.waitForTurnTerminal(sourceId, turn.turnId)).type).toBe('agent-run-finished');
      }
      const { chat: sourceChat } = await client.getChatSnapshot(sourceId, 0);
      const sourceLedger = transcriptLedgerPath(fixture.dirs.workspace, sourceId);
      const sourceRows = probeTranscriptLedger(sourceLedger);
      await client.updateSettings({ ui: { agentSwitchCompaction: {
        executorId: client.executorId, enabled: true, contextWindowTokens: 200_000,
        agentId: source.agentId, model: source.provider.model, apiProviderId: source.provider.providerId,
        modelEndpointId: source.provider.endpointId, modelProtocol: source.provider.protocol, thinkingMode: 'none',
      } } });

      const peerId = fixture.newChatId();
      const baseline = 'Synthetic OpenCode peer baseline reply';
      model.scriptTurn([chatCompletionsText(baseline)]);
      const peerStartCursor = client.markEvents();
      const peerStart = await client.startChat(scriptedOpenCodeStartRequest({
        chatId: peerId, projectPath: fixture.executionDirs.project, command: 'Synthetic OpenCode peer baseline input',
      }));
      await waitForVisibleResponse({ fixture, chatId: peerId, turnId: peerStart.turnId, marker: baseline, afterIndex: peerStartCursor });
      const native = await openCodeNativeSession(fixture, peerId);
      const peerBefore = await client.getMessages(peerId);
      const peerLedger = transcriptLedgerPath(fixture.dirs.workspace, peerId);
      const peerPrefix = probeTranscriptLedger(peerLedger);
      const direct = fixture.fakeProviders.openAi;
      const directCount = direct.requests().length;
      const targetCount = fixture.fakeProviders.anthropic.requests().length;
      const held = direct.holdNext({ model: source.provider.model });
      direct.failNextHttp({ model: source.provider.model }, 503, 'Synthetic second handoff compaction failure');
      const handoffInput = 'Synthetic handoff input that must not enter either ledger';
      const handoff = client.handoffDirectChat({
        chatId: sourceId, content: handoffInput, agent: target, expectedAgentOwnershipEpoch: sourceChat.agentOwnershipEpoch,
      }).then(() => null, (error: unknown) => error);

      let committedPeer;
      try {
        expect((await held.received).lastUserText).toContain(handoffInput);
        const reply = 'Synthetic OpenCode peer reply while handoff is held';
        model.scriptTurn([chatCompletionsText(reply)]);
        const cursor = client.markEvents();
        const peerRun = scriptedOpenCodeRunRequest({ chatId: peerId, command: 'Synthetic OpenCode peer work during handoff' });
        const peer = await withTimeout(client.runChat(peerRun), 10_000, () => 'Peer admission waited behind the held handoff');
        await waitForVisibleResponse({ fixture, chatId: peerId, turnId: peer.turnId, marker: reply, afterIndex: cursor });
        committedPeer = probeTranscriptLedger(peerLedger);
        expect(committedPeer.slice(0, peerPrefix.length)).toEqual(peerPrefix);
        expect(committedPeer.slice(peerPrefix.length)).toMatchObject([
          { kind: 'user-input', clientMessageId: peerRun.clientMessageId },
          { kind: 'provider-row', value: { type: 'assistant-message', content: reply } },
          { kind: 'run-ended', value: { outcome: 'finished' } },
        ]);
        expect(probeTranscriptLedger(sourceLedger)).toEqual(sourceRows);
        expect(direct.requests()).toHaveLength(directCount + 1);
      } finally {
        expect(held.releaseStreamError('Synthetic first handoff compaction failure')).toBe(true);
      }

      expect(await handoff).toMatchObject({ status: 502, body: { errorCode: 'CARRYOVER_COMPACTION_FAILED' } });
      expect(direct.requests()).toHaveLength(directCount + 2);
      expect(fixture.fakeProviders.anthropic.requests()).toHaveLength(targetCount);
      const { chat: restored } = await client.getChatSnapshot(sourceId, 0);
      expect(restored).toMatchObject({ agentId: source.agentId, agentOwnershipEpoch: sourceChat.agentOwnershipEpoch });
      expect(probeTranscriptLedger(sourceLedger)).toEqual(sourceRows);
      expect(probeTranscriptLedger(peerLedger)).toEqual(committedPeer);
      expect((await client.getMessages(peerId)).transcriptViewId).toBe(peerBefore.transcriptViewId);
      expect(model.requests().map(({ sessionIdHeader }) => sessionIdHeader)).toEqual([native.agentSessionId, native.agentSessionId]);
      model.assertSettled();
    });
  }, 120_000);

  test('[TLV5-L07.10-OPENCODE-SCRIPTED-01] [TLV5-TEST.07-OPENCODE-SCRIPTED-01] retires repeated OpenCode bindings without replacing the held peer source', async () => {
    let supervised: Awaited<ReturnType<typeof readExecutionSupervisorStates>> = [];
    await withLedgerFixture('opencode-retired-bindings', async (fixture, { model }) => {
      const { client } = fixture;
      const peerId = fixture.newChatId();
      const peerInput = 'Synthetic held peer input during binding retirement';
      const peerReply = 'Synthetic held peer reply after binding retirement';
      const heldPeer = model.scriptHeldTurn([chatCompletionsText(peerReply)]);
      try {
        const cursor = client.markEvents();
        const peer = await client.startChat(scriptedOpenCodeStartRequest({
          chatId: peerId, projectPath: fixture.executionDirs.project, command: peerInput,
        }));
        const entered = await heldPeer.requested;
        const peerNative = await openCodeNativeSession(fixture, peerId);
        expect(entered).toMatchObject({ sessionIdHeader: peerNative.agentSessionId, lastUserText: peerInput });
        const ledger = transcriptLedgerPath(fixture.dirs.workspace, peerId);
        const pending = probeTranscriptLedger(ledger);
        expect(pending.some(({ kind }) => kind === 'run-ended')).toBe(false);
        const pendingPage = await client.getMessages(peerId);
        const transport = OpenCodeTransportController.forFixture(fixture);
        const connection = await transport.activeGlobalConnectionId();
        const identities = async () => (await readExecutionSupervisorStates(fixture))
          .map(({ generationId, providerPid, providerStartTimeTicks, status }) =>
            ({ generationId, providerPid, providerStartTimeTicks, status }));
        const baseline = await identities();
        expect(baseline).toEqual([expect.objectContaining({ status: 'running' })]);
        const assertSameSource = async () => {
          expect(await identities()).toEqual(baseline);
          expect(await transport.connections()).toEqual([
            expect.objectContaining({ id: connection, reset: false, closed: false }),
          ]);
        };
        const sessions = [peerNative.agentSessionId];

        for (let cycle = 0; cycle < 4; cycle += 1) {
          const chatId = fixture.newChatId();
          const command = `Synthetic retiring input ${cycle}`;
          const reply = `Synthetic retiring reply ${cycle}`;
          const childCursor = client.markEvents();
          model.scriptTurn([chatCompletionsText(reply)]);
          const child = await client.startChat(scriptedOpenCodeStartRequest({
            chatId, projectPath: fixture.executionDirs.project, command,
          }));
          await waitForVisibleResponse({ fixture, chatId, turnId: child.turnId, marker: reply, afterIndex: childCursor });
          const native = await openCodeNativeSession(fixture, chatId);
          expect(sessions).not.toContain(native.agentSessionId);
          sessions.push(native.agentSessionId);
          expect(model.requests().at(-1)).toMatchObject({ sessionIdHeader: native.agentSessionId, lastUserText: command });
          expect(await client.deleteChat(chatId)).toMatchObject({ success: true });
          expect((await client.listChats()).sessions.map(({ id }) => id)).toEqual([peerId]);
          expect(await Bun.file(transcriptLedgerPath(fixture.dirs.workspace, chatId)).exists()).toBe(false);
          await assertSameSource();
          expect(probeTranscriptLedger(ledger)).toEqual(pending);
        }

        heldPeer.release();
        await waitForVisibleResponse({ fixture, chatId: peerId, turnId: peer.turnId, marker: peerReply, afterIndex: cursor });
        const settled = probeTranscriptLedger(ledger);
        expect(settled.slice(0, pending.length)).toEqual(pending);
        expect(settled.slice(pending.length)).toMatchObject([
          { kind: 'provider-row', value: { type: 'assistant-message', content: peerReply } },
          { kind: 'run-ended', value: { outcome: 'finished' } },
        ]);
        const recoveryReply = 'Synthetic peer resume reply after retirement';
        model.scriptTurn([chatCompletionsText(recoveryReply)]);
        const resumedCursor = client.markEvents();
        const resumed = await client.runChat(scriptedOpenCodeRunRequest({
          chatId: peerId, command: 'Synthetic peer resume input after retirement',
        }));
        await waitForVisibleResponse({ fixture, chatId: peerId, turnId: resumed.turnId, marker: recoveryReply, afterIndex: resumedCursor });
        expect((await client.getMessages(peerId)).transcriptViewId).toBe(pendingPage.transcriptViewId);
        expect(model.requests().map(({ sessionIdHeader }) => sessionIdHeader)).toEqual([...sessions, peerNative.agentSessionId]);
        await assertSameSource();
        supervised = await readExecutionSupervisorStates(fixture);
        model.assertSettled();
      } finally {
        heldPeer.release();
      }
    });
    await waitForSupervisorExit(supervised);
  }, 120_000);

  test('[TLV5-L07.07-OPENCODE-SCRIPTED-02] [TLV5-TEST.02-OPENCODE-SCRIPTED-01] rejects mounted duplicate Start before a second native call', async () => {
    await withLedgerFixture('opencode-duplicate-start', async (fixture, { model }) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const request = (command: string) => scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command,
      });
      const command = 'Synthetic first Start held by the OpenCode model';
      const reply = 'Synthetic original reply after duplicate Start refusal';
      const hold = model.scriptHeldTurn([chatCompletionsText(reply)]);
      try {
        const cursor = client.markEvents();
        const original = await client.startChat(request(command));
        const observed = await hold.requested;
        const native = await openCodeNativeSession(fixture, chatId);
        expect(observed).toMatchObject({ sessionIdHeader: native.agentSessionId, lastUserText: command });
        const transport = OpenCodeTransportController.forFixture(fixture);
        const connection = await transport.activeGlobalConnectionId();
        const nativeLaunches = async () => (await transport.requests())
          .filter(({ method, path }) => method === 'POST'
            && (path === '/session' || /\/session\/[^/]+\/prompt$/.test(path)));
        const calls = await nativeLaunches();
        expect(calls.map(({ path }) => path)).toEqual(['/session', `/session/${native.agentSessionId}/prompt`]);
        const ledger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
        const pending = probeTranscriptLedger(ledger);
        expect(pending.some(({ kind }) => kind === 'run-ended')).toBe(false);
        const page = await client.getMessages(chatId);

        expect(await rejectionOf(client.startChat(request('Synthetic refused duplicate native launch'))))
          .toMatchObject({ status: 409, body: { errorCode: 'CHAT_ID_COLLISION', retryable: false } });
        expect(await nativeLaunches()).toEqual(calls);
        expect(model.requests()).toHaveLength(1);
        expect(probeTranscriptLedger(ledger)).toEqual(pending);
        expect(await client.getMessages(chatId)).toEqual(page);
        expect(await transport.activeGlobalConnectionId()).toBe(connection);

        hold.release();
        await waitForVisibleResponse({ fixture, chatId, turnId: original.turnId, marker: reply, afterIndex: cursor });
        const settled = probeTranscriptLedger(ledger);
        expect(settled.slice(0, pending.length)).toEqual(pending);
        expect(settled.slice(pending.length)).toMatchObject([
          { kind: 'provider-row', value: { type: 'assistant-message', content: reply } },
          { kind: 'run-ended', value: { outcome: 'finished' } },
        ]);
        expect(await nativeLaunches()).toEqual(calls);
        expect(await openCodeNativeSession(fixture, chatId)).toEqual(native);
        model.assertSettled();
      } finally {
        hold.release();
      }
    });
  }, 120_000);

  test('a refused recorded steer leaves the next queued command runnable', async () => {
    await withLedgerFixture('opencode-refused-queue-steer', async (fixture, { model }) => {
      const { client } = fixture;
      const transport = OpenCodeTransportController.forFixture(fixture);
      const chatId = fixture.newChatId();
      const initial = 'Synthetic original prompt';
      const refused = 'Synthetic rejected guidance';
      const queued = 'Synthetic next command';
      const held = holdOpenCodeTurnAfterTool(fixture, model, [chatCompletionsText('Initial reply')], chatId);
      model.scriptTurn([chatCompletionsText('Next reply')]);
      const cursor = client.markEvents();
      const first = await client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: initial,
      }));
      await held.requested;
      await client.enqueueNew(chatId, refused);
      await client.enqueueNew(chatId, queued);
      const { control: { queue } } = await client.pauseQueue(chatId);
      const [entry, next] = queue.entries;
      if (!queue.pause || !entry || !next) throw new Error('Expected two paused commands.');
      try {
        const { agentSessionId } = await openCodeNativeSession(fixture, chatId);
        await transport.refuseNextPost(`/session/${agentSessionId}/prompt`, 'Synthetic refused steer');
        const beforeSteer = client.markEvents();
        const error = await rejectionOf(client.steerQueued({
          chatId, entryId: entry.id, clientRequestId: crypto.randomUUID(),
          expectedRevision: entry.revision, expectedReorderRevision: queue.reorderRevision,
        }));
        expect(error).toMatchObject({
          status: 409, body: { errorCode: 'STEER_PROVIDER_REJECTED', deliveryOutcome: 'not-sent' },
        });
        const { queue: after } = await client.getExecutionControl(chatId);
        expect(after.entries).toEqual([next]);
        expect(after.recentlyDispatched).toContainEqual(expect.objectContaining({
          entryId: entry.id, revision: entry.revision, steerOutcome: 'not-sent',
        }));
        const receipt = await client.waitForEvent(
          (event): event is ChatExecutionControlUpdatedMessage => event.type === 'chat-execution-control-updated'
            && event.chatId === chatId
            && event.control.queue.recentlyDispatched.some((dispatched) =>
              dispatched.entryId === entry.id && dispatched.steerOutcome === 'not-sent'),
          'refused steer reported as not sent to every browser', { afterIndex: beforeSteer, timeoutMs: 5_000 },
        );
        expect(receipt.control.queue.entries.map((queuedEntry) => queuedEntry.id)).toEqual([next.id]);
      } finally {
        held.release();
      }
      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: 'Initial reply', afterIndex: cursor });
      const afterIndex = client.markEvents();
      await client.resumeQueue(chatId, queue.pause.id);
      const terminal = await client.waitForTurnTerminal(chatId, undefined, { afterIndex, timeoutMs: LIVE_TURN_TIMEOUT_MS });
      expect(terminal.type).toBe('agent-run-finished');
      expect(terminal.turnId).not.toBe(first.turnId);
      expect(userContents((await client.getMessages(chatId)).messages)).toEqual([initial, refused, queued]);
      expect(model.requests().filter(request => request.userTexts.includes(refused))).toHaveLength(0);
      expect(model.requests().filter(request => request.userTexts.includes(queued))).toHaveLength(1);
      expect((await client.getExecutionControl(chatId)).queue.entries).toHaveLength(0);
      model.assertSettled();
    });
  }, 120_000);
});

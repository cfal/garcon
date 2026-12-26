import { Database } from 'bun:sqlite';
import { existsSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import type { ChatMessagesMessage } from '../../../contract/ws-events.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import type { ChatMessagesPage } from '../../support/garcon-client.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import {
  withIntegrationFixture,
  type IntegrationFixture,
  type IntegrationFixtureOptions,
} from '../../support/integration-fixture.js';
import {
  expectFinished,
  reloadFromNativeHistory,
  LIVE_TURN_TIMEOUT_MS,
  waitForInterruptedTurn,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import { OpenCodeTransportController } from '../../support/opencode-transport-controller.js';
import {
  nativeServiceHeaders,
  openCodeNativeSession,
  openCodePaths,
  readExecutionSupervisorStates,
  readOpenCodeSessionCount,
  readOpenCodeSessionRows,
  scriptedOpenCodeRunRequest,
  scriptedOpenCodeStartRequest,
  startScriptedOpenCodeTestEnvironment,
  type ScriptedOpenCodeTestEnvironment,
} from '../../support/scripted-opencode.js';
import { droppedTranscriptSinkWarnings } from '../../support/transcript-sink-warnings.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';

let environment: ScriptedOpenCodeTestEnvironment | undefined;

describe.skipIf(process.platform !== 'linux')('OpenCode global event stream through a real proxy', () => {
  beforeEach(() => {
    environment = startScriptedOpenCodeTestEnvironment({ proxy: true });
  });

  afterEach(() => {
    environment?.dispose();
    environment = undefined;
  });

  test('does not create a session or prompt before the global connected frame', async () => {
    const testEnvironment = requireEnvironment();
    const reply = marker('HELD_REPLY');
    testEnvironment.model.scriptTurn([chatCompletionsText(reply)]);

    await withIntegrationFixture('opencode-held-connected-frame', async (fixture) => {
      const controller = OpenCodeTransportController.forFixture(fixture);
      await fixture.client.listAgentCatalog();
      await controller.holdNextConnectedFrame();

      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const startPromise = fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('HELD_PROMPT'),
      }));

      const heldConnection = await controller.waitForConnectedFrameHeld();
      expect(nativeSessionCount(fixture)).toBe(0);
      expect(testEnvironment.model.requests()).toHaveLength(0);
      expect(fixture.client.eventsSince(cursor).some((event) =>
        event.type === 'chat-session-created' && event.chatId === chatId
      )).toBe(false);

      await controller.releaseConnectedFrame(heldConnection);
      const turn = await startPromise;
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: turn.turnId,
        marker: reply,
        afterIndex: cursor,
      });
      expect(nativeSessionCount(fixture)).toBe(1);
      expect(testEnvironment.model.requests()).toHaveLength(1);

      const requests = await controller.requests();
      const paths = requests.map((request) => request.path);
      expect(paths).toContain('/event');
      expect(paths).not.toContain('/tui/show-toast');
      const globalStreamIndex = requests.findIndex((request) => request.path === '/event');
      const deliveryProbeIndex = requests.findIndex((request, i) =>
        i > globalStreamIndex && request.method === 'GET' && request.path === '/info'
      );
      const promptIndex = requests.findIndex((request) => (
        request.method === 'POST'
        && /\/session\/[^/]+\/prompt$/.test(request.path)
      ));
      expect(deliveryProbeIndex).toBeGreaterThan(globalStreamIndex);
      expect(promptIndex).toBeGreaterThan(deliveryProbeIndex);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-L07.08-OPENCODE-SCRIPTED-01] fails an active turn before reconnect and ignores late events from the retired turn', async () => {
    const testEnvironment = requireEnvironment();
    const heldReply = marker('RESET_HELD_REPLY');
    const successorReply = marker('RESET_SUCCESSOR_REPLY');
    const held = testEnvironment.model.scriptHeldTurn([chatCompletionsText(heldReply)]);

    await withIntegrationFixture('opencode-global-stream-reset', async (fixture) => {
      const controller = OpenCodeTransportController.forFixture(fixture);
      const chatId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const turn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId,
        projectPath: fixture.dirs.project,
        command: marker('RESET_HELD_PROMPT'),
      }));
      if (!turn.turnId) throw new Error('OpenCode start response omitted its turn id.');
      await held.requested;

      const activeConnection = await controller.activeGlobalConnectionId();
      const terminalPromise = fixture.client.waitForTurnTerminal(chatId, turn.turnId, {
        afterIndex: cursor,
        timeoutMs: LIVE_TURN_TIMEOUT_MS,
      });
      await controller.resetGlobalConnection(activeConnection);
      const terminal = await terminalPromise;
      expect(terminal.type).toBe('agent-run-failed');
      const events = fixture.client.eventsSince(cursor);
      const terminalIndex = events.findIndex((event) =>
        event.type === 'agent-run-failed'
        && event.chatId === chatId
        && event.turnId === turn.turnId);
      expect(terminalIndex).toBeGreaterThanOrEqual(0);

      expect(await controller.connections()).toHaveLength(1);
      const native = await openCodeNativeSession(fixture, chatId);
      held.release();
      const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
      while (readOpenCodeSessionRows(native).messages.at(-1)?.data.outcome !== 'succeeded') {
        if (Date.now() > deadline) throw new Error('Native turn did not settle after disconnect.');
        await Bun.sleep(25);
      }
      expect(readOpenCodeSessionRows(native).parts.some((row) => row.data.text === heldReply)).toBe(true);
      expect(JSON.stringify((await fixture.client.getMessages(chatId)).messages)).not.toContain(heldReply);
      await reloadFromNativeHistory(fixture, chatId);
      expect(JSON.stringify((await fixture.client.getMessages(chatId)).messages)).toContain(heldReply);

      testEnvironment.model.scriptTurn([chatCompletionsText(successorReply)]);
      const successorCursor = fixture.client.markEvents();
      const successor = await fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId,
        command: marker('RESET_SUCCESSOR_PROMPT'),
      }));
      await waitForVisibleResponse({
        fixture,
        chatId,
        turnId: successor.turnId,
        marker: successorReply,
        afterIndex: successorCursor,
      });
      await controller.waitForGlobalConnectionCount(2);
      expect(fixture.client.eventsSince(cursor).slice(terminalIndex + 1).some((event) =>
        event.type === 'chat-messages'
        && event.chatId === chatId
        && event.turnId === turn.turnId
      )).toBe(false);


      const paths = (await controller.requests()).map((request) => request.path);
      expect(paths).toContain('/event');
      expect(paths).not.toContain('/tui/show-toast');
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-L05.03-OPENCODE-SCRIPTED-01] [TLV5-L07.06-OPENCODE-SCRIPTED-01] [TLV5-TEST.03-OPENCODE-SCRIPTED-01] commits buffered native output after the Garcon interrupt terminal', async () => {
    const testEnvironment = requireEnvironment();
    const lateReply = marker('LATE_OPEN_SINK_REPLY');
    const peerReply = marker('LATE_OPEN_SINK_PEER_REPLY');
    const held = testEnvironment.model.scriptHeldTurn([chatCompletionsText(lateReply)]);

    await withIntegrationFixture('opencode-late-open-sink', async (fixture) => {
      const transport = OpenCodeTransportController.forFixture(fixture);
      const chatId = fixture.newChatId();
      const ledger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
      const started = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('LATE_OPEN_SINK_PROMPT'),
      }));
      await held.requested;
      if (fixture.client.executorId !== 'local') {
        await fixture.client.get('/api/v1/models?executorId=local');
      }
      const connection = await transport.activeGlobalConnectionId();
      await transport.holdGlobalStreamThroughMarkers(connection, lateReply, peerReply);
      held.release();
      await transport.waitForStartMarkerHeld(connection);
      const stopCursor = fixture.client.markEvents();
      expect(await fixture.client.stopChat({ chatId, clientRequestId: crypto.randomUUID() }))
        .toMatchObject({ outcome: 'interrupt-requested' });
      await fixture.client.waitForProcessing(chatId, false, { afterIndex: stopCursor });
      await waitForInterruptedTurn(fixture.client, chatId, started.turnId, stopCursor);
      const before = probeTranscriptLedger(ledger);
      expect(before.filter(({ kind }) => kind === 'run-ended')).toEqual([
        expect.objectContaining({ value: expect.objectContaining({ outcome: 'interrupted', origin: 'core' }) }),
      ]);
      expect(JSON.stringify(before)).not.toContain(lateReply);
      const beforePage = await fixture.client.getMessages(chatId);
      const lateOrdinal = before.at(-1)!.ordinal + 1;

      testEnvironment.model.scriptTurn([chatCompletionsText(peerReply)]);
      const peerId = fixture.newChatId();
      const peerCursor = fixture.client.markEvents();
      const peer = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: peerId, projectPath: fixture.dirs.project, command: marker('LATE_OPEN_SINK_PEER_PROMPT'),
      }));
      await transport.waitForEndMarkerBuffered(connection);
      await transport.releaseGlobalConnection(connection);
      await fixture.client.waitForEvent(
        (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
          && event.transcriptViewId === beforePage.transcriptViewId
          && event.messages.some(({ ordinal }) => ordinal === lateOrdinal),
        'OpenCode late row on the interrupted chat',
        { afterIndex: stopCursor, timeoutMs: LIVE_TURN_TIMEOUT_MS },
      );
      await waitForVisibleResponse({ fixture, chatId: peerId, turnId: peer.turnId, marker: peerReply, afterIndex: peerCursor });

      const after = probeTranscriptLedger(ledger);
      expect(after.slice(0, before.length)).toEqual(before);
      expect(after.slice(before.length)).toEqual([
        expect.objectContaining({
          ordinal: lateOrdinal, kind: 'provider-row',
          value: expect.objectContaining({ type: 'assistant-message', content: lateReply }),
        }),
      ]);
      const latePage = await fixture.client.getMessages(chatId);
      expect(latePage.transcriptViewId).toBe(beforePage.transcriptViewId);
      expect(assertSingleLiveAssistant(fixture, latePage, stopCursor, lateReply).ordinal).toBe(lateOrdinal);
      const peerPage = await fixture.client.getMessages(peerId);
      const peerRow = assertSingleLiveAssistant(fixture, peerPage, peerCursor, peerReply);
      expect(peerPage.transcriptViewId).not.toBe(latePage.transcriptViewId);
      expect(probeTranscriptLedger(transcriptLedgerPath(fixture.dirs.workspace, peerId))
        .filter(({ kind }) => kind === 'provider-row')).toEqual([
        expect.objectContaining({
          ordinal: peerRow.ordinal,
          value: expect.objectContaining({ type: 'assistant-message', content: peerReply }),
        }),
      ]);
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-L07.08-OPENCODE-CROSS-CHAT-SCRIPTED-01] [TLV5-TEST.03-OPENCODE-SCRIPTED-02] absorbs a stale publish without failing another chat', async () => {
    const testEnvironment = requireEnvironment();
    const staleReply = marker('CROSS_CHAT_STALE_REPLY');
    const liveReply = marker('CROSS_CHAT_LIVE_REPLY');
    const handoffReply = marker('CROSS_CHAT_HANDOFF_REPLY');
    const stale = testEnvironment.model.scriptHeldTurn([chatCompletionsText(staleReply)]);

    await withIntegrationFixture('opencode-cross-chat-stale-publish', async (fixture) => {
      const controller = OpenCodeTransportController.forFixture(fixture);
      const staleChatId = fixture.newChatId();
      const staleCursor = fixture.client.markEvents();
      await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: staleChatId,
        projectPath: fixture.dirs.project,
        command: marker('CROSS_CHAT_STALE_PROMPT'),
      }));
      await stale.requested;

      const sharedConnection = await controller.activeGlobalConnectionId();
      if (fixture.client.executorId !== 'local') {
        await fixture.client.get('/api/v1/models?executorId=local');
        expect(readOpenCodeSessionCount(openCodePaths(fixture.dirs, 'remote-controller').database)).toBe(0);
        expect(readOpenCodeSessionCount(openCodePaths(fixture.executionDirs).database)).toBe(1);
      }
      await controller.holdGlobalStreamThroughMarkers(
        sharedConnection,
        staleReply,
        liveReply,
      );
      stale.release();
      await controller.waitForStartMarkerHeld(sharedConnection);
      const dropLogCursor = fixture.executionLogs.length;

      const stopCursor = fixture.client.markEvents();
      expect(await fixture.client.stopChat({
        chatId: staleChatId,
        clientRequestId: crypto.randomUUID(),
      })).toMatchObject({ outcome: 'interrupt-requested' });
      await fixture.client.waitForProcessing(staleChatId, false, { afterIndex: stopCursor });

      const handoffRequest = fixture.fakeProviders.openAi.holdNext({
        model: fixture.directAgents.openAi.provider.model,
      });
      const handoffCursor = fixture.client.markEvents();
      const handoffPromise = fixture.client.handoffDirectChat({
        chatId: staleChatId,
        content: marker('CROSS_CHAT_HANDOFF_PROMPT'),
        agent: fixture.directAgents.openAi,
      });
      await handoffRequest.received;
      expect(handoffRequest.releaseText(handoffReply)).toBe(true);
      const handoff = await handoffPromise;
      await waitForVisibleResponse({
        fixture,
        chatId: staleChatId,
        turnId: handoff.turnId,
        marker: handoffReply,
        afterIndex: handoffCursor,
      });
      const staleLedger = transcriptLedgerPath(fixture.dirs.workspace, staleChatId);
      const stalePage = await fixture.client.getMessages(staleChatId);
      const staleRows = probeTranscriptLedger(staleLedger);

      testEnvironment.model.scriptTurn([chatCompletionsText(liveReply)]);
      const liveChatId = fixture.newChatId();
      const liveCursor = fixture.client.markEvents();
      const liveTurn = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: liveChatId,
        projectPath: fixture.dirs.project,
        command: marker('CROSS_CHAT_LIVE_PROMPT'),
      }));
      await controller.waitForEndMarkerBuffered(sharedConnection);

      expect((await controller.connections())).toEqual([
        expect.objectContaining({
          id: sharedConnection,
          markerHeld: true,
          endMarkerObserved: true,
          released: false,
          reset: false,
          closed: false,
        }),
      ]);
      await controller.releaseGlobalConnection(sharedConnection);
      await waitForVisibleResponse({
        fixture,
        chatId: liveChatId,
        turnId: liveTurn.turnId,
        marker: liveReply,
        afterIndex: liveCursor,
      });
      const dropLogLines = fixture.executionLogs.slice(dropLogCursor);
      const dropLogs = dropLogLines.join('\n');
      expect(droppedTranscriptSinkWarnings(dropLogLines, 'opencode').filter(fields => (
        fields.chatId === staleChatId && fields.eventType === 'rows'
      ))).toHaveLength(1);
      expect(dropLogs).not.toContain(staleReply);

      expect(await fixture.client.getMessages(staleChatId)).toEqual(stalePage);
      expect(probeTranscriptLedger(staleLedger)).toEqual(staleRows);
      const livePage = await fixture.client.getMessages(liveChatId);
      const liveRow = assertSingleLiveAssistant(fixture, livePage, liveCursor, liveReply);
      expect(livePage.transcriptViewId).not.toBe(stalePage.transcriptViewId);
      expect(probeTranscriptLedger(transcriptLedgerPath(fixture.dirs.workspace, liveChatId))
        .filter(({ kind }) => kind === 'provider-row')).toEqual([
        expect.objectContaining({
          ordinal: liveRow.ordinal,
          value: expect.objectContaining({ type: 'assistant-message', content: liveReply }),
        }),
      ]);
      expect((await controller.connections())).toEqual([
        expect.objectContaining({
          id: sharedConnection,
          released: true,
          reset: false,
          closed: false,
        }),
      ]);
      expect(fixture.client.eventsSince(staleCursor).some((event) =>
        event.type === 'agent-run-failed'
        && event.chatId === liveChatId
      )).toBe(false);
      testEnvironment.model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-HANDOFF.02-OPENCODE-SCRIPTED-01] fences pending handoff admission and publication without blocking reads', async () => {
    const environment = requireEnvironment();
    const lateReply = marker('PENDING_HANDOFF_LATE_REPLY');
    const peerReply = marker('PENDING_HANDOFF_PEER_REPLY');
    const held = environment.model.scriptHeldTurn([chatCompletionsText(lateReply)]);

    await withIntegrationFixture('opencode-pending-handoff-fence', async (fixture) => {
      const chatId = fixture.newChatId();
      const ledger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
      const transport = OpenCodeTransportController.forFixture(fixture);
      await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('PENDING_HANDOFF_SOURCE'),
      }));
      await held.requested;
      if (fixture.client.executorId !== 'local') {
        await fixture.client.get('/api/v1/models?executorId=local');
      }
      const connection = await transport.activeGlobalConnectionId();
      await transport.holdGlobalStreamThroughMarkers(connection, lateReply, peerReply);
      held.release();
      await transport.waitForStartMarkerHeld(connection);
      const stopCursor = fixture.client.markEvents();
      expect(await fixture.client.stopChat({ chatId, clientRequestId: crypto.randomUUID() }))
        .toMatchObject({ outcome: 'interrupt-requested' });
      await fixture.client.waitForProcessing(chatId, false, { afterIndex: stopCursor });
      const before = await fixture.client.getMessages(chatId);
      const rows = probeTranscriptLedger(ledger);
      const source = (await fixture.client.listChats()).sessions.find(({ id }) => id === chatId);
      if (!source) throw new Error('Handoff source was not registered.');

      const database = new Database(ledger);
      try {
        database.exec(`CREATE TRIGGER hold_handoff_boundary BEFORE INSERT ON transcript_rows
          WHEN NEW.kind = 'agent-switch' BEGIN SELECT RAISE(ABORT, 'Synthetic handoff boundary failure'); END;`);
      } finally {
        database.close();
      }
      const { agentId, provider, agentSettings } = fixture.directAgents.openAi;
      const pending = { status: 409, body: { errorCode: 'OWNERSHIP_TRANSFER_PENDING', retryable: true } };
      expect(await rejectionOf(fixture.client.post('/api/v1/chats/agent-handoff', {
        chatId,
        clientRequestId: crypto.randomUUID(),
        handoff: {
          expectedAgentOwnershipEpoch: source.agentOwnershipEpoch,
          target: {
            agentId, agentSettings, model: provider.model, apiProviderId: provider.providerId,
            modelEndpointId: provider.endpointId, modelProtocol: provider.protocol,
            permissionMode: 'default', thinkingMode: 'none',
          },
        },
      }))).toMatchObject(pending);
      const journal = JSON.parse(await readFile(join(fixture.dirs.workspace, 'agent-ownership-journal.json'), 'utf8'));
      expect(journal).toMatchObject({ ownershipIntents: [{
        chatId, kind: 'handoff', phase: 'commit-decided',
        watermark: { viewId: before.transcriptViewId, ordinal: before.lastOrdinal },
      }] });
      const calls = environment.model.requests().length;
      expect(await rejectionOf(fixture.client.runChat(scriptedOpenCodeRunRequest({
        chatId, command: marker('PENDING_HANDOFF_BLOCKED_INPUT'),
      })))).toMatchObject(pending);
      expect(environment.model.requests()).toHaveLength(calls);
      expect(await fixture.client.getMessages(chatId)).toEqual(before);

      const dropLogCursor = fixture.executionLogs.length;
      environment.model.scriptTurn([chatCompletionsText(peerReply)]);
      const peerId = fixture.newChatId();
      const cursor = fixture.client.markEvents();
      const peer = await fixture.client.startChat(scriptedOpenCodeStartRequest({
        chatId: peerId, projectPath: fixture.dirs.project, command: marker('PENDING_HANDOFF_PEER'),
      }));
      await transport.waitForEndMarkerBuffered(connection);
      await transport.releaseGlobalConnection(connection);
      await waitForVisibleResponse({ fixture, chatId: peerId, turnId: peer.turnId, marker: peerReply, afterIndex: cursor });
      const warnings = fixture.executionLogs.slice(dropLogCursor);
      expect(droppedTranscriptSinkWarnings(warnings, 'opencode').filter((fields) => (
        fields.chatId === chatId && fields.eventType === 'rows'
      ))).toHaveLength(1);
      expect(warnings.join('\n')).not.toContain(lateReply);
      expect(probeTranscriptLedger(ledger)).toEqual(rows);
      expect(await fixture.client.getMessages(chatId)).toEqual(before);
    }, withScriptedOpenCode());
  }, 120_000);

  test('refuses a busy native session without interrupting it and recovers once it settles', async () => {
    const { model } = requireEnvironment();
    const firstReply = marker('INITIAL_REPLY');
    const outsideInput = marker('BUSY_NATIVE_INPUT');
    const outsideReply = marker('BUSY_NATIVE_REPLY');
    const recoveryInput = marker('AFTER_IDLE_INPUT');
    const recoveryReply = marker('AFTER_IDLE_REPLY');
    model.scriptTurn([chatCompletionsText(firstReply)]);
    await withIntegrationFixture('opencode-busy-native', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const firstCursor = client.markEvents();
      const first = await client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: marker('INITIAL_INPUT'),
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: firstReply, afterIndex: firstCursor });
      const native = await openCodeNativeSession(fixture, chatId);
      const held = model.scriptHeldTurn([chatCompletionsText(outsideReply)]);
      const waitForNative = await startNativeTurn(fixture, native.agentSessionId, outsideInput);
      try {
        const request = await held.requested;
        const cursor = client.markEvents();
        const blocked = await client.runChat(scriptedOpenCodeRunRequest({ chatId, command: marker('BLOCKED') }));
        const failure = await client.waitForTurnTerminal(chatId, blocked.turnId, {
          afterIndex: cursor, timeoutMs: LIVE_TURN_TIMEOUT_MS,
        });
        expect(failure).toMatchObject({ type: 'agent-run-failed', error: expect.stringContaining('active or pending native work') });
        expect(request.abortedAt).toBeNull();
      } finally {
        held.release();
      }
      await waitForNative();
      expect(readOpenCodeSessionRows(native).parts.some(row => row.data.text === outsideReply)).toBe(true);
      model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const afterIndex = client.markEvents();
      const next = await client.runChat(scriptedOpenCodeRunRequest({ chatId, command: recoveryInput }));
      await waitForVisibleResponse({ fixture, chatId, turnId: next.turnId, marker: recoveryReply, afterIndex });
      expect(model.requests().slice(1).map(({ lastUserText }) => lastUserText)).toEqual([outsideInput, recoveryInput]);
      expect(JSON.stringify((await client.getMessages(chatId)).messages)).not.toContain(outsideReply);
      model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);

  test('[TLV5-L07.05-OPENCODE-SCRIPTED-01] [TLV5-TEST.09-OPENCODE-SCRIPTED-01] drops real native content with no Garcon operation identity', async () => {
    const { model } = requireEnvironment();
    const ownedReply = marker('UNOWNED_BASE_REPLY');
    const outsideInput = marker('UNOWNED_NATIVE_INPUT');
    const outsideReply = marker('UNOWNED_NATIVE_REPLY');
    const recoveryInput = marker('UNOWNED_RECOVERY_INPUT');
    const recoveryReply = marker('UNOWNED_RECOVERY_REPLY');
    model.scriptTurn([chatCompletionsText(ownedReply)]);

    await withIntegrationFixture('opencode-unowned-native-part', async (fixture) => {
      const { client } = fixture;
      const chatId = fixture.newChatId();
      const firstCursor = client.markEvents();
      const first = await client.startChat(scriptedOpenCodeStartRequest({
        chatId, projectPath: fixture.dirs.project, command: marker('UNOWNED_BASE_INPUT'),
      }));
      await waitForVisibleResponse({ fixture, chatId, turnId: first.turnId, marker: ownedReply, afterIndex: firstCursor });
      const native = await openCodeNativeSession(fixture, chatId);
      const ledger = transcriptLedgerPath(fixture.dirs.workspace, chatId);
      const before = probeTranscriptLedger(ledger);
      const page = await client.getMessages(chatId);
      const transport = OpenCodeTransportController.forFixture(fixture);
      const connection = await transport.activeGlobalConnectionId();
      const logCursor = fixture.executionLogs.length;
      const outsideCursor = client.markEvents();
      model.scriptTurn([chatCompletionsText(outsideReply)]);
      const waitForNative = await startNativeTurn(fixture, native.agentSessionId, outsideInput);
      await waitForNative();
      const rows = readOpenCodeSessionRows(native);
      expect(rows.messages.some(row => row.data.text === outsideInput)).toBe(true);
      expect(rows.parts.some(row => row.data.text === outsideReply)).toBe(true);
      const logs = fixture.executionLogs.slice(logCursor).join('\n');
      expect(logs).not.toContain(outsideInput);
      expect(logs).not.toContain(outsideReply);
      expect(probeTranscriptLedger(ledger)).toEqual(before);
      expect(await client.getMessages(chatId)).toEqual(page);
      expect(client.eventsSince(outsideCursor).filter(event =>
        event.type === 'chat-messages' && event.chatId === chatId)).toEqual([]);

      model.scriptTurn([chatCompletionsText(recoveryReply)]);
      const recoveryCursor = client.markEvents();
      const recovered = await client.runChat(scriptedOpenCodeRunRequest({ chatId, command: recoveryInput }));
      await waitForVisibleResponse({ fixture, chatId, turnId: recovered.turnId, marker: recoveryReply, afterIndex: recoveryCursor });
      const final = probeTranscriptLedger(ledger);
      expect(final.slice(0, before.length)).toEqual(before);
      expect(final.slice(before.length)).toEqual([
        expect.objectContaining({
          kind: 'user-input',
          value: expect.objectContaining({ message: expect.objectContaining({ type: 'user-message', content: recoveryInput }) }),
        }),
        expect.objectContaining({ kind: 'provider-row', value: expect.objectContaining({ content: recoveryReply }) }),
        expect.objectContaining({ kind: 'run-ended', value: expect.objectContaining({ outcome: 'finished' }) }),
      ]);
      expect(model.requests().slice(1).map(({ sessionIdHeader, lastUserText }) => ({ sessionIdHeader, lastUserText }))).toEqual([
        { sessionIdHeader: native.agentSessionId, lastUserText: outsideInput },
        { sessionIdHeader: native.agentSessionId, lastUserText: recoveryInput },
      ]);
      expect(await transport.activeGlobalConnectionId()).toBe(connection);
      model.assertSettled();
    }, withScriptedOpenCode());
  }, 120_000);
});

async function startNativeTurn(fixture: IntegrationFixture, sessionId: string, text: string) {
  const supervisors = (await readExecutionSupervisorStates(fixture)).filter(({ status }) => status === 'running');
  const backend = supervisors[0]?.backendUrl;
  if (supervisors.length !== 1 || !backend) throw new Error('Expected one proxied, fixture-owned OpenCode backend.');
  const session = encodeURIComponent(sessionId);
  const headers = await nativeServiceHeaders(fixture);
  const response = await fetch(new URL(`/api/session/${session}/prompt`, backend), {
    method: 'POST', headers, body: JSON.stringify({ text }), signal: AbortSignal.timeout(LIVE_TURN_TIMEOUT_MS),
  });
  expect(response.status).toBe(200);
  return async () => {
    const wait = await fetch(new URL(`/api/experimental/session/${session}/wait`, backend), {
      method: 'POST', headers, body: '{}', signal: AbortSignal.timeout(LIVE_TURN_TIMEOUT_MS),
    });
    expect(wait.status).toBe(204);
  };
}

function assertSingleLiveAssistant(
  fixture: IntegrationFixture,
  page: ChatMessagesPage,
  cursor: number,
  content: string,
) {
  const replies = page.messages.filter(({ message }) => message.type === 'assistant-message');
  expect(replies).toEqual([expect.objectContaining({ message: expect.objectContaining({ content }) })]);
  const row = replies[0]!;
  const live = fixture.client.eventsSince(cursor).flatMap(event => {
    if (event.type !== 'chat-messages' || event.chatId !== page.chatId) return [];
    return event.messages.filter(({ message }) => message.type === 'assistant-message')
      .map(reply => ({ chatId: event.chatId, transcriptViewId: event.transcriptViewId, ...reply }));
  });
  expect(live).toEqual([{ chatId: page.chatId, transcriptViewId: page.transcriptViewId, ...row }]);
  return row;
}

function requireEnvironment(): ScriptedOpenCodeTestEnvironment {
  if (!environment) throw new Error('Scripted OpenCode environment was not initialized.');
  return environment;
}

function withScriptedOpenCode(): IntegrationFixtureOptions {
  return requireEnvironment();
}

function nativeSessionCount(fixture: IntegrationFixture): number {
  const databasePath = openCodePaths(fixture.executionDirs).database;
  return existsSync(databasePath) ? readOpenCodeSessionCount(databasePath) : 0;
}

function marker(label: string): string {
  return `SCRIPTED_OPENCODE_STREAM_${label}_${crypto.randomUUID().replaceAll('-', '')}`;
}

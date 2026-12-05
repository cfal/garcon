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
  LIVE_TURN_TIMEOUT_MS,
  waitForInterruptedTurn,
  waitForVisibleResponse,
} from '../../support/live-agent.js';
import { OpenCodeTransportController } from '../../support/opencode-transport-controller.js';
import {
  OPENCODE_TEST_MODEL_ID,
  OPENCODE_TEST_PROVIDER,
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

// Locks the 119ecb4f transport contracts against the real pinned binary through the
// supervisor's reverse proxy: readiness waits for the connected frame and a transient event
// echo, a genuine socket reset fails the active turn before any reconnect, late provider events
// cannot leak under the retired turn, and the replacement global stream recovers.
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
      // Starting model discovery boots the pinned server and proxy without opening the
      // global event stream, so the hold can be armed deterministically.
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
      expect(paths).toContain('/global/event');
      expect(paths).not.toContain('/event');
      const globalStreamIndex = requests.findIndex((request) => request.path === '/global/event');
      const deliveryProbeIndex = requests.findIndex((request) =>
        request.method === 'POST' && request.path === '/tui/show-toast'
      );
      const promptIndex = requests.findIndex((request) => (
        request.method === 'POST'
        && /\/session\/[^/]+\/message$/.test(request.path)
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
      const terminalWinner = terminalPromise.then(() => 'terminal' as const);
      const reconnectWinner = controller.waitForGlobalConnectionCount(2)
        .then(() => 'reconnect' as const);

      await controller.resetGlobalConnection(activeConnection);
      // A silent SDK-owned retry would open the second connection before failing the turn.
      expect(await Promise.race([terminalWinner, reconnectWinner])).toBe('terminal');
      const terminal = await terminalPromise;
      expect(terminal.type).toBe('agent-run-failed');
      const events = fixture.client.eventsSince(cursor);
      const terminalIndex = events.findIndex((event) =>
        event.type === 'agent-run-failed'
        && event.chatId === chatId
        && event.turnId === turn.turnId);
      expect(terminalIndex).toBeGreaterThanOrEqual(0);

      // Garcon's outer retry owns the replacement stream.
      await controller.waitForGlobalConnectionCount(2);

      // The successor is admitted while the retired provider request remains held. Garcon
      // must quiesce that provider run before submitting the next prompt.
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
      // The successor response proves that OpenCode cancelled the held request and started a
      // new one. Releasing earlier lets the retired response beat the provider abort.
      held.release();
      // The successor terminal is a stream-order barrier after the provider's late completion.
      expect(fixture.client.eventsSince(cursor).slice(terminalIndex + 1).some((event) =>
        event.type === 'chat-messages'
        && event.chatId === chatId
        && event.turnId === turn.turnId
      )).toBe(false);
      const native = await openCodeNativeSession(fixture, chatId);
      const rows = readOpenCodeSessionRows(native);
      expect(rows.parts.some((row) =>
        row.data.type === 'text' && row.data.text === heldReply
      )).toBe(false);

      const paths = (await controller.requests()).map((request) => request.path);
      expect(paths).toContain('/global/event');
      expect(paths).not.toContain('/event');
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
        // Local discovery must not overwrite the worker proxy's observations or directives.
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
        // Fails roll-forward only after the controller has durably decided the handoff.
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
      const supervisors = (await readExecutionSupervisorStates(fixture)).filter(({ status }) => status === 'running');
      if (supervisors.length !== 1 || !supervisors[0]?.backendUrl) {
        throw new Error('Expected one proxied, fixture-owned OpenCode backend.');
      }

      const logCursor = fixture.executionLogs.length;
      const outsideCursor = client.markEvents();
      const endpoint = new URL(`/session/${encodeURIComponent(native.agentSessionId)}/message`, supervisors[0].backendUrl);
      endpoint.searchParams.set('directory', fixture.executionDirs.project);
      model.scriptTurn([chatCompletionsText(outsideReply)]);
      const response = await fetch(endpoint, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({
          model: { providerID: OPENCODE_TEST_PROVIDER, modelID: OPENCODE_TEST_MODEL_ID },
          parts: [{ type: 'text', text: outsideInput }],
        }),
        signal: AbortSignal.timeout(LIVE_TURN_TIMEOUT_MS),
      });
      await response.arrayBuffer();
      expect(response.status).toBe(200);
      const { parts } = readOpenCodeSessionRows(native);
      for (const content of [outsideInput, outsideReply]) {
        const part = parts.find(({ data }) => data.type === 'text' && data.text === content);
        if (!part) throw new Error('The native prompt did not persist both text parts.');
        const warning = await waitForUnownedPartWarning(fixture, logCursor, {
          eventType: 'message.part.updated',
          sessionId: native.agentSessionId,
          messageId: part.message_id,
          partId: part.id,
        });
        expect(warning).not.toContain(outsideInput);
        expect(warning).not.toContain(outsideReply);
      }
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

async function waitForUnownedPartWarning(
  fixture: IntegrationFixture,
  cursor: number,
  fields: Readonly<Record<string, string>>,
): Promise<string> {
  const deadline = Date.now() + LIVE_TURN_TIMEOUT_MS;
  do {
    const lines = fixture.executionLogs.slice(cursor);
    for (const [index, line] of lines.entries()) {
      if (!line.includes('Ignoring an OpenCode event without an operation identity')) continue;
      let record = line;
      if (line.trimEnd().endsWith('{')) {
        const end = lines.findIndex((entry, offset) => offset > index && entry.trimEnd().endsWith('}'));
        if (end === -1) continue;
        record = lines.slice(index, end + 1).join('\n');
      }
      if (Object.entries(fields).every(([name, value]) => {
        const quoted = JSON.stringify(value);
        return record.includes(`"${name}":${quoted}`) || record.includes(`${name}: ${quoted}`);
      })) return record;
    }
    await Bun.sleep(15);
  } while (Date.now() < deadline);
  throw new Error(`OpenCode did not warn about the unowned provider part: ${JSON.stringify(fields)}`);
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

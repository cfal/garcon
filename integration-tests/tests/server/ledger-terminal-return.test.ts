import { expect, test } from 'bun:test';
import { Database } from 'bun:sqlite';
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { parseAgentTurnReceipt } from '../../../contract/agent-turn-receipt.js';
import { parseAgentChildOutcome, type AgentChildOutcomeNoticeDetail } from '../../../contract/garcon-agent-result.js';
import { garconCommandResultContent } from '../../../contract/garcon-command-results.js';
import type { AgentRunFinishedMessage, ChatMessagesMessage } from '../../../contract/ws-events.js';
import { decodeStoredLedgerRow } from '../../../legacy/server/controller/ledger/codec.js';
import { ledgerRowsToTranscriptMessages } from '../../../legacy/server/controller/ledger/presentation.js';
import { executionBackend } from '../../support/execution-backend.js';
import { waitForExecutorReconnect } from '../../support/executor-link.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { childOutcomes, readPublicationLedger } from '../../support/ledger-publication-witness.js';
import { rejectionOf } from '../../support/promise-assertions.js';

// This stock-process test does not force the interval between registration of a
// committed run end and lifecycle retirement. Row and run-end fan-out have no
// external await; the metadata await replaces the view. The reported working
// directory await holds the chat key and depends on the session being retired.
// A provider hold precedes run end; socket backpressure follows enqueue.
// The serving regressions hold that interval inside the real lifecycle queue.
test('a finished delegated turn keeps its receipt and result through a later ledger fence or idle worker loss', async () => {
  await withIntegrationFixture('ledger-terminal-return', async (fixture) => {
    const { client, dirs, directAgents: { openAiResponses: agent }, fakeProviders: { openAiResponses: model } } = fixture;
    const browsers = [client, await fixture.connectObserver('terminal-return')];
    const parent = fixture.newChatId();
    const ref = 'finished-child';
    const prompt = 'Delegate a synthetic task.';
    const childPrompt = 'Finish this synthetic child task.';
    const answer = 'Synthetic child answer.';
    const queuedPrompt = 'Run the identified queued follow-up.';
    const initial = model.holdNext({ lastUserText: prompt });
    const child = model.holdNext({ lastUserText: childPrompt });
    const acknowledgment = model.holdNext({ lastUserTextIncludes: 'status="accepted"' });
    const result = model.holdNext({ lastUserTextIncludes: 'status="completed"' });
    const queued = model.holdNext({ lastUserText: queuedPrompt });
    const wait = { timeoutMs: 15_000 };
    try {
      await client.startDirectChat({ chatId: parent, agent, projectPath: fixture.executionDirs.project, content: prompt });
      await initial.received;
      expect(initial.releaseText(`<garcon-start-agent ref="${ref}" agent="${agent.agentId}" provider="${agent.provider.providerId}" model="${agent.provider.model}">${childPrompt}</garcon-start-agent>`)).toBe(true);
      const admission = await client.waitForEvent((event): event is ChatMessagesMessage =>
        event.type === 'chat-messages' && event.chatId === parent
        && childOutcomes(event).some(detail => detail.ref === ref && detail.status === 'accepted'),
      'delegated child admitted', wait);
      const admitted = childOutcomes(admission).find(detail => detail.ref === ref && detail.status === 'accepted');
      if (admitted?.status !== 'accepted') throw new Error('Missing child identity');
      const chatId = admitted.chatId;
      await child.received;
      expect((await acknowledgment.received).lastUserText).toBe(garconCommandResultContent(admitted));
      expect(acknowledgment.releaseText('Synthetic admission acknowledged.')).toBe(true);
      await client.waitForEventCount((event): event is AgentRunFinishedMessage =>
        event.type === 'agent-run-finished' && event.chatId === parent,
      2, 'parent delegation and acknowledgment finished', wait);

      const parentLedger = readPublicationLedger(dirs.workspace, parent);
      const childLedger = readPublicationLedger(dirs.workspace, chatId);
      expect(admitted.requestViewId).toBe(parentLedger.viewId);
      for (const browser of browsers) {
        await browser.subscribe(parent, parentLedger.viewId, parentLedger.lastOrdinal);
        await browser.subscribe(chatId, childLedger.viewId, childLedger.lastOrdinal);
      }
      const entry = await client.enqueueNew(chatId, queuedPrompt);
      expect(entry.control.queue.entries).toMatchObject([{ id: entry.entryId, content: queuedPrompt }]);
      const cursors = browsers.map(browser => browser.markEvents());
      const isResult = (event: ChatMessagesMessage) => event.chatId === parent && childOutcomes(event).some(detail =>
        detail.ref === ref && detail.requestViewId === admitted.requestViewId && detail.requestOrdinal === admitted.requestOrdinal
        && detail.status === 'completed' && detail.chatId === chatId);
      const terminals = Promise.all(browsers.map((browser, i) =>
        browser.waitForTurnTerminal(chatId, undefined, { ...wait, afterIndex: cursors[i] })));
      const outcomes = Promise.all(browsers.map((browser, i) =>
        browser.waitForEvent((event): event is ChatMessagesMessage => event.type === 'chat-messages' && isResult(event),
          'linked child completion', { ...wait, afterIndex: cursors[i] })));
      expect(child.releaseText(answer)).toBe(true);
      const [[terminal]] = await Promise.all([terminals, outcomes]);
      expect(terminal).toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
      if (!terminal.turnId || !terminal.clientRequestId) throw new Error('Child terminal is missing receipt identity');
      const receiptPath = `/api/v1/chats/turn-receipt?${new URLSearchParams({ chatId, turnId: terminal.turnId })}`;
      const receipt = parseAgentTurnReceipt(await client.get(receiptPath));
      expect(receipt).toMatchObject({ chatId, turnId: terminal.turnId, clientRequestId: terminal.clientRequestId,
        state: 'completed', output: { availability: 'available', text: answer } });
      const end = readPublicationLedger(dirs.workspace, chatId).rows
        .filter(row => row.ordinal > childLedger.lastOrdinal).map(decodeStoredLedgerRow)
        .find(row => row.kind === 'run-ended');
      expect(end).toMatchObject({ kind: 'run-ended', outcome: 'finished' });
      if (!end) throw new Error('Missing committed child run end');

      const parentRows = readPublicationLedger(dirs.workspace, parent).rows
        .filter(row => row.ordinal > parentLedger.lastOrdinal)
        .map(decodeStoredLedgerRow);
      const durableResults = ledgerRowsToTranscriptMessages(parentRows)
        .flatMap(entry => {
          const detail = entry.message.type === 'transcript-notice' && parseAgentChildOutcome(entry.message.detail);
          return detail && detail.ref === ref && detail.status !== 'accepted' ? [{ detail, entry }] : [];
        });
      expect(durableResults).toHaveLength(1);
      const [{ detail: completion, entry: renderedCompletion }] = durableResults;
      if (receipt.state !== 'completed' || completion?.status !== 'completed') throw new Error('Missing durable child result');
      expect(completion).toEqual({ ...admitted, status: 'completed', output: receipt.output });
      expect((await result.received).lastUserText).toBe(garconCommandResultContent(completion));
      const parentCursor = client.markEvents();
      expect(result.releaseText('Synthetic completion acknowledged.')).toBe(true);
      expect((await queued.received).lastUserText).toBe(queuedPrompt);
      const queueInputs = await Promise.all(browsers.map((browser, i) =>
        browser.waitForCommittedUserInput(chatId, queuedPrompt, { ...wait, afterIndex: cursors[i] })));
      const successorCursor = client.markEvents();
      expect(queued.releaseText('Synthetic queued answer.')).toBe(true);
      const successor = await client.waitForTurnTerminal(chatId, undefined, { ...wait, afterIndex: successorCursor });
      expect(successor).toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
      expect(successor.turnId).not.toBe(terminal.turnId);
      await client.waitForTurnTerminal(parent, undefined, { ...wait, afterIndex: parentCursor });
      expect((await client.getExecutionControl(chatId)).queue).toMatchObject({ entries: [], pause: null });

      // Settle the successor first so the trigger affects an idle producer, not
      // a legitimately interruptible follow-up. Neither trigger holds retirement.
      const prefix = readPublicationLedger(dirs.workspace, chatId);
      if (executionBackend() === 'in-process') {
        const db = new Database(join(dirs.workspace, 'transcript-ledgers', chatId, 'ledger.sqlite'), { readwrite: true });
        try {
          db.exec(`CREATE TRIGGER fail_late_notice BEFORE INSERT ON transcript_rows
            WHEN NEW.kind = 'notice' AND NEW.client_message_id = 'fenced-late-notice'
            BEGIN SELECT RAISE(ABORT, 'synthetic later transcript write failure'); END`);
          expect(await rejectionOf(client.post('/api/v1/chats/rows', {
            chatId, transcriptViewId: childLedger.viewId, clientMessageId: 'fenced-late-notice',
            clientRequestId: 'fenced-late-notice', content: 'Synthetic fenced notice',
            presentation: { style: 'notice' }, format: 'plain', disclosure: 'expanded',
          }))).toMatchObject({ body: { errorCode: 'TRANSCRIPT_UNAVAILABLE' } });
        } finally {
          db.exec('DROP TRIGGER IF EXISTS fail_late_notice');
          db.close();
        }
      } else {
        const cursor = client.markEvents();
        await fixture.crashAndRestartExecutorWorker();
        await waitForExecutorReconnect(fixture, cursor);
      }

      expect(readPublicationLedger(dirs.workspace, chatId)).toEqual(prefix);
      expect(parseAgentTurnReceipt(await client.get(receiptPath))).toEqual(receipt);
      expect((await client.reconnectState([chatId])).processing).toEqual({ outcome: 'snapshot', chats: [] });
      const span = {
        chatId, transcriptViewId: childLedger.viewId, turnId: receipt.turnId,
        firstOrdinal: end.ordinal, lastOrdinal: end.ordinal, messages: ledgerRowsToTranscriptMessages([end]),
      };
      for (const [i, browser] of browsers.entries()) {
        await browser.ping();
        const events = browser.eventsSince(cursors[i]);
        const socket = `socket ${i + 1}`;
        const matching = events.filter(event => (event.type === 'agent-run-finished' || event.type === 'agent-run-failed')
          && event.chatId === chatId && event.turnId === receipt.turnId);
        expect(matching).toHaveLength(1);
        expect(matching[0]).toMatchObject({ type: 'agent-run-finished', chatId, turnId: receipt.turnId,
          clientRequestId: receipt.clientRequestId, outcome: 'finished' });
        const ends = events.filter((event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
          && event.firstOrdinal <= end.ordinal && event.lastOrdinal >= end.ordinal);
        expect(ends).toHaveLength(1);
        const [terminalSpan] = ends;
        assertTerminalSpan(terminalSpan, span, socket);
        const linked = events.flatMap((event, index) => event.type === 'chat-messages' && event.chatId === parent
          ? event.messages.flatMap(entry => {
            const detail = entry.message.type === 'transcript-notice' && parseAgentChildOutcome(entry.message.detail);
            return detail && detail.ref === ref && detail.status !== 'accepted'
              ? [{ index, viewId: event.transcriptViewId, detail, entry }] : [];
          })
          : []);
        expect(linked).toHaveLength(1);
        const [result] = linked;
        expect(result.viewId).toBe(parentLedger.viewId);
        assertLinkedResult(result.detail, completion, socket);
        expect(result.entry).toEqual(renderedCompletion);
        const terminalIndex = events.indexOf(matching[0]);
        expect(terminalIndex).toBeGreaterThan(events.indexOf(terminalSpan));
        expect(result.index).toBeGreaterThan(terminalIndex);
        expect(events.indexOf(queueInputs[i])).toBeGreaterThan(terminalIndex);

        if (i === 1) {
          if (result.detail.status !== 'completed' || result.detail.output.availability !== 'available') {
            throw new Error('Socket 2 did not receive completed output for the negative control');
          }
          const corrupt = { ...result.detail, output: { ...result.detail.output, text: 'Synthetic corrupt socket result.' } };
          expect(() => assertLinkedResult(corrupt, completion, socket)).toThrow('socket 2: linked result differs from SQLite');
          expect(() => assertTerminalSpan({ ...terminalSpan, turnId: successor.turnId }, span, socket))
            .toThrow('socket 2: terminal span differs from SQLite and the receipt');
          expect(() => assertTerminalSpan({ ...terminalSpan, messages: [renderedCompletion] }, span, socket))
            .toThrow('socket 2: terminal span differs from SQLite and the receipt');
        }
      }
    } finally {
      for (const held of [initial, child, acknowledgment, result, queued]) held.releaseEcho();
    }
  });
}, 90_000);

type RenderedSpan = Pick<ChatMessagesMessage, 'chatId' | 'transcriptViewId' | 'turnId' | 'firstOrdinal' | 'lastOrdinal' | 'messages'>;

function assertTerminalSpan({ chatId, transcriptViewId, turnId, firstOrdinal, lastOrdinal, messages }: RenderedSpan,
  expected: RenderedSpan, socket: string) {
  assert.deepEqual({ chatId, transcriptViewId, turnId, firstOrdinal, lastOrdinal, messages },
    expected, `${socket}: terminal span differs from SQLite and the receipt`);
}

function assertLinkedResult(received: AgentChildOutcomeNoticeDetail, expected: AgentChildOutcomeNoticeDetail, socket: string) {
  assert.deepEqual(received, expected, `${socket}: linked result differs from SQLite`);
}

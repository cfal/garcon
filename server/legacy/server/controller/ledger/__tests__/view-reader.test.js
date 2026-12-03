import { describe, expect, it, mock, spyOn } from 'bun:test';
import { EventLoopSteps } from '@garcon/server-agent-common/shared/event-loop';
import { Database } from 'bun:sqlite';
import { existsSync } from 'node:fs';
import { mkdtemp, rm } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { AssistantMessage, BashToolUseMessage, UserMessage } from '../../../../../../common/chat-types.ts';
import { parseTranscriptAnchorResponse } from '../../../../../../common/transcript-anchor-page.ts';
import { TranscriptHistoryUnavailableError } from '../../chats/errors.ts';
import { TranscriptRenderingWorker } from '../../chats/transcript-rendering/client.ts';
import { transcriptViewId } from '../contracts.ts';
import { LedgerFencedError, safeFenceDiagnostic, StaleTranscriptViewError } from '../errors.ts';
import { TranscriptLedgerService } from '../service.ts';
import { TranscriptLedgerStore } from '../store.ts';
import { TranscriptViewReader } from '../view-reader.ts';
import { decodeStoredLedgerRow } from '../codec.ts';
import { ledgerRowsToMessages } from '../presentation.ts';

const TS = '2026-08-12T00:00:00.000Z';

describe('TranscriptViewReader', () => {
  it('does not recreate a chat deleted while adoption was awaited', async () => {
    await withReader(async ({ ledger, root }) => {
      const reader = new TranscriptViewReader(ledger, { ensure: async () => {
        const view = ledger.currentView('chat-1');
        ledger.deleteChat('chat-1');
        return view;
      } });
      const head = spyOn(ledger, 'highWatermark');
      try {
        await expect(reader.anchorPage({ chatId: 'chat-1', direction: 'backward', anchorsRemaining: 1 }))
          .rejects.toThrow('no current view');
        expect(head).not.toHaveBeenCalled();
        expect(existsSync(path.join(root, 'chat-1'))).toBe(false);
      } finally { head.mockRestore(); }
    });
  });

  it.each(['append', 'abort', 'shutdown', 'corrupt-lookahead'])('validates a wide read after yielding: %s', async action => {
    await withReader(async ({ ledger, reader, viewId, root }) => {
      appendPrompt(ledger, viewId, 'synthetic-input');
      const producer = ledger.openProducer('chat-1', 'test');
      producer.sink.publish({ type: 'rows', rows: [
        ...Array.from({ length: 650 }, (_, i) => ({ message: new BashToolUseMessage(TS, `tool-${i}`, 'true'), providerMeta: { private: 'withheld' } })),
        { message: new AssistantMessage(TS, 'answer') },
      ] });
      const held = Promise.withResolvers();
      const entered = Promise.withResolvers();
      const pause = spyOn(EventLoopSteps.prototype, 'next').mockImplementationOnce(() => {
        entered.resolve();
        return held.promise;
      });
      const abort = new AbortController();
      const request = { chatId: 'chat-1', direction: 'backward', anchorsRemaining: 1 };
      const pending = reader.anchorPage(request, abort.signal);
      try {
        await entered.promise;
        if (action === 'append') producer.sink.publish({ type: 'rows', rows: [{ message: new AssistantMessage(TS, 'live') }] });
        if (action === 'abort') abort.abort(new Error('synthetic abort'));
        if (action === 'shutdown') reader.close();
        if (action === 'corrupt-lookahead') {
          const db = new Database(path.join(root, 'chat-1', 'ledger.sqlite'));
          db.query("UPDATE transcript_rows SET payload_json = 'invalid' WHERE ordinal = 1").run();
          db.close();
        }
        held.resolve();
        if (action === 'abort') await expect(pending).rejects.toBe(abort.signal.reason);
        else if (action === 'shutdown') await expect(pending).rejects.toMatchObject({ code: 'SERVER_SHUTTING_DOWN', status: 503 });
        else if (action === 'corrupt-lookahead') await expect(pending).rejects.toMatchObject({ historyState: { errorCode: 'LEDGER_FENCED' } });
        else {
          const result = await pending;
          expect(result).toMatchObject({ watermarkOrdinal: 652, lastOrdinal: 652, startOrdinal: 2, endOrdinal: 653, pageStatus: 'complete' });
          expect(result.messages).toHaveLength(651);
          expect(JSON.stringify(result)).not.toContain('withheld');
          parseTranscriptAnchorResponse(request, { ...result, historyState: { kind: 'complete' }, chatId: 'chat-1', resendCandidates: [] });
          expect((await reader.anchorPage(request)).lastOrdinal).toBe(653);
        }
        if (action === 'abort' || action === 'shutdown') expect(ledger.currentView('chat-1').viewId).toBe(viewId);
      } finally {
        held.resolve();
        await pending.catch(() => {});
        pause.mockRestore();
      }
    });
  });

  it('rejects a replacement after store completion and before public projection', async () => {
    await withReader(async ({ ledger, reader, viewId }) => {
      const replacement = transcriptViewId('replacement');
      await ledger.stageView('chat-1', [], 1, replacement);
      const original = ledger.anchorPage.bind(ledger);
      const scan = spyOn(ledger, 'anchorPage').mockImplementation(async (...args) => {
        const result = await original(...args);
        ledger.replaceCurrentView('chat-1', viewId, replacement);
        return result;
      });
      try {
        await expect(reader.anchorPage({ chatId: 'chat-1', direction: 'backward', anchorsRemaining: 1 }))
          .rejects.toBeInstanceOf(StaleTranscriptViewError);
        expect(ledger.currentView('chat-1').viewId).toBe(replacement);
      } finally {
        scan.mockRestore();
      }
    });
  });

  it('reads anchor chunks through adoption, the stored view and the public projection', async () => {
    await withReader(async ({ ledger, reader, viewId }) => {
      appendPrompt(ledger, viewId, 'synthetic-input');
      const lease = ledger.openProducer('chat-1', 'test');
      lease.sink.publish({ type: 'session', session: { agentSessionId: 'synthetic-session', nativeSession: null, nativeSeedReceipt: null } });
      lease.sink.publish({ type: 'rows', rows: [{ message: new AssistantMessage(TS, 'Synthetic answer'), providerMeta: { syntheticPrivate: 'withheld' } }] });
      const result = await reader.anchorPage({ chatId: 'chat-1', direction: 'backward', anchorsRemaining: 1 });
      expect(result).toMatchObject({ transcriptViewId: viewId, direction: 'backward',
        watermarkOrdinal: 3, lastOrdinal: 3, startOrdinal: 2, endOrdinal: 4,
        anchorsRemaining: 0, pageStatus: 'complete' });
      expect(result.messages.map(entry => entry.ordinal)).toEqual([3]);
      expect(JSON.stringify(result)).not.toContain('withheld');
    });
  });

  it('validates anchor requests and ahead cursors without fencing the ledger', async () => {
    await withReader(async ({ ledger, reader, viewId }) => {
      appendPrompt(ledger, viewId, 'synthetic-input');
      const request = { chatId: 'chat-1', direction: 'forward', anchorsRemaining: 1, transcriptViewId: viewId };
      await expect(reader.anchorPage({ ...request, anchorsRemaining: 201 })).rejects.toMatchObject({ code: 'VALIDATION_FAILED', status: 400 });
      await expect(reader.anchorPage({ ...request, cursorOrdinal: 2 })).rejects.toMatchObject({ code: 'TRANSCRIPT_CURSOR_AHEAD', status: 409 });
      await expect(reader.anchorPage({ ...request, cursorOrdinal: 0, watermarkOrdinal: 2 })).rejects.toMatchObject({ code: 'TRANSCRIPT_CURSOR_AHEAD', status: 409 });
      await expect(reader.anchorPage({ ...request, cursorOrdinal: 2, watermarkOrdinal: 1 })).rejects.toMatchObject({ code: 'VALIDATION_FAILED', status: 400 });
      appendPrompt(ledger, viewId, 'synthetic-next-input');
      expect((await reader.anchorPage(request)).lastOrdinal).toBe(2);
    });
  });

  it('checks anchor expected view before head or cursor-ahead validation', async () => {
    await withReader(async ({ ledger, reader }) => {
      const read = spyOn(ledger, 'highWatermark');
      try {
        await expect(reader.anchorPage({ chatId: 'chat-1', direction: 'backward', anchorsRemaining: 1,
          transcriptViewId: 'replaced-view', cursorOrdinal: 501, watermarkOrdinal: 500 }))
          .rejects.toBeInstanceOf(StaleTranscriptViewError);
        expect(read).not.toHaveBeenCalled();
      } finally {
        read.mockRestore();
      }
    });
  });

  it('translates an undecodable anchor scan into fenced degraded history', async () => {
    await withReader(async ({ ledger, reader, viewId, root }) => {
      appendPrompt(ledger, viewId, 'synthetic-input');
      const database = new Database(path.join(root, 'chat-1', 'ledger.sqlite'));
      database.query("UPDATE transcript_rows SET payload_json = 'invalid synthetic JSON' WHERE ordinal = 1").run();
      database.close();
      await expect(reader.anchorPage({ chatId: 'chat-1', direction: 'backward', anchorsRemaining: 1 }))
        .rejects.toMatchObject({ historyState: { kind: 'degraded', errorCode: 'LEDGER_FENCED', retryable: false } });
      await expect(reader.page('chat-1', 20)).rejects.toBeInstanceOf(TranscriptHistoryUnavailableError);
    });
  });

  it('rejects excess captures before reading rows and retains admission until the consumer settles', async () => {
    await withReader(async ({ ledger, reader }) => {
      const held = Promise.withResolvers();
      const entered = Promise.withResolvers();
      let consumers = 0;
      const capture = () => reader.withStoredSnapshot('chat-1', async () => {
        if (++consumers === 4) entered.resolve();
        await held.promise;
      });
      const pending = Array.from({ length: 4 }, capture);
      await entered.promise;
      const read = spyOn(ledger, 'highWatermark');
      try {
        await expect(capture()).rejects.toMatchObject({ code: 'TRANSCRIPT_WORK_BUSY', status: 503, retryable: true });
        expect(read).not.toHaveBeenCalled();
      } finally {
        read.mockRestore();
        held.resolve();
        await Promise.all(pending);
      }
      await capture();
    });
  });

  it.each(['abort', 'close'])('stops snapshot capture on %s before entering the consumer', async action => {
    await withReader(async ({ ledger, reader }) => {
      ledger.openProducer('chat-1', 'test').sink.publish({
        type: 'rows', rows: Array.from({ length: 2500 }, () => ({ message: new AssistantMessage(TS, 'synthetic') })),
      });
      const abort = new AbortController();
      const consumer = mock(async () => undefined);
      const pending = reader.withStoredSnapshot('chat-1', consumer, abort.signal);
      setImmediate(() => {
        if (action === 'close') reader.close();
        else abort.abort(new Error('cancel capture'));
      });
      await expect(pending).rejects.toThrow(action === 'close' ? 'Server is shutting down' : 'cancel capture');
      expect(consumer).not.toHaveBeenCalled();
      if (action === 'close') await expect(reader.withStoredSnapshot('chat-1', consumer)).rejects.toMatchObject({ code: 'SERVER_SHUTTING_DOWN' });
      else await reader.withStoredSnapshot('chat-1', consumer);
    });
  });

  it('[TLV5-PAGE.08-SERVER-UNIT-01] presents exactly one bounded raw page with its raw continuation', async () => {
    const pageCalls = [];
    const rawRows = Array.from({ length: 50 }, (_, index) => {
      const ordinal = 451 + index;
      if (ordinal === 475) {
        return {
          viewId: transcriptViewId('view-1'),
          ordinal,
          kind: 'provider-row',
          at: TS,
          providerMeta: null,
          message: new AssistantMessage(TS, 'only visible row'),
        };
      }
      return {
        viewId: transcriptViewId('view-1'),
        ordinal,
        kind: 'session',
        at: TS,
        providerMeta: null,
        detail: {
          agentSessionId: `session-${ordinal}`,
          nativeSession: null,
          nativeSeedReceipt: null,
        },
      };
    });
    const reader = new TranscriptViewReader({
      highWatermark: () => ({ viewId: transcriptViewId('view-1'), ordinal: 500 }),
      page(chatId, viewId, limit, beforeOrdinal) {
        pageCalls.push({ chatId, viewId, limit, beforeOrdinal });
        if (pageCalls.length > 1) throw new Error('One HTTP page must perform one raw scan');
        return { viewId, rows: rawRows, nextBefore: 451 };
      },
    }, {
      ensure: async () => ({
        viewId: transcriptViewId('view-1'),
        status: 'current',
        createdAt: TS,
        contentStartOrdinal: 1,
      }),
    });

    await expect(reader.page('chat-1', 50, 999, 'view-1')).resolves.toEqual({
      transcriptViewId: 'view-1',
      messages: [{
        ordinal: 475,
        message: new AssistantMessage(TS, 'only visible row'),
      }],
      lastOrdinal: 500,
      pageOldestOrdinal: 475,
      pageNewestOrdinal: 500,
      nextBeforeOrdinal: 451,
      hasMore: true,
    });
    expect(pageCalls).toEqual([{
      chatId: 'chat-1',
      viewId: 'view-1',
      limit: 50,
      beforeOrdinal: 501,
    }]);
  });

  it('[TLV5-PAGE.09-SERVER-UNIT-01] advances an all-hidden raw page without scanning for a visible row', async () => {
    const pageCalls = [];
    const reader = new TranscriptViewReader({
      highWatermark: () => ({ viewId: transcriptViewId('view-1'), ordinal: 250 }),
      page(chatId, viewId, limit, beforeOrdinal) {
        pageCalls.push({ chatId, viewId, limit, beforeOrdinal });
        if (pageCalls.length > 1) throw new Error('Hidden rows must not trigger another server scan');
        return {
          viewId,
          rows: Array.from({ length: 50 }, (_, index) => ({
            viewId,
            ordinal: 201 + index,
            kind: 'session',
            at: TS,
            providerMeta: null,
            detail: {
              agentSessionId: `session-${201 + index}`,
              nativeSession: null,
              nativeSeedReceipt: null,
            },
          })),
          nextBefore: 201,
        };
      },
    }, {
      ensure: async () => ({
        viewId: transcriptViewId('view-1'),
        status: 'current',
        createdAt: TS,
        contentStartOrdinal: 1,
      }),
    });

    await expect(reader.page('chat-1', 50, 251, 'view-1')).resolves.toEqual({
      transcriptViewId: 'view-1',
      messages: [],
      lastOrdinal: 250,
      pageOldestOrdinal: 0,
      pageNewestOrdinal: 250,
      nextBeforeOrdinal: 201,
      hasMore: true,
    });
    expect(pageCalls).toHaveLength(1);
  });

  it('[TLV5-PAGE.08-SERVER-UNIT-02] queries the empty raw interval at ordinal one exactly once', async () => {
    const pageCalls = [];
    const reader = new TranscriptViewReader({
      highWatermark: () => ({ viewId: transcriptViewId('view-1'), ordinal: 250 }),
      page(chatId, viewId, limit, beforeOrdinal) {
        pageCalls.push({ chatId, viewId, limit, beforeOrdinal });
        return { viewId, rows: [], nextBefore: null };
      },
    }, {
      ensure: async () => ({
        viewId: transcriptViewId('view-1'),
        status: 'current',
        createdAt: TS,
        contentStartOrdinal: 1,
      }),
    });

    await expect(reader.page('chat-1', 50, 1, 'view-1')).resolves.toEqual({
      transcriptViewId: 'view-1',
      messages: [],
      lastOrdinal: 250,
      pageOldestOrdinal: 0,
      pageNewestOrdinal: 0,
      nextBeforeOrdinal: null,
      hasMore: false,
    });
    expect(pageCalls).toEqual([{
      chatId: 'chat-1',
      viewId: 'view-1',
      limit: 50,
      beforeOrdinal: 1,
    }]);
  });

  it('[TLV5-L01.01-CORE-UNIT-01] pages visible messages by durable ordinal across hidden lifecycle rows', async () => {
    await withReader(async ({ ledger, reader, viewId }) => {
      const lease = ledger.openProducer('chat-1', 'test');
      ledger.appendInputAndCompose({
        chatId: 'chat-1',
        viewId,
        message: new UserMessage(TS, 'one'),
        attachments: [],
        clientMessageId: 'message-1',
        steer: false,
      });
      lease.sink.publish({
        type: 'session',
        session: { agentSessionId: 'session-1', nativeSession: null, nativeSeedReceipt: null },
      });
      lease.sink.publish({ type: 'rows', rows: [{ message: new AssistantMessage(TS, 'two') }] });
      ledger.beginRun('chat-1', 'run-1');
      lease.sink.publish({ type: 'run-ended', runId: 'run-1', outcome: 'finished' });

      const newest = await reader.page('chat-1', 1);
      expect(newest).toMatchObject({
        transcriptViewId: 'view-1',
        lastOrdinal: 4,
        pageOldestOrdinal: 0,
        pageNewestOrdinal: 4,
        nextBeforeOrdinal: 4,
        hasMore: true,
      });
      expect(newest.messages).toEqual([]);

      const assistantPage = await reader.page('chat-1', 1, newest.nextBeforeOrdinal);
      expect(assistantPage.messages.map((entry) => [entry.ordinal, entry.message.content]))
        .toEqual([[3, 'two']]);
      expect(assistantPage.nextBeforeOrdinal).toBe(3);

      const sessionPage = await reader.page('chat-1', 1, assistantPage.nextBeforeOrdinal);
      expect(sessionPage.messages).toEqual([]);
      expect(sessionPage.nextBeforeOrdinal).toBe(2);

      const oldest = await reader.page('chat-1', 1, sessionPage.nextBeforeOrdinal);
      expect(oldest.messages.map((entry) => [entry.ordinal, entry.message.content]))
        .toEqual([[1, 'one']]);
      expect(oldest.hasMore).toBe(false);
    });
  });

  it('rejects a stale expected view before reading its watermark or rows', async () => {
    const currentView = {
      viewId: transcriptViewId('view-2'),
      status: 'current',
      createdAt: TS,
      contentStartOrdinal: 1,
    };
    const ledger = {
      highWatermark() {
        throw new Error('stale pages must not read a watermark');
      },
      page() {
        throw new Error('stale pages must not scan rows');
      },
    };
    const reader = new TranscriptViewReader(ledger, {
      ensure: async () => currentView,
    });

    await expect(reader.page('chat-1', 20, 10, 'view-1'))
      .rejects.toBeInstanceOf(StaleTranscriptViewError);
  });

  it('[TLV5-REPLAY.04-CORE-UNIT-01] replays the complete committed ordinal range even when no row renders', async () => {
    await withReader(async ({ ledger, reader, viewId }) => {
      const lease = ledger.openProducer('chat-1', 'test');
      lease.sink.publish({
        type: 'session',
        session: { agentSessionId: 'session-1', nativeSession: null, nativeSeedReceipt: null },
      });

      await expect(reader.replay('chat-1', viewId, 0)).resolves.toEqual({
        transcriptViewId: 'view-1',
        firstOrdinal: 1,
        lastOrdinal: 1,
        messages: [],
        nextAfterOrdinal: 1,
        throughOrdinal: 1,
        hasMore: false,
      });
    });
  });

  it('rejects a client-supplied replay watermark beyond the committed view', async () => {
    await withReader(async ({ ledger, reader, viewId }) => {
      ledger.appendInputAndCompose({
        chatId: 'chat-1',
        viewId,
        message: new UserMessage(TS, 'one'),
        attachments: [],
        clientMessageId: 'message-1',
        steer: false,
      });

      await expect(reader.replay('chat-1', viewId, 0, 2))
        .rejects.toThrow('watermark');
      await expect(reader.replay('chat-1', viewId, 0, 1)).resolves.toMatchObject({
        transcriptViewId: viewId,
        nextAfterOrdinal: 1,
        throughOrdinal: 1,
        hasMore: false,
      });
    });
  });

  it('[TLV5-L08.02-CORE-UNIT-01] rejects a fixed-watermark continuation after the transcript view is replaced', async () => {
    await withReader(async ({ ledger, reader, viewId }) => {
      const producer = ledger.openProducer('chat-1', 'test');
      producer.sink.publish({
        type: 'rows',
        rows: Array.from({ length: 300 }, (_, index) => ({
          message: new AssistantMessage(TS, `old-${index + 1}`),
        })),
      });
      const first = await reader.replay('chat-1', viewId, 0);
      expect(first).toMatchObject({
        transcriptViewId: viewId,
        nextAfterOrdinal: 200,
        throughOrdinal: 300,
        hasMore: true,
      });

      const replacementViewId = transcriptViewId('view-2');
      ledger.closeProducer('chat-1');
      await ledger.stageView('chat-1', [{
        kind: 'provider-row',
        at: TS,
        message: new AssistantMessage(TS, 'replacement'),
      }], 1, replacementViewId);
      ledger.replaceCurrentView('chat-1', viewId, replacementViewId);

      await expect(reader.replay(
        'chat-1',
        viewId,
        first.nextAfterOrdinal,
        first.throughOrdinal,
      )).rejects.toBeInstanceOf(StaleTranscriptViewError);
      await expect(reader.replay('chat-1', replacementViewId, 0)).resolves.toMatchObject({
        transcriptViewId: replacementViewId,
        messages: [expect.objectContaining({
          ordinal: 1,
          message: expect.objectContaining({ content: 'replacement' }),
        })],
        nextAfterOrdinal: 1,
        throughOrdinal: 1,
        hasMore: false,
      });
    });
  });

  it('captures stored rows that render as a self-contained view snapshot', async () => {
    await withReader(async ({ ledger, reader, viewId }) => {
      ledger.appendInputAndCompose({
        chatId: 'chat-1',
        viewId,
        message: new UserMessage(TS, 'prompt'),
        attachments: [],
        clientMessageId: 'message-1',
        steer: false,
      });
      const producer = ledger.openProducer('chat-1', 'test');
      producer.sink.publish({
        type: 'session',
        session: { agentSessionId: 'session-1', nativeSession: null, nativeSeedReceipt: null },
      });
      producer.sink.publish({
        type: 'rows',
        rows: [{ message: new AssistantMessage(TS, 'answer') }],
      });

      ledger.advanceContentStart('chat-1', viewId, 3);
      const snapshot = await reader.withStoredSnapshot('chat-1', captured);

      expect(snapshot).toMatchObject({
        transcriptViewId: viewId,
        lastOrdinal: 3,
        contentStartOrdinal: 3,
      });
      expect(ledgerRowsToMessages(snapshot.rows.map(decodeStoredLedgerRow)).map((message) => message.content))
        .toEqual(['prompt', 'answer']);
    });
  });

  it('captures raw export rows at the same pinned view watermark', async () => {
    await withReader(async ({ ledger, reader, viewId }) => {
      ledger.appendInputAndCompose({
        chatId: 'chat-1',
        viewId,
        message: new UserMessage(TS, 'prompt'),
        attachments: [],
        clientMessageId: 'message-1',
        steer: false,
      });
      const producer = ledger.openProducer('chat-1', 'test');
      producer.sink.publish({
        type: 'session',
        session: { agentSessionId: 'session-1', nativeSession: null, nativeSeedReceipt: null },
      });
      ledger.beginRun('chat-1', 'run-1');
      producer.sink.publish({ type: 'run-ended', runId: 'run-1', outcome: 'finished' });

      const snapshot = await reader.withStoredSnapshot('chat-1', captured);

      expect(snapshot).toMatchObject({
        transcriptViewId: viewId,
        lastOrdinal: 3,
      });
      expect(snapshot.rows.map((row) => [row.ordinal, row.kind])).toEqual([
        [1, 'user-input'],
        [2, 'session'],
        [3, 'run-ended'],
      ]);
    });
  });

  it('rejects a rendering snapshot when adoption races a view replacement', async () => {
    await withReader(async ({ ledger, viewId }) => {
      ledger.appendInputAndCompose({
        chatId: 'chat-1',
        viewId,
        message: new UserMessage(TS, 'old view'),
        attachments: [],
        clientMessageId: 'message-1',
        steer: false,
      });
      const replacementViewId = transcriptViewId('view-2');
      const reader = new TranscriptViewReader(ledger, {
        ensure: async () => {
          const observedView = ledger.currentView('chat-1');
          await ledger.stageView('chat-1', [{
            kind: 'provider-row',
            at: TS,
            message: new AssistantMessage(TS, 'replacement view'),
          }], 1, replacementViewId);
          ledger.replaceCurrentView('chat-1', viewId, replacementViewId);
          return observedView;
        },
      });

      await expect(reader.withStoredSnapshot('chat-1', captured)).rejects.toMatchObject({
        code: 'SOURCE_REVISION_CHANGED',
        status: 409,
        retryable: true,
      });
    });
  });

  it('fences a chat whose stored rows fail to decode on a rendering Worker', async () => {
    await withReader(async ({ ledger, reader, viewId, root }) => {
      appendPrompt(ledger, viewId, 'message-1');
      const database = new Database(path.join(root, 'chat-1', 'ledger.sqlite'));
      database.query("UPDATE transcript_rows SET payload_json = 'not json' WHERE ordinal = 1").run();
      database.close();
      const rendering = new TranscriptRenderingWorker();

      try {
        await expect(reader.withStoredSnapshot('chat-1', (snapshot) => rendering.renderTranscriptExport({
          chat: { id: 'chat-1', title: 'Synthetic chat', agentId: 'codex', model: 'gpt-test' },
          transcriptViewId: snapshot.transcriptViewId,
          lastOrdinal: snapshot.lastOrdinal,
          generatedAt: TS,
          format: 'markdown',
          exclusions: [],
          rows: snapshot.rows,
        }))).rejects.toMatchObject({
          code: 'TRANSCRIPT_UNAVAILABLE',
          historyState: { kind: 'degraded', errorCode: 'LEDGER_FENCED', retryable: false },
        });
      } finally {
        rendering.close();
      }
      expect(() => appendPrompt(ledger, viewId, 'message-2')).toThrow(LedgerFencedError);
    });
  });

  it('leaves a chat unfenced when its view was replaced before its rows failed to decode', async () => {
    await withReader(async ({ ledger, reader, viewId }) => {
      appendPrompt(ledger, viewId, 'message-1');
      const replacementViewId = transcriptViewId('view-2');

      await expect(reader.withStoredSnapshot('chat-1', async () => {
        await ledger.stageView('chat-1', [{
          kind: 'provider-row',
          at: TS,
          message: new AssistantMessage(TS, 'replacement view'),
        }], 1, replacementViewId);
        ledger.replaceCurrentView('chat-1', viewId, replacementViewId);
        throw Object.assign(new Error('Stored transcript row is invalid'), { code: 'UNDECODABLE_LEDGER_ROW' });
      })).rejects.toBeInstanceOf(StaleTranscriptViewError);
      expect(ledger.currentRows('chat-1').map((row) => row.message?.content)).toEqual(['replacement view']);
    });
  });

  it('[TLV5-L11.01-VIEW-READER-UNIT-01] presents every fenced ledger read as non-retryable degraded history', async () => {
    await withReader(async ({ ledger }) => {
      const sentinel = '/sentinel-root/chat-sentinel/ledger.sqlite';
      const underlying = Object.assign(new Error(`unable to open ${sentinel}`), {
        name: 'SQLiteError',
        code: 'SQLITE_CORRUPT',
      });
      const fenced = new LedgerFencedError('chat-1', { cause: underlying });
      const reader = new TranscriptViewReader(ledger, {
        ensure: async () => {
          throw fenced;
        },
      });
      for (const read of [
        () => reader.page('chat-1', 20),
        () => reader.replay('chat-1', transcriptViewId('view-1'), 0),
        () => reader.withStoredSnapshot('chat-1', captured),
      ]) {
        let failure;
        try {
          await read();
        } catch (error) {
          failure = error;
        }

        expect(failure).toBeInstanceOf(TranscriptHistoryUnavailableError);
        expect(failure).toMatchObject({
          name: 'DomainError',
          code: 'TRANSCRIPT_UNAVAILABLE',
          historyState: {
            kind: 'degraded',
            errorCode: 'LEDGER_FENCED',
            retryable: false,
          },
        });
        expect(failure.cause).toBe(fenced);
        expect(safeFenceDiagnostic(failure.cause)).toEqual({
          causeName: 'SQLiteError',
          causeCode: 'SQLITE_CORRUPT',
        });
        expect(JSON.stringify(safeFenceDiagnostic(failure.cause))).not.toContain(sentinel);
      }
    });
  });

  it('replaces unsafe fence cause identifiers with a fixed fallback', () => {
    const sentinel = '/sentinel-root/chat-sentinel/ledger.sqlite';
    const unsafe = Object.assign(new Error(sentinel), {
      name: `Error ${sentinel}`,
      code: `SQLITE_CANTOPEN ${sentinel}`,
    });

    expect(safeFenceDiagnostic(new LedgerFencedError('chat-1', { cause: unsafe }))).toEqual({
      causeName: 'UNKNOWN',
      causeCode: 'UNKNOWN',
    });
    expect(safeFenceDiagnostic(new LedgerFencedError('chat-1'))).toEqual({
      causeName: 'UNKNOWN',
      causeCode: 'UNKNOWN',
    });
    expect(safeFenceDiagnostic(undefined)).toEqual({
      causeName: 'UNKNOWN',
      causeCode: 'UNKNOWN',
    });
  });
});

async function withReader(run) {
  const root = await mkdtemp(path.join(os.tmpdir(), 'garcon-ledger-view-'));
  const viewId = transcriptViewId('view-1');
  const store = new TranscriptLedgerStore(root, { createViewId: () => viewId, now: () => TS });
  const ledger = new TranscriptLedgerService(store, { now: () => TS });
  ledger.initializeChat('chat-1');
  const reader = new TranscriptViewReader(ledger, {
    ensure: async () => ledger.currentView('chat-1'),
  });
  try {
    await run({ ledger, reader, viewId, root });
  } finally {
    ledger.close();
    await rm(root, { recursive: true, force: true });
  }
}

async function captured(snapshot) {
  return snapshot;
}

function appendPrompt(ledger, viewId, clientMessageId) {
  ledger.appendInputAndCompose({
    chatId: 'chat-1',
    viewId,
    message: new UserMessage(TS, 'prompt'),
    attachments: [],
    clientMessageId,
    steer: false,
  });
}

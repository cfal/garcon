import { describe, expect, it, mock, spyOn } from 'bun:test';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { AssistantMessage, UserMessage } from '../../../../../../common/chat-types.ts';
import { garconCommandResultContent, agentCommandOutcomeContent } from '../../../../../../common/garcon-command-results.ts';
import { TranscriptLedgerStore } from '../store.ts';
import { TranscriptLedgerService } from '../service.ts';
import { importedDrafts, frozenDrafts } from '../imported-drafts.ts';
import { ledgerRowsToTranscriptMessages } from '../presentation.ts';

const CHAT = '1000000000000000';
const AT = '2030-01-01T00:00:00.000Z';
const LATER = '2030-01-01T01:00:00.000Z';
const START = '<garcon-start-agent ref="task" async="true" agent="codex" model="example">Inspect.</garcon-start-agent>';
const SCHEDULE = '<garcon-schedule every="5m" />';
const RESUME = '<garcon-resume-agent ref="followup" chat-id="2000000000000000">Continue.</garcon-resume-agent>';
const STOP = '<garcon-stop-agent chat-id="2000000000000000" remove="true" />';

async function withLedger(run, options = {}) {
  const root = await mkdtemp(join(tmpdir(), 'garcon-command-evidence-'));
  const store = new TranscriptLedgerStore(root);
  const ledger = new TranscriptLedgerService(store, options);
  try { await run({ ledger, store }); }
  finally { ledger.close(); await rm(root, { recursive: true, force: true }); }
}

describe('agent command durable evidence', () => {
  it.each(['', 'model="example"', 'provider="example" model="example"'])
  ('preserves omitted start selections through commit and native import: %s', async (attributes) => {
    const request = mock();
    const content = `<garcon-start-agent ref="inherited" ${attributes}>Synthetic child task.</garcon-start-agent>`;
    await withLedger(async ({ ledger, store }) => {
      const view = ledger.initializeChat(CHAT);
      const lease = ledger.openProducer(CHAT, 'test');
      request.mockImplementation((source, command) => {
        const [row] = ledger.currentRows(CHAT);
        expect(source.requestOrdinal).toBe(row.ordinal);
        expect(row.detail.command).toEqual(command);
        expect(command.agentId).toBeNull();
        expect(command.model).toBe(attributes ? 'example' : null);
      });
      lease.sink.publish({ type: 'rows', rows: [{ message: new AssistantMessage(AT, content) }] });
      expect(request).toHaveBeenCalledTimes(1);
      const committed = ledger.currentRows(CHAT)[0].detail;
      request.mockClear();
      const drafts = await importedDrafts([{ message: new AssistantMessage(AT, content), providerMeta: null }], () => AT);
      const staged = await ledger.stageView(CHAT, drafts, 1);
      ledger.replaceCurrentView(CHAT, view.viewId, staged.viewId);
      store.closeChat(CHAT);
      expect(ledger.currentRows(CHAT)[0].detail).toEqual(committed);
      expect(ledgerRowsToTranscriptMessages(ledger.currentRows(CHAT))).toEqual([]);
      expect(request).not.toHaveBeenCalled();
    }, { agentStarts: { request } });
  });

  it('commits private stop evidence before dispatch and imports it without dispatch or visible outcomes', async () => {
    const request = mock();
    await withLedger(async ({ ledger, store }) => {
      const view = ledger.initializeChat(CHAT);
      const lease = ledger.openProducer(CHAT, 'test');
      request.mockImplementation((source, command) => {
        expect(ledger.currentRows(CHAT)).toHaveLength(2);
        expect(source).toMatchObject({ chatId: CHAT, viewId: view.viewId, requestOrdinal: 2 });
        expect(command).toMatchObject({ type: 'stop-agent', chatId: '2000000000000000', remove: true });
      });
      lease.sink.publish({ type: 'rows', rows: [{ message: new AssistantMessage(AT, `Retained\n${STOP}`) }] });
      expect(request).toHaveBeenCalledTimes(1);
      expect(ledgerRowsToTranscriptMessages(ledger.currentRows(CHAT))).toEqual([
        { ordinal: 1, message: new AssistantMessage(AT, 'Retained') },
      ]);
      request.mockClear();
      const drafts = await importedDrafts([{ message: new AssistantMessage(LATER, STOP), providerMeta: null }], () => AT);
      const staged = await ledger.stageView(CHAT, drafts, 1);
      ledger.replaceCurrentView(CHAT, view.viewId, staged.viewId);
      store.closeChat(CHAT);
      expect(ledger.currentRows(CHAT)).toHaveLength(1);
      expect(ledger.currentRows(CHAT)[0].detail.type).toBe('agent-stop-request');
      expect(ledgerRowsToTranscriptMessages(ledger.currentRows(CHAT))).toEqual([]);
      expect(ledger.nativeActivityState(CHAT).providerWatermark).toEqual({ ordinal: 1, at: LATER });
      expect(request).not.toHaveBeenCalled();
    }, { agentStops: { request } });
  });
  it.each([
    ['agent-start-outcome', 'Start agent'],
    ['agent-resume-outcome', 'Resume agent'],
    ['agent-schedule-outcome', 'Schedule prompt'],
  ])('preserves the %s heading through native import and reopen', async (type, title) => {
    await withLedger(async ({ ledger, store }) => {
      const view = ledger.initializeChat(CHAT);
      const detail = { type, requestViewId: view.viewId, requestOrdinal: 1, reason: 'action-failed',
        ...(type === 'agent-schedule-outcome' ? { status: 'failed' } : { status: 'rejected', ref: 'task', async: true }) };
      ledger.appendNotice(CHAT, view.viewId, { at: AT, title, content: agentCommandOutcomeContent(detail), detail });
      store.append(CHAT, view.viewId, await importedDrafts([
        { message: new UserMessage(LATER, garconCommandResultContent(detail)), providerMeta: null },
      ], () => AT));
      store.closeChat(CHAT);
      const rendered = ledgerRowsToTranscriptMessages(ledger.currentRows(CHAT));
      expect(rendered.map(({ message }) => message.title)).toEqual([title, title]);
      expect(rendered.map(({ message }) => message.detail)).toEqual([detail, detail]);
      expect(rendered[1].message.timestamp).toBe(LATER);
      expect(JSON.stringify(rendered)).not.toContain('nativeResultInput');
    });
  });

  it.each(['agent-start-outcome', 'agent-resume-outcome'])('preserves trailing carriage returns in imported %s output', async (type) => {
    await withLedger(async ({ ledger, store }) => {
      const view = ledger.initializeChat(CHAT);
      const detail = { type, ref: 'exact-output', async: false, requestViewId: view.viewId,
        requestOrdinal: 1, status: 'completed', chatId: '2000000000000000',
        output: { availability: 'available', completeness: 'complete', text: '\nSynthetic answer.\r' } };
      store.append(CHAT, view.viewId, await importedDrafts([
        { message: new UserMessage(LATER, garconCommandResultContent(detail)), providerMeta: null },
      ], () => AT));
      store.closeChat(CHAT);
      const rendered = ledgerRowsToTranscriptMessages(ledger.currentRows(CHAT));
      expect(rendered[0].message.detail).toEqual(detail);
      expect(rendered[0].message.content).toBe(agentCommandOutcomeContent(detail));
    });
  });

  it('appends a 48 KiB decoded completion notice and imports paired resume results without executing', async () => {
    const request = mock(() => undefined);
    await withLedger(async ({ ledger, store }) => {
      const view = ledger.initializeChat(CHAT);
      const detail = { type: 'agent-resume-outcome', ref: 'followup', async: false,
        requestViewId: view.viewId, requestOrdinal: 3, status: 'completed', chatId: '2000000000000000',
        output: { availability: 'available', completeness: 'complete', text: 'x'.repeat(48 * 1024) } };
      ledger.appendNotice(CHAT, view.viewId, { at: AT, title: 'Resume agent', content: agentCommandOutcomeContent(detail), detail });
      const native = await importedDrafts([
        { message: new AssistantMessage(AT, RESUME), providerMeta: null },
        { message: new UserMessage(LATER, garconCommandResultContent(detail)), providerMeta: null },
      ], () => AT);
      expect(native[0].detail.type).toBe('agent-resume-request');
      const staged = await ledger.stageView(CHAT, native, 1);
      ledger.replaceCurrentView(CHAT, view.viewId, staged.viewId);
      store.closeChat(CHAT);
      const rendered = ledgerRowsToTranscriptMessages(ledger.currentRows(CHAT));
      expect(rendered).toHaveLength(1);
      expect(rendered[0].message.detail).toEqual(detail);
      expect(rendered[0].message.content).toBe(agentCommandOutcomeContent(detail));
      expect(ledger.nativeActivityState(CHAT).providerWatermark).toEqual({ ordinal: 2, at: LATER });
      expect(request).not.toHaveBeenCalled();
      expect(JSON.stringify(rendered)).not.toContain('nativeResultInput');
    }, { agentResumes: { request } });
  });

  it('commits mixed visible/private drafts before dispatch with each actual request ordinal', async () => {
    const calls = [];
    const starts = mock((source, command) => calls.push({ source, command }));
    const schedules = mock((source, command) => calls.push({ source, command }));
    await withLedger(async ({ ledger, store }) => {
      const view = ledger.initializeChat(CHAT);
      const lease = ledger.openProducer(CHAT, 'test');
      ledger.beginRun(CHAT, 'run-1');
      starts.mockImplementation((source, command) => {
        expect(ledger.currentRows(CHAT)).toHaveLength(6);
        calls.push({ source, command });
      });
      lease.sink.publish({ type: 'rows', rows: [
        { message: new AssistantMessage(AT, `${START}\nRetained\n${SCHEDULE}`) },
        { message: new AssistantMessage(AT, `${SCHEDULE}\n${START}\n${RESUME}`) },
      ] });
      expect(calls.map(({ source }) => source.requestOrdinal)).toEqual([2, 3, 4, 5, 6]);
      expect(calls.every(({ source }) => source.viewId === view.viewId && source.chatId === CHAT && source.runId === 'run-1')).toBe(true);
      expect(ledgerRowsToTranscriptMessages(ledger.currentRows(CHAT))).toEqual([
        { ordinal: 1, message: new AssistantMessage(AT, 'Retained') },
      ]);
      store.closeChat(CHAT);
      expect(ledger.currentRows(CHAT)).toHaveLength(6);
    }, { agentStarts: { request: starts }, agentResumes: { request: starts }, agentSchedules: { request: schedules } });
  });

  it('does not invoke either action when the atomic append fails', async () => {
    const request = mock(() => undefined);
    await withLedger(async ({ ledger, store }) => {
      ledger.initializeChat(CHAT);
      const lease = ledger.openProducer(CHAT, 'test');
      const append = spyOn(store, 'append').mockImplementation(() => { throw new Error('commit failed'); });
      try {
        expect(() => lease.sink.publish({ type: 'rows', rows: [{ message: new AssistantMessage(AT, `${START}\n${RESUME}\n${STOP}\n${SCHEDULE}`) }] })).toThrow();
        expect(request).not.toHaveBeenCalled();
      } finally { append.mockRestore(); }
    }, { agentStarts: { request }, agentResumes: { request }, agentStops: { request }, agentSchedules: { request } });
  });

  it('imports requests without actions and preserves historical correlation when ordinals shift', async () => {
    const request = mock(() => undefined);
    await withLedger(async ({ ledger }) => {
      const old = ledger.initializeChat(CHAT);
      const lease = ledger.openProducer(CHAT, 'test');
      ledger.appendNotice(CHAT, old.viewId, { at: AT, title: 'Local notice', content: 'Local-only notice', detail: {} });
      lease.sink.publish({ type: 'rows', rows: [{ message: new AssistantMessage(AT, `${START}\n${SCHEDULE}`) }] });
      expect(request).toHaveBeenCalledTimes(2);
      request.mockClear();
      const results = [
        { type: 'agent-start-outcome', ref: 'task', async: true, requestViewId: old.viewId, requestOrdinal: 2, status: 'accepted', chatId: '2000000000000000' },
        { type: 'agent-schedule-outcome', requestViewId: old.viewId, requestOrdinal: 3, status: 'failed', reason: 'limit-reached' },
      ];
      const native = [new AssistantMessage(AT, `${START}\n${SCHEDULE}`),
        ...results.map((result) => new UserMessage(LATER, garconCommandResultContent(result))),
        new UserMessage(LATER, '<garcon-schedule-action />')];
      const drafts = await importedDrafts(native.map((message) => ({ message, providerMeta: null })), () => AT);
      expect(drafts[2]).toMatchObject({ at: LATER, detail: { ...results[0], nativeResultInput: true } });
      const staged = await ledger.stageView(CHAT, drafts, 1);
      ledger.replaceCurrentView(CHAT, old.viewId, staged.viewId);
      const rows = ledger.currentRows(CHAT);
      expect(rows.slice(0, 2).map((row) => row.ordinal)).toEqual([1, 2]);
      const rendered = ledgerRowsToTranscriptMessages(rows);
      expect(rendered.slice(0, 2).map((row) => row.message.detail)).toEqual(results);
      expect(rendered[2].message).toEqual(native.at(-1));
      expect(JSON.stringify(rendered)).not.toContain('nativeResultInput');
      expect(frozenDrafts(rendered.slice(0, 2).map((row) => row.message))).toEqual([]);
      expect(request).not.toHaveBeenCalled();
    }, { agentStarts: { request }, agentSchedules: { request } });
  });

  it.each(['agent-start-outcome', 'agent-resume-outcome', 'agent-schedule-outcome'])('counts only imported %s results as native evidence', async (type) => {
    await withLedger(async ({ ledger, store }) => {
      const view = ledger.initializeChat(CHAT, [{ kind: 'provider-row', at: AT, message: new AssistantMessage(AT, 'Response'), providerMeta: null }]);
      const detail = { type, requestViewId: view.viewId, requestOrdinal: 1, reason: 'action-failed',
        ...(type === 'agent-schedule-outcome' ? { status: 'failed' } : { status: 'rejected', ref: 'task', async: true }) };
      for (const flag of [undefined, false, 'true', 1]) {
        ledger.appendNotice(CHAT, view.viewId, { at: LATER, title: 'Outcome', content: 'Outcome', detail: { ...detail, ...(flag === undefined ? {} : { nativeResultInput: flag }) } });
        expect(ledger.nativeActivityState(CHAT).providerWatermark).toEqual({ ordinal: 1, at: AT });
      }
      store.append(CHAT, view.viewId, await importedDrafts([{ message: new UserMessage(LATER, garconCommandResultContent(detail)), providerMeta: null }], () => AT));
      expect(ledger.nativeActivityState(CHAT).providerWatermark).toEqual({ ordinal: 6, at: LATER });
      ledger.appendNotice(CHAT, view.viewId, { at: '2030-01-01T03:00:00.000Z', title: 'Outcome', content: 'Newer local outcome', detail });
      store.closeChat(CHAT);
      expect(ledger.nativeActivityState(CHAT).providerWatermark).toEqual({ ordinal: 6, at: LATER });
    });
  });
});

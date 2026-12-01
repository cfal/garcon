import { expect, test } from 'bun:test';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { capturedOriginalController } from '../suite-outcomes.js';
import type { TraceRecord } from '../trace-sink.js';
import { traceGroup } from '../trace-unstable.js';
import { compareTraces, formatLateOriginalFailure, readTraces, recordStrictTraces, type ExcludedFrames } from '../traces.js';

const suite = 'handoff.test.ts';
const title = 'drains the destination queue';
const turn = '{{turn2}}';
const terminal = (order: number, type: 'agent-run-finished' | 'agent-run-failed',
  { chat = 'chat', socket = 1, alias = turn, outcome = 'finished' } = {}): TraceRecord => ({
  test: title, order, socket, stream: 'broadcasts', group: traceGroup(chat, type), contractIds: { turnId: alias },
  value: { chatId: chat, type, turnId: '{{uuid}}', ...(type === 'agent-run-failed' ? { error: 'Producer binding has closed' } : { outcome }) },
});

test('only the original loses a later failure for an already terminal turn, before all projections', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-late-failure-'));
  const sample = async (controller: 'original' | 'rust', records: TraceRecord[], broadcastsOnly = true) => {
    const excluded: ExcludedFrames = { restartMetadataRefresh: 0 };
    await writeFile(join(root, suite + '.jsonl'), records.map(record => JSON.stringify(record)).join('\n') + '\n');
    return { trace: await readTraces(root, 'jsonl', broadcastsOnly, excluded, controller), excluded };
  };
  const row: TraceRecord = { test: title, order: 1, socket: 1, stream: 'broadcasts', group: traceGroup('chat', 'chat-messages'),
    value: { chatId: 'chat', type: 'chat-messages', turnId: '{{uuid}}', firstOrdinal: 1, lastOrdinal: 1,
      messages: [{ ordinal: 1, message: { type: 'assistant-message', content: 'Done.' } }] }, contractIds: { turnId: turn } };
  const finished = terminal(2, 'agent-run-finished');
  const late = terminal(3, 'agent-run-failed');
  try {
    const before = await sample('original', [row, finished]);
    const after = await sample('original', [row, late, finished]);
    expect(after.trace).toEqual(before.trace);
    expect(after.excluded.lateOriginalFailures?.map(formatLateOriginalFailure)).toEqual([
      `TRACE ORIGINAL LATE FAILURE ${suite} :: ${title} socket 1 chat chat turn ${turn}: "Producer binding has closed" (not gating)`,
    ]);
    expect(compareTraces(before.trace, after.trace).problems).toEqual([]);
    const { golden, unstable, problems } = recordStrictTraces([before.trace, after.trace]);
    expect(unstable).toEqual([]);
    expect(problems).toEqual([]);
    expect(golden.get(suite)).toHaveProperty(title);
    const rust = await sample('rust', [row, finished, late]);
    expect(rust.excluded.lateOriginalFailures).toBeUndefined();
    expect(compareTraces(golden, rust.trace).problems).toHaveLength(1);

    for (const first of [terminal(2, 'agent-run-finished', { outcome: 'interrupted' }), terminal(2, 'agent-run-failed')]) {
      expect((await sample('original', [row, first, late])).trace).toEqual((await sample('original', [row, first])).trace);
    }
    expect((await sample('original', [row, finished, late], false)).trace)
      .toEqual((await sample('original', [row, finished], false)).trace);

    for (const additional of [
      terminal(3, 'agent-run-failed', { alias: '{{turn3}}' }),
      terminal(3, 'agent-run-failed', { chat: 'other-chat' }),
      terminal(3, 'agent-run-failed', { socket: 2 }),
      { ...late, test: 'another title' },
      { ...late, contractIds: undefined },
      { ...late, order: 0 },
      terminal(3, 'agent-run-finished'),
    ]) {
      const records = [row, finished, additional];
      const original = await sample('original', records);
      expect(original.excluded.lateOriginalFailures).toBeUndefined();
      expect(original.trace).toEqual((await sample('rust', records)).trace);
      expect(compareTraces(golden, original.trace).problems.length).toBeGreaterThan(0);
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('only a positive, unmixed original controller launch permits original-only projection', () => {
  expect(capturedOriginalController(new Set(['controller:original', 'worker:rust']))).toBe(true);
  for (const launches of [undefined, new Set(['worker:original']), new Set(['controller:rust']),
    new Set(['controller:original', 'controller:rust'])]) {
    expect(capturedOriginalController(launches)).toBe(false);
  }
});

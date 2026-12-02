import { describe, expect, test } from 'bun:test';
import { join, resolve } from 'node:path';
import {
  intermediateRebuildSnapshots, readSearchRebuildProgress, withoutIntermediateRebuildProgress, type SearchRebuildProgress,
} from '../search-rebuild-progress.js';
import { decodeTraceTests } from '../trace-storage.js';
import { compareTraces } from '../traces.js';
import { isObject, type Json } from '../wildcard.js';

const repoRoot = resolve(import.meta.dir, '../../..');
const suite = 'integration-tests/tests/server/transcript-corruption-isolation.test.ts';
const title = 'transcript corruption isolation > bounds failed-chat search details while preserving the complete failure count';
const type = 'transcript-search-status';
const group = JSON.stringify([null, type]);
const allowance: SearchRebuildProgress = { suite, test: title, socket: '1', reason: 'scoped allowance under test' };

type Trace = Record<string, any>;
type Status = Record<string, any>;
type Counts = { total: number; indexed: number; pending: number; failed: number };

// Socket 1 frames 433, 442 and 444 of the c277a2084 final-e Local hybrid right-side capture, verbatim.
const EDGE = { status: { version: 1, phase: 'rebuilding', chats: { total: 22, indexed: 0, pending: 0, failed: 0, unindexed: 22 },
  queuedJobs: 0, resync: { completedChats: 0, totalChats: 22 }, backlogRows: 0, activeChat: null, lastErrorCode: null,
  updatedAt: '{{timestamp}}' }, type };
const KEPT = { status: { version: 1, phase: 'rebuilding', chats: { total: 22, indexed: 19, pending: 1, failed: 0, unindexed: 2 },
  queuedJobs: 1, resync: { completedChats: 19, totalChats: 22 }, backlogRows: 4, activeChat: { position: 0, total: 4 },
  lastErrorCode: null, updatedAt: '{{timestamp}}' }, type };
const READY = { status: { version: 1, phase: 'ready', chats: { total: 22, indexed: 22, pending: 0, failed: 0, unindexed: 0 },
  queuedJobs: 0, resync: null, backlogRows: 0, activeChat: null, lastErrorCode: null, updatedAt: '{{timestamp}}' }, type };

function variant(frame: Json, change: (status: Status) => void): Json {
  const copy = structuredClone(frame) as { status: Status };
  change(copy.status);
  return copy;
}

// A rebuilding snapshot derived from the kept one, with unindexed set by the publishers' formula.
function progress(counts: Partial<Counts>, resync?: Json, fields: Status = {}): Json {
  return variant(KEPT, status => {
    const chats = { ...status.chats, ...counts };
    chats.unindexed = Math.max(0, chats.total - chats.indexed - chats.pending - chats.failed);
    Object.assign(status, { chats }, resync === undefined ? {} : { resync }, fields);
  });
}

async function golden(lane = 'local'): Promise<Trace> {
  return decodeTraceTests(await Bun.file(join(repoRoot, 'parity/suite-traces', lane, `${suite}.json`)).text())[title] as Trace;
}

function phaseOf(frame: Json): string {
  return isObject(frame) && isObject(frame.status) ? String(frame.status.phase) : '';
}

function searchPositions(received: Json[][]): number[] {
  return received.flatMap((entry, position) => entry[0] === null && entry[1] === type ? [position] : []);
}

// Inserts frames on socket 1 before its search status frame at `index`, in all three projected streams.
function insert(trace: Trace, index: number, frames: Json[]): Trace {
  const copy = structuredClone(trace);
  copy.broadcasts[group]['1'].splice(index, 0, ...frames);
  copy.chatOrder[type]['1'].global.splice(index, 0, ...frames.map(frame => ({ type, chat: null, detail: phaseOf(frame) })));
  const positions = searchPositions(copy.receiveOrder['1']);
  const at = index < positions.length ? positions[index]! : positions.at(-1)! + 1;
  copy.receiveOrder['1'].splice(at, 0, ...frames.map(frame => [null, type, phaseOf(frame)]));
  return copy;
}

function remove(trace: Trace, index: number): Trace {
  const copy = structuredClone(trace);
  copy.broadcasts[group]['1'].splice(index, 1);
  copy.chatOrder[type]['1'].global.splice(index, 1);
  copy.receiveOrder['1'].splice(searchPositions(copy.receiveOrder['1'])[index]!, 1);
  return copy;
}

function compare(expected: Trace, actual: Trace, allowances: readonly SearchRebuildProgress[] = [allowance]) {
  return compareTraces(new Map([[suite, { [title]: expected }]]), new Map([[suite, { [title]: actual }]]), [], [], allowances);
}

const READY_INDEX = 3;
const withKept = (trace: Trace) => insert(trace, READY_INDEX, [KEPT]);

describe('search rebuild progress allowance', () => {
  test('declares the title on socket 1 on Local only', async () => {
    expect((await readSearchRebuildProgress(repoRoot, 'local')).map(({ suite, test, socket }) => ({ suite, test, socket })))
      .toEqual([{ suite, test: title, socket: '1' }]);
    for (const lane of ['controller-dials', 'worker-dials'] as const) expect(await readSearchRebuildProgress(repoRoot, lane)).toEqual([]);
  });

  test('uses the recorded edge and ready as fixtures', async () => {
    const frames = (await golden()).broadcasts[group]['1'];
    expect(frames.map(phaseOf)).toEqual(['opening', 'degraded', 'rebuilding', 'ready']);
    expect(frames[2]).toEqual(EDGE);
    expect(frames[READY_INDEX]).toEqual(READY);
  });

  test('accepts the kept intermediate snapshot and keeps every other frame strict', async () => {
    const expected = await golden();
    expect(compare(expected, expected).acceptedRebuildProgress).toEqual([]);
    const result = compare(expected, withKept(expected));
    expect(result.problems).toEqual([]);
    expect(result.receiveOrder.filter(observation => observation.test === title)).toEqual([]);
    expect(result.acceptedRebuildProgress).toEqual([{ suite, test: title, socket: '1', accepted: 1 }]);
    const earlier = progress({ indexed: 7 }, { completedChats: 7, totalChats: 22 }, { backlogRows: 9, activeChat: { position: 2, total: 9 } });
    const several = compare(expected, insert(expected, READY_INDEX, [earlier, KEPT]));
    expect(several.problems).toEqual([]);
    expect(several.acceptedRebuildProgress[0]!.accepted).toBe(2);
  });

  test.each([
    ['ready removed', 0, (trace: Trace) => remove(withKept(trace), READY_INDEX + 1)],
    ['progress regressing', 0, (trace: Trace) => insert(trace, READY_INDEX, [KEPT, progress({ indexed: 15 }, { completedChats: 15, totalChats: 22 })])],
    ['the failed count changed on socket 2', 1, (trace: Trace) => {
      const changed = withKept(trace);
      changed.broadcasts[group]['2'][0].status.chats.failed = 21;
      return changed;
    }],
    // An identical rebuilding/ready pulse repeated after ready is the existing A3 re-publication rule's case.
    ['an extra resync restarting inside the rebuild', 0, (trace: Trace) => insert(trace, READY_INDEX, [KEPT, structuredClone(EDGE)])],
    ['an extra resync after ready', 0, (trace: Trace) => insert(trace, READY_INDEX + 1,
      [variant(EDGE, status => Object.assign(status.chats, { indexed: 22, unindexed: 0 })), structuredClone(READY)])],
    ['a changed total', 0, (trace: Trace) => insert(trace, READY_INDEX, [progress({ total: 23 })])],
    ['unindexed outside the publishers\' accounting', 0, (trace: Trace) => insert(trace, READY_INDEX,
      [variant(KEPT, status => { status.chats.unindexed = 20; })])],
    ['a same-length wrong phase in the search status track', 0, (trace: Trace) => {
      const changed = withKept(trace);
      changed.chatOrder[type]['1'].global[READY_INDEX].detail = 'failed';
      return changed;
    }],
    ['a same-length wrong phase in the receive order', 0, (trace: Trace) => {
      const changed = withKept(trace);
      changed.receiveOrder['1'][searchPositions(changed.receiveOrder['1'])[READY_INDEX]!][2] = 'failed';
      return changed;
    }],
    ['a missing search status track', 0, (trace: Trace) => {
      const changed = withKept(trace);
      delete changed.chatOrder[type]['1'];
      return changed;
    }],
    ['a missing receive order', 0, (trace: Trace) => {
      const changed = withKept(trace);
      delete changed.receiveOrder['1'];
      return changed;
    }],
  ])('rejects %s', async (_name, accepted, mutate) => {
    const expected = await golden();
    const result = compare(expected, mutate(expected));
    expect(result.problems.length).toBeGreaterThan(0);
    expect(result.acceptedRebuildProgress.reduce((sum, entry) => sum + entry.accepted, 0)).toBe(accepted);
  });

  test('accepts nothing without the declaration, on another socket, title or suite', async () => {
    const expected = await golden();
    const actual = withKept(expected);
    for (const allowances of [[], [{ ...allowance, socket: '2' }], [{ ...allowance, test: `${title} (other)` }],
      [{ ...allowance, suite: 'integration-tests/tests/server/other.test.ts' }]]) {
      const result = compare(expected, actual, allowances);
      expect(result.problems.length).toBeGreaterThan(0);
      expect(result.acceptedRebuildProgress).toEqual([]);
    }
  });

  test('removes nothing unless all three streams hold the same frames ordinal by ordinal', async () => {
    const actual = withKept(await golden());
    expect(withoutIntermediateRebuildProgress(actual, '1').accepted).toBe(1);
    const cases: ((trace: Trace) => void)[] = [
      trace => { trace.chatOrder[type]['1'].global.pop(); },
      trace => { trace.chatOrder[type]['1'].global.push({ type, chat: null, detail: 'ready' }); },
      trace => { trace.receiveOrder['1'].push([null, type, 'ready']); },
      trace => { delete trace.chatOrder[type]['1'].global; },
      trace => { trace.receiveOrder['1'] = trace.receiveOrder['1'].filter((entry: Json[]) => entry[2] !== 'opening'); },
      trace => { trace.chatOrder[type]['1'].global[READY_INDEX].detail = 'failed'; },
      trace => { trace.chatOrder[type]['1'].global[READY_INDEX].chat = 'chat'; },
      trace => { trace.chatOrder[type]['1'].global[READY_INDEX].extra = true; },
      trace => { trace.receiveOrder['1'][searchPositions(trace.receiveOrder['1'])[READY_INDEX]!][2] = 'failed'; },
      trace => { trace.receiveOrder['1'][searchPositions(trace.receiveOrder['1'])[READY_INDEX]!].push('extra'); },
      trace => { trace.receiveOrder['1'][searchPositions(trace.receiveOrder['1'])[READY_INDEX]!][0] = 'chat'; },
      trace => { delete trace.chatOrder[type]['1']; },
      trace => { delete trace.chatOrder[type]; },
      trace => { delete trace.chatOrder; },
      trace => { delete trace.receiveOrder['1']; },
      trace => { delete trace.receiveOrder; },
    ];
    for (const change of cases) {
      const changed = structuredClone(actual);
      change(changed);
      expect(withoutIntermediateRebuildProgress(changed, '1').accepted).toBe(0);
    }
  });
});

describe('intermediate rebuild snapshots', () => {
  const run = (...frames: Json[]) => intermediateRebuildSnapshots(frames);

  test('selects only valid snapshots of the rebuild that ends in ready', () => {
    expect(run(EDGE, KEPT, READY)).toEqual([1]);
    expect(run(EDGE, READY)).toEqual([]);
    expect(run(READY, EDGE, KEPT, READY)).toEqual([2]);
    expect(run(EDGE, variant(KEPT, status => { status.updatedAt = '2026-12-02T09:00:00.000Z'; }), READY)).toEqual([1]);
  });

  test.each([
    ['no ready after the snapshots', [EDGE, KEPT]],
    ['a rebuild that ends in another phase', [EDGE, KEPT, variant(READY, status => { status.phase = 'degraded'; })]],
    ['a changed total', [EDGE, progress({ total: 23 }), variant(READY, status => Object.assign(status.chats, { total: 23, indexed: 23 }))]],
    ['indexed regressing', [EDGE, KEPT, progress({ indexed: 18 }, { completedChats: 20, totalChats: 22 }), READY]],
    ['failed regressing', [EDGE, progress({ failed: 1 }), progress({ failed: 0 }, { completedChats: 20, totalChats: 22 }), READY]],
    ['counts beyond the total', [EDGE, progress({ indexed: 22, pending: 0, failed: 1 }), READY]],
    ['counts beyond the total through ready', [EDGE, progress({ indexed: 22, pending: 0, failed: 1 }),
      variant(READY, status => Object.assign(status.chats, { failed: 1 }))]],
    ['another resync total', [EDGE, progress({}, { completedChats: 19, totalChats: 23 }), READY]],
    ['a snapshot without a resync', [EDGE, progress({}, null), READY]],
    ['neither the edge nor the snapshot naming a resync', [variant(EDGE, status => { status.resync = null; }), progress({}, null), READY]],
    ['completed regressing', [EDGE, KEPT, progress({ indexed: 20 }, { completedChats: 18, totalChats: 22 }), READY]],
    ['completed beyond the resync', [EDGE, progress({}, { completedChats: 23, totalChats: 22 }), READY]],
    ['a changed error code', [EDGE, progress({}, undefined, { lastErrorCode: 'SEARCH_FAILED' }), READY]],
    ['a ready that regresses', [EDGE, KEPT, variant(READY, status => Object.assign(status.chats, { indexed: 18, unindexed: 4 }))]],
    ['the kept snapshot with unindexed 20 instead of 2', [EDGE, variant(KEPT, status => { status.chats.unindexed = 20; }), READY]],
    ['an unknown status field', [EDGE, variant(KEPT, status => { status.note = 'extra'; }), READY]],
    ['a non-canonical time', [EDGE, variant(KEPT, status => { status.updatedAt = '2026-12-02'; }), READY]],
    ['an invalid active chat', [EDGE, progress({}, undefined, { activeChat: { position: 5, total: 4 } }), READY]],
    ['a frame with another field', [EDGE, { ...KEPT, extra: true }, READY]],
    ['a frame of another type', [EDGE, { ...KEPT, type: 'transcript-search-progress' }, READY]],
  ])('selects nothing for %s', (_name, frames) => {
    expect(intermediateRebuildSnapshots(frames as Json[])).toEqual([]);
  });
});

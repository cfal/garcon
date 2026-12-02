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
type Chats = { failed: number; indexed: number; pending: number; total: number; unindexed: number };

async function golden(lane = 'local'): Promise<Trace> {
  return decodeTraceTests(await Bun.file(join(repoRoot, 'parity/suite-traces', lane, `${suite}.json`)).text())[title] as Trace;
}

// The intermediate snapshot the Rust side sent in the c277a2084 final-e Local hybrid cell.
function snapshot(chats: Partial<Chats> = {}, resync: Json = { completedChats: 19, totalChats: 22 }, lastErrorCode: Json = null): Json {
  return {
    status: {
      activeChat: { position: 0, total: 4 }, backlogRows: 4,
      chats: { failed: 0, indexed: 19, pending: 0, total: 22, unindexed: 2, ...chats },
      lastErrorCode, phase: 'rebuilding', queuedJobs: 1, resync, updatedAt: '{{timestamp}}', version: 1,
    },
    type,
  };
}

function phaseOf(frame: Json): string {
  return isObject(frame) && isObject(frame.status) ? String(frame.status.phase) : '';
}

// Inserts frames on socket 1 before its search status frame at `index`, in all three projected streams.
function insert(trace: Trace, index: number, frames: Json[]): Trace {
  const copy = structuredClone(trace);
  copy.broadcasts[group]['1'].splice(index, 0, ...frames);
  copy.chatOrder[type]['1'].global.splice(index, 0, ...frames.map(frame => ({ type, chat: null, detail: phaseOf(frame) })));
  const received: Json[][] = copy.receiveOrder['1'];
  const positions = received.flatMap((entry, position) => entry[0] === null && entry[1] === type ? [position] : []);
  const at = index < positions.length ? positions[index]! : positions.at(-1)! + 1;
  received.splice(at, 0, ...frames.map(frame => [null, type, phaseOf(frame)]));
  return copy;
}

function remove(trace: Trace, index: number): Trace {
  const copy = structuredClone(trace);
  copy.broadcasts[group]['1'].splice(index, 1);
  copy.chatOrder[type]['1'].global.splice(index, 1);
  const received: Json[][] = copy.receiveOrder['1'];
  const at = received.map((entry, position) => [entry, position] as const)
    .filter(([entry]) => entry[0] === null && entry[1] === type)[index]![1];
  received.splice(at, 1);
  return copy;
}

function compare(expected: Trace, actual: Trace, allowances: readonly SearchRebuildProgress[] = [allowance]) {
  return compareTraces(new Map([[suite, { [title]: expected }]]), new Map([[suite, { [title]: actual }]]), [], [], allowances);
}

const READY = 3;

describe('search rebuild progress allowance', () => {
  test('declares the title on socket 1 of every lane, once each', async () => {
    for (const lane of ['local', 'controller-dials', 'worker-dials'] as const) {
      const entries = await readSearchRebuildProgress(repoRoot, lane);
      expect(entries.map(({ suite, test, socket }) => ({ suite, test, socket }))).toEqual([{ suite, test: title, socket: '1' }]);
      const recorded = (await golden(lane)).broadcasts[group]['1'].map(phaseOf);
      expect(recorded).toEqual(['opening', 'degraded', 'rebuilding', 'ready']);
    }
  });

  test('accepts the kept intermediate snapshot and keeps every other frame strict', async () => {
    const expected = await golden();
    expect(compare(expected, expected).acceptedRebuildProgress).toEqual([]);
    const result = compare(expected, insert(expected, READY, [snapshot()]));
    expect(result.problems).toEqual([]);
    expect(result.receiveOrder.filter(observation => observation.test === title)).toEqual([]);
    expect(result.acceptedRebuildProgress).toEqual([{ suite, test: title, socket: '1', accepted: 1 }]);
    const several = compare(expected, insert(expected, READY, [snapshot({ indexed: 7, unindexed: 14 }, { completedChats: 7, totalChats: 22 }), snapshot()]));
    expect(several.problems).toEqual([]);
    expect(several.acceptedRebuildProgress[0]!.accepted).toBe(2);
  });

  test.each([
    ['ready removed', (trace: Trace) => remove(insert(trace, READY, [snapshot()]), READY + 1)],
    ['progress regressing', (trace: Trace) => insert(trace, READY, [snapshot(), snapshot({ indexed: 15, unindexed: 6 }, { completedChats: 15, totalChats: 22 })])],
    ['the failed count changed on socket 2', (trace: Trace) => {
      const changed = insert(trace, READY, [snapshot()]);
      changed.broadcasts[group]['2'][0].status.chats.failed = 21;
      return changed;
    }],
    // An identical rebuilding/ready pulse repeated after ready is the existing A3 re-publication rule's case.
    ['an extra resync restarting inside the rebuild', (trace: Trace) => {
      const restart = structuredClone(trace.broadcasts[group]['1'][2]);
      return insert(trace, READY, [snapshot(), restart]);
    }],
    ['an extra resync after ready', (trace: Trace) => {
      const restart = structuredClone(trace.broadcasts[group]['1'][2]);
      restart.status.chats = { ...restart.status.chats, indexed: 22, unindexed: 0 };
      return insert(trace, READY + 1, [restart, structuredClone(trace.broadcasts[group]['1'][3])]);
    }],
    ['a changed total', (trace: Trace) => insert(trace, READY, [snapshot({ total: 23 })])],
  ])('rejects %s', async (_name, mutate) => {
    const expected = await golden();
    const result = compare(expected, mutate(expected));
    expect(result.problems.length).toBeGreaterThan(0);
  });

  test('accepts nothing without the declaration, on another socket or for another title', async () => {
    const expected = await golden();
    const actual = insert(expected, READY, [snapshot()]);
    for (const allowances of [[], [{ ...allowance, socket: '2' }], [{ ...allowance, test: `${title} (other)` }],
      [{ ...allowance, suite: 'integration-tests/tests/server/other.test.ts' }]]) {
      const result = compare(expected, actual, allowances);
      expect(result.problems.length).toBeGreaterThan(0);
      expect(result.acceptedRebuildProgress).toEqual([]);
    }
  });

  test('removes nothing when the streams do not hold the same frames', async () => {
    const actual = insert(await golden(), READY, [snapshot()]);
    const shortTrack = structuredClone(actual);
    shortTrack.chatOrder[type]['1'].global.pop();
    expect(withoutIntermediateRebuildProgress(shortTrack, '1').accepted).toBe(0);
    const shortOrder = structuredClone(actual);
    shortOrder.receiveOrder['1'] = shortOrder.receiveOrder['1'].filter((entry: Json[]) => entry[2] !== 'opening');
    expect(withoutIntermediateRebuildProgress(shortOrder, '1').accepted).toBe(0);
    expect(withoutIntermediateRebuildProgress(actual, '1').accepted).toBe(1);
  });
});

describe('intermediate rebuild snapshots', () => {
  const edge = (chats: Partial<Chats> = {}, resync: Json = { completedChats: 0, totalChats: 22 }, lastErrorCode: Json = null) => {
    const frame = snapshot({ indexed: 0, unindexed: 22, ...chats }, resync, lastErrorCode) as { status: Record<string, Json> };
    return frame;
  };
  const ready = (chats: Partial<Chats> = {}) => ({ status: { chats: { failed: 0, indexed: 22, pending: 0, total: 22, unindexed: 0, ...chats },
    lastErrorCode: null, phase: 'ready', resync: null }, type });
  const run = (...frames: Json[]) => intermediateRebuildSnapshots(frames);

  test('selects only snapshots of the rebuild that ends in ready', () => {
    expect(run(edge(), snapshot(), ready())).toEqual([1]);
    expect(run(edge(), ready())).toEqual([]);
    expect(run(ready(), edge(), snapshot(), ready())).toEqual([2]);
  });

  test.each([
    ['no ready after the snapshots', [edge(), snapshot()]],
    ['a rebuild that ends in another phase', [edge(), snapshot(), { status: { ...ready().status, phase: 'degraded' }, type }]],
    ['an edge without a resync', [edge({}, null), snapshot(), ready()]],
    ['neither the edge nor the snapshot naming a resync', [edge({}, null), snapshot({}, null), ready()]],
    ['an edge beyond its total', [edge({ indexed: 22, failed: 1 }), snapshot(), ready()]],
    ['a changed total', [edge(), snapshot({ total: 23 }), ready({ total: 23 })]],
    ['indexed regressing', [edge(), snapshot(), snapshot({ indexed: 18 }, { completedChats: 20, totalChats: 22 }), ready()]],
    ['failed regressing', [edge(), snapshot({ failed: 1 }), snapshot({ failed: 0 }, { completedChats: 20, totalChats: 22 }), ready()]],
    ['counts beyond the total', [edge(), snapshot({ indexed: 22, failed: 1 }), ready({ failed: 1 })]],
    ['another resync total', [edge(), snapshot({}, { completedChats: 19, totalChats: 23 }), ready()]],
    ['a snapshot without a resync', [edge(), snapshot({}, null), ready()]],
    ['completed regressing', [edge(), snapshot(), snapshot({ indexed: 20 }, { completedChats: 18, totalChats: 22 }), ready()]],
    ['completed beyond the resync', [edge(), snapshot({}, { completedChats: 23, totalChats: 22 }), ready()]],
    ['a changed error code', [edge(), snapshot({}, { completedChats: 19, totalChats: 22 }, 'SEARCH_FAILED'), ready()]],
    ['a ready that regresses', [edge(), snapshot(), ready({ indexed: 18 })]],
    ['a malformed snapshot', [edge(), { status: { phase: 'rebuilding', chats: { total: '22' } }, type }, ready()]],
  ])('selects nothing for %s', (_name, frames) => {
    expect(intermediateRebuildSnapshots(frames as Json[])).toEqual([]);
  });
});

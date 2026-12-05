import { expect, test } from 'bun:test';
import { DELEGATED_INTERRUPTION_SUITE as suite, DELEGATED_INTERRUPTION_TITLE as title } from '../delegated-interruption-order.js';
import { receiveEvent } from '../receive-order.js';
import { traceGroup } from '../trace-unstable.js';
import { decodeTraceTests } from '../trace-storage.js';
import type { TraceRecord } from '../trace-sink.js';
import { compareTraces, groupTrace, recordStrictTraces, type Traces } from '../traces.js';
import { isObject, type Json } from '../wildcard.js';

const lanes = ['local', 'controller-dials', 'worker-dials'] as const;
const edgePath = (socket: number) => `$.causalOrder.delegatedInterruption["${socket}"]`;

function object(value: Json | undefined): Record<string, Json> {
  if (!isObject(value)) throw new Error('Expected trace object');
  return value;
}

function array(value: Json | undefined): Json[] {
  if (!Array.isArray(value)) throw new Error('Expected trace array');
  return value;
}

async function frames(lane: typeof lanes[number]): Promise<TraceRecord[]> {
  const text = await Bun.file(new URL(`../../suite-traces/${lane}/${suite}.json`, import.meta.url)).text();
  const trace = object(decodeTraceTests(text)[title]);
  const broadcasts = object(trace.broadcasts);
  const order = array(object(trace.receiveOrder)['1']);
  const counts = new Map<string, number>();
  return order.flatMap((tuple, index): TraceRecord[] => {
    const [chat, type, ...discriminators] = array(tuple);
    if (!(typeof chat === 'string' || chat === null) || typeof type !== 'string') throw new Error('Invalid fixture tuple');
    const group = traceGroup(chat, type);
    if (!Object.hasOwn(broadcasts, group)) return [];
    const count = counts.get(group) ?? 0;
    const value = array(object(broadcasts[group])['1'])[count]!;
    expect(receiveEvent(chat, type, value)).toEqual([chat, type, ...discriminators]);
    counts.set(group, count + 1);
    return [{ test: title, socket: 1, stream: 'broadcasts', group, value, order: index }];
  });
}

const project = (records: TraceRecord[]): Traces => new Map([[suite, groupTrace(records.map((record, order) => ({ ...record, order })), true)]]);

function notice(record: TraceRecord, status: string) {
  const frame = object(record.value);
  if (frame.type !== 'chat-messages') return;
  for (const row of array(frame.messages)) {
    const message = object(object(row).message);
    const detail = message.detail;
    if (isObject(detail) && detail.type === 'agent-start-outcome' && detail.ref === 'startup' && detail.status === status) return detail;
  }
}

function anchors(records: TraceRecord[]) {
  const accepted = only(records, record => notice(record, 'accepted') !== undefined);
  const result = only(records, record => notice(record, 'interrupted') !== undefined);
  const child = notice(accepted, 'accepted')!.chatId;
  const terminal = only(records, ({ value }) => isObject(value) && value.chatId === child && value.type === 'agent-run-finished' && value.outcome === 'interrupted');
  const idle = (record: TraceRecord) => {
    const value = object(record.value);
    return value.type === 'chat-processing-updated' && value.chatId === child && value.phase === null;
  };
  const repeat = only(records, record => record.order > terminal.order && idle(record));
  const preTerminalIdle = records.filter(record => record.order < terminal.order && idle(record));
  expect(preTerminalIdle.length).toBeGreaterThan(0);
  return { accepted, result, terminal, repeat, preTerminalIdle };
}

function only(records: TraceRecord[], predicate: (record: TraceRecord) => boolean): TraceRecord {
  const matches = records.filter(predicate);
  expect(matches).toHaveLength(1);
  return matches[0]!;
}

function swap(records: TraceRecord[], a: TraceRecord, b: TraceRecord): TraceRecord[] {
  return records.map(record => record === a ? b : record === b ? a : record);
}

function moveAfter(records: TraceRecord[], moved: TraceRecord[], after: TraceRecord): TraceRecord[] {
  return records.flatMap(record => record === after ? [record, ...moved] : moved.includes(record) ? [] : [record]);
}

function onSocket(records: TraceRecord[], socket: number): TraceRecord[] {
  return records.map(record => ({ ...record, socket }));
}

for (const lane of lanes) {
  test(`${lane}: the linked terminal order is strict, not the repeated idle or unrelated traffic`, async () => {
    const records = await frames(lane);
    const { result, terminal, repeat, preTerminalIdle } = anchors(records);
    const clean = project(records);
    const lawful = project(swap(records, result, repeat));
    const unlawful = project(swap(records, result, terminal));
    const unrelated = records.findLast(record => record.order < terminal.order && object(record.value).type === 'chat-activity-updated'
      && object(record.value).chatId === object(result.value).chatId)!;
    expect(unrelated).toBeDefined();
    expect(compareTraces(clean, clean)).toMatchObject({ total: 1, problems: [] });
    expect(compareTraces(clean, lawful)).toMatchObject({ problems: [], receiveOrder: [{ kind: 'accepted interleaving' }] });
    expect(compareTraces(clean, project(moveAfter(records, [unrelated], terminal))).problems).toEqual([]);

    const captured = compareTraces(clean, unlawful).problems;
    const recorded = compareTraces(unlawful, clean).problems;
    expect(captured).toMatchObject([{ difference: { path: edgePath(1), kind: 'order', actual: expect.stringContaining('captured socket 1') } }]);
    expect(recorded).toMatchObject([{ difference: { path: edgePath(1), kind: 'order', actual: expect.stringContaining('recorded socket 1') } }]);
    expect(compareTraces(unlawful, unlawful).problems).toEqual([...recorded, ...captured]);
    const otherTitle = (sample: Traces): Traces => new Map([[suite, { 'unregistered title': sample.get(suite)![title]! }]]);
    expect(compareTraces(otherTitle(clean), otherTitle(unlawful)).problems).toEqual([]);

    const lateIdle = compareTraces(clean, project(moveAfter(records, preTerminalIdle, terminal))).problems;
    expect(lateIdle).toHaveLength(1);
    expect(lateIdle[0]!.difference.path).toStartWith('$.chatOrder.processing');
  });

  test(`${lane}: strict recording refuses any invalid original or representative`, async () => {
    const records = await frames(lane);
    const { result, terminal, repeat } = anchors(records);
    const clean = project(records);
    const lawful = project(swap(records, result, repeat));
    const unlawful = project(swap(records, result, terminal));
    const valid = recordStrictTraces([clean, lawful, clean]);
    expect(valid).toMatchObject({ problems: [], unstable: [] });
    expect(valid.golden.get(suite)?.[title]).toBeDefined();
    for (const [runs, invalidSamples] of [
      [[clean, unlawful, clean], [2]],
      [[unlawful, unlawful, unlawful], [1, 2, 3]],
    ] as const) {
      const refused = recordStrictTraces([...runs]);
      expect(refused.problems.map(({ difference }) => difference.actual.split(':')[0]))
        .toEqual(invalidSamples.map(sample => `original sample ${sample} socket 1`));
      expect(refused.unstable).toEqual([]);
      expect(refused.golden.size).toBe(0);
    }
    const refused = recordStrictTraces([clean, clean, clean], [
      { suite, chat: String(object(terminal.value).chatId), type: 'agent-run-finished', reason: 'synthetic omission control' },
    ]);
    expect(refused.problems).toMatchObject([{ difference: { path: edgePath(1), actual: expect.stringContaining('strict representative socket 1') } }]);
    expect(refused.unstable).toEqual([]);
    expect(refused.golden.size).toBe(0);
  });

  test(`${lane}: every socket must independently witness an unambiguous linked occurrence`, async () => {
    const records = await frames(lane);
    const { result, terminal } = anchors(records);
    const clean = project([...records, ...onSocket(records, 2)]);
    const socketTwoOnly = project([...records, ...onSocket(swap(records, result, terminal), 2)]);
    expect(compareTraces(clean, clean).problems).toEqual([]);
    const problem = (candidate: Traces, reason: string, socket = 2) => {
      expect(compareTraces(clean, candidate).problems).toContainEqual(expect.objectContaining({
        difference: expect.objectContaining({ path: edgePath(socket), actual: expect.stringContaining(`captured socket ${socket}: ${reason}`) }),
      }));
    };
    expect(compareTraces(clean, socketTwoOnly).problems).toHaveLength(1);
    problem(socketTwoOnly, 'interrupted parent result');
    problem(project(records), 'receive history');
    problem(project([...records, ...onSocket(records.filter(frame => frame !== terminal), 2)]), 'terminal absent');
    problem(project([...records, ...onSocket([...records, terminal], 2)]), 'ambiguous terminals');
    problem(project([...records, ...onSocket([...records, result], 2)]), 'ambiguous notices');

    const mislinked = structuredClone(result);
    const detail = notice(mislinked, 'interrupted')!;
    detail.requestOrdinal = Number(detail.requestOrdinal) - 1;
    problem(project([...records, ...onSocket(records.map(frame => frame === result ? mislinked : frame), 2)]),
      'interrupted parent result does not match');
    const replaced = structuredClone(result);
    notice(replaced, 'interrupted')!.requestViewId = 'different-request-view';
    object(replaced.value).transcriptViewId = 'different-frame-view';
    problem(project([...records, ...onSocket(records.map(frame => frame === result ? replaced : frame), 2)]),
      'interrupted parent result does not match');

    const wrongSocket = project([...records.filter(frame => frame !== terminal), ...onSocket([...records, terminal], 2)]);
    problem(wrongSocket, 'terminal absent', 1);
    problem(wrongSocket, 'ambiguous terminals', 2);

    const incoherent = project([...records, ...onSocket(records, 2)]);
    const order = array(object(object(incoherent.get(suite)?.[title]).receiveOrder)['2']);
    const index = order.findIndex(tuple => JSON.stringify(tuple) === JSON.stringify(receiveEvent(String(object(terminal.value).chatId), 'agent-run-finished', terminal.value)));
    expect(index).toBeGreaterThanOrEqual(0);
    array(order[index])[2] = 'finished';
    problem(incoherent, 'receive tuple disagrees');
    order[index] = [null, 'reconnect-state'];
    problem(incoherent, 'unjoined broadcast payloads');
    order[index] = receiveEvent(String(object(terminal.value).chatId), 'agent-run-finished', terminal.value);
    order.splice(index, 0, [null, 'reconnect-state']);
    problem(incoherent, 'observation interrupted by reconnect-state');
  });
}

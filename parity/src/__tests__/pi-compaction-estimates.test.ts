import { expect, test } from 'bun:test';
import { PROJECTION_VERSION } from '../chat-order.js';
import { compareTraces, groupTrace, recordStrictTraces, type Traces } from '../traces.js';
import { traceGroup } from '../trace-unstable.js';
import type { Json } from '../wildcard.js';

const failures = 'integration-tests/tests/server/pi-provider-failures.test.ts';
const scripted = 'integration-tests/tests/server/pi-scripted-model.test.ts';
const nonPi = 'integration-tests/tests/server/claude-scripted-model.test.ts';
const name = 'compaction boundary';
const group = traceGroup('chat', 'chat-messages');

function sample(suite: string, estimates: Record<string, Json>, type = 'compaction', stream: 'broadcasts' | 'replies' = 'broadcasts'): Traces {
  const row = { ordinal: 4, message: { type, summary: 'Fixture summary', trigger: 'auto', ...estimates } };
  return new Map([[suite, groupTrace([{
    test: name, order: 1, stream, group, socket: 1, request: 'reload',
    value: { type: stream === 'broadcasts' ? 'chat-messages' : 'chat-reloaded', chatId: 'chat',
      firstOrdinal: 4, lastOrdinal: 4, messages: [row] },
  }], true)]]);
}

test('records bounded Pi estimate drift without changing the first sample or wildcarding either value', () => {
  for (const [suite, before, after] of [
    [failures, { preTokens: 1392, postTokens: 1386 }, { preTokens: 1403, postTokens: 1397 }],
    [scripted, { preTokens: 121000, postTokens: 1386 }, { preTokens: 121000, postTokens: 1397 }],
  ] as const) {
    const original = sample(suite, before);
    const candidate = sample(suite, after);
    const { golden, problems, unstable, noise } = recordStrictTraces([original, candidate]);
    expect({ problems, unstable, noise }).toEqual({ problems: [], unstable: [], noise: [] });
    expect(golden.get(suite)?.[name]).toMatchObject({
      projection: PROJECTION_VERSION,
      broadcasts: { [group]: { '1': [{ messages: [{ message: before }] }] } },
    });
    expect(compareTraces(golden, candidate).problems).toEqual([]);
    expect(compareTraces(original, candidate).problems).toEqual([]);
  }
});

test('rejects out-of-range or invalid Pi estimates at compare and record time', () => {
  const base = sample(scripted, { preTokens: 121000, postTokens: 1386 });
  const invalidValues: [Record<string, Json>, string][] = [
    [{ preTokens: 1386, postTokens: 1386 }, 'preTokens'],
    [{ preTokens: 0, postTokens: 1386 }, 'preTokens'],
    [{ preTokens: 121000, postTokens: 1451 }, 'postTokens'],
    [{ preTokens: 121000 }, 'postTokens'],
    [{ postTokens: 1386 }, 'preTokens'],
    [{ preTokens: '121000', postTokens: 1386 }, 'preTokens'],
    [{ preTokens: 121000, postTokens: '1386' }, 'postTokens'],
    [{ preTokens: 121000, postTokens: -1 }, 'postTokens'],
    [{ preTokens: 121000, postTokens: 1386.5 }, 'postTokens'],
  ];
  for (const [fields, field] of invalidValues) {
    const invalid = sample(scripted, fields);
    expect(compareTraces(base, invalid).problems[0]?.difference.path).toEndWith(`.message.${field}`);
    expect(recordStrictTraces([base, invalid]).problems[0]?.difference.path).toEndWith(`.message.${field}`);
  }
  const badBoth = sample(scripted, { preTokens: 121000 });
  expect(compareTraces(badBoth, badBoth).problems[0]?.difference.kind).toBe('missing');
  const low = sample(scripted, { preTokens: 121000, postTokens: 1322 });
  const high = sample(scripted, { preTokens: 121000, postTokens: 1450 });
  expect(compareTraces(base, low).problems).toEqual([]);
  expect(compareTraces(base, high).problems).toEqual([]);
  expect(recordStrictTraces([base, low, high]).problems[0]?.difference.path).toEndWith('.message.postTokens');
});

test('rejects swapped or tied Pi estimates even when each is within tolerance', () => {
  const original = sample(failures, { preTokens: 1384, postTokens: 1378 });
  for (const fields of [{ preTokens: 1378, postTokens: 1384 }, { preTokens: 1381, postTokens: 1381 }]) {
    const changed = sample(failures, fields);
    const problem = compareTraces(original, changed).problems[0]?.difference;
    expect(problem?.path).toEndWith('.message');
    expect(problem?.expected).toBe('preTokens/postTokens ordered as 1384/1378');
    expect(recordStrictTraces([original, changed]).problems[0]?.difference).toEqual(problem);
  }
});

test('keeps other providers, row types, fields and streams exact', () => {
  for (const [suite, type, stream] of [
    [nonPi, 'compaction', 'broadcasts'],
    [scripted, 'other', 'broadcasts'],
    [scripted, 'compaction', 'replies'],
  ] as const) {
    const before = sample(suite, { preTokens: 121000, postTokens: 1386 }, type, stream);
    const after = sample(suite, { preTokens: 121000, postTokens: 1387 }, type, stream);
    expect(compareTraces(before, after).problems[0]?.difference.path).toEndWith('.message.postTokens');
    expect(recordStrictTraces([before, after]).unstable).toHaveLength(1);
  }
  const before = sample(scripted, { preTokens: 121000, postTokens: 1386 });
  const after = sample(scripted, { preTokens: 121000, postTokens: 1387, summary: 'Changed summary' });
  expect(compareTraces(before, after).problems[0]?.difference.path).toEndWith('.message.summary');
  expect(recordStrictTraces([before, after]).unstable).toHaveLength(1);
});

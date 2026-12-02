import { expect, test } from 'bun:test';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { PROJECTION_VERSION } from '../chat-order.js';
import { decodeTraceTests, serializeTraceTests } from '../trace-storage.js';
import { TRACE_STRING_LIMIT, traceStringDigest } from '../trace-string-digest.js';
import { compareTraces, readTraces, writeTraces, type Traces } from '../traces.js';
import type { Json } from '../wildcard.js';

const suite = 'storage.test.ts';
const literal = 'x'.repeat(TRACE_STRING_LIMIT) + '\ud800';
const file = (value: Json) => ({ title: { projection: PROJECTION_VERSION, chatOrder: {}, replyPayloads: { payload: value } } });
const trace = (value: Json): Traces => new Map([[suite, file(value)]]);

test('compares exact long literals in either representation without accepting a digest-shaped capture', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-trace-storage-'));
  try {
    await writeTraces(root, trace(literal));
    const text = await readFile(join(root, suite + '.json'), 'utf8');
    expect(text.length).toBeLessThan(1024);
    expect(JSON.parse(text).title.replyPayloads.payload).toEqual(traceStringDigest(literal));
    const compact = await readTraces(root, 'json');
    expect(compareTraces(trace(literal), compact).problems).toEqual([]);
    for (const golden of [compact, trace(literal)]) {
      expect(compareTraces(golden, trace(literal)).problems).toEqual([]);
      for (const changed of [literal.replace('x', 'y'), literal.slice(0, -1) + '\ud801', literal + 'x', literal.slice(1), traceStringDigest(literal)]) {
        expect(compareTraces(golden, trace(changed)).problems[0]?.difference.path).toBe('$.replyPayloads.payload');
      }
    }
    const object = traceStringDigest(literal);
    await writeTraces(root, trace(object));
    const roundTrip = await readTraces(root, 'json');
    expect(compareTraces(roundTrip, trace(object)).problems).toEqual([]);
    expect(compareTraces(roundTrip, trace(literal)).problems).toHaveLength(1);
    await writeTraces(root, compact);
    expect(await readFile(join(root, suite + '.json'), 'utf8')).toBe(text);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('keeps wildcard and alias-binding text available to matching', () => {
  const wildcard = `${literal}[..]suffix`;
  const loose = decodeTraceTests(serializeTraceTests(file(wildcard)));
  expect(loose).toEqual(file(wildcard));
  expect(compareTraces(new Map([[suite, loose]]), trace(`${literal}replacement suffix`)).problems).toEqual([]);
  const { title } = file(literal);
  const anchored = { title: { ...title, tokenAnchors: [{ path: ['broadcasts'], slot: 0, kind: 'hex:8/lower' }] } };
  expect(decodeTraceTests(serializeTraceTests(anchored))).toEqual(anchored);
});

test('a 3,072-deep reply retains every value with bounded indentation', () => {
  let nested: Json = 'leaf';
  for (let i = 0; i < 3072; i++) nested = i % 2 ? { nested } : [nested];
  const tests = file(nested);
  const text = serializeTraceTests(tests);
  expect(text.length).toBeLessThan(24_000);
  expect(JSON.stringify(decodeTraceTests(text))).toBe(JSON.stringify(tests));
});

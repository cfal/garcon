import { expect, test } from 'bun:test';
import type { TerminalMetadata, TerminalOutputChunk, TerminalStreamServerMessage } from '../../../../common/terminal.js';
import type { TraceRecord } from '../trace-sink.js';
import type { FixtureTraceAlias } from '../trace-literals.js';
import { decodeTraceTests, serializeTraceTests } from '../trace-storage.js';
import { TRACE_STRING_LIMIT } from '../trace-string-digest.js';
import { traceGroup } from '../trace-unstable.js';
import { PROJECTION_VERSION } from '../chat-order.js';
import { compareTraces, groupTrace, mergeTraces, strictGolden, type Traces } from '../traces.js';
import type { Json } from '../wildcard.js';

const suite = 'integration-tests/tests/server/executor-terminals.test.ts';
const metadata: TerminalMetadata = {
  terminalId: 'term1', displaySequence: 1, title: null, initialWorkingDirectory: '/synthetic',
  processStatus: 'running', attachmentStatus: 'attached', createdAt: '{{timestamp}}', exitCode: null, latestOutputSequence: 0,
};

function attached(replay: TerminalOutputChunk[], terminal = metadata): TerminalStreamServerMessage {
  return {
    type: 'terminal-attached', attachmentId: 'attach1', replay,
    terminal: { ...terminal, latestOutputSequence: replay.at(-1)?.sequence ?? 0 },
  };
}

function output(sequence: number, data: string, terminalId = metadata.terminalId): TerminalStreamServerMessage {
  return { type: 'terminal-output', terminalId, attachmentId: 'attach1', sequence, data };
}

function status(latestOutputSequence: number, processStatus: TerminalMetadata['processStatus'] = 'running'): TerminalStreamServerMessage {
  return { type: 'terminal-status', attachmentId: 'attach1', terminal: { ...metadata, latestOutputSequence, processStatus } };
}

function traceWithAliases(fixtureAliases: readonly FixtureTraceAlias[], ...frames: TerminalStreamServerMessage[]) {
  const records = frames.map((frame, order): TraceRecord => ({
    test: 'terminal', order, socket: 1, stream: 'broadcasts', group: traceGroup(null, frame.type),
    value: JSON.parse(JSON.stringify(frame)) as Json,
    ...(frame.type === 'terminal-attached' ? { fixtureAliases } : {}),
  }));
  return new Map([[suite, groupTrace(records, true)]]);
}

function trace(...frames: TerminalStreamServerMessage[]) {
  return traceWithAliases([], ...frames);
}

const legacy = (sample: Traces) => mergeTraces([sample, sample]).golden;
const terminated: TerminalStreamServerMessage = { type: 'terminal-terminated', terminalId: 'term1', attachmentId: 'attach1' };

test('compares the same terminal bytes across replay and live output chunkings', () => {
  const original = trace(attached([]), output(1, '$ '), output(2, 'job \u2603\r\n'), status(2), terminated);
  const split = trace(attached([]), output(1, '$ '), output(2, 'job '), output(3, '\u2603\r\n'), status(3), terminated);
  const replay = trace(attached([{ sequence: 1, data: '$ ' }]), output(2, 'job '), output(3, '\u2603\r\n'), status(3), terminated);
  for (const variant of [split, replay]) {
    expect(compareTraces(legacy(original), variant).problems).toEqual([]);
    expect(compareTraces(original, variant).problems).toEqual([]);
  }
  const samples = [original, split, replay] as const;
  const recorded = strictGolden(samples, mergeTraces([...samples]).golden);
  expect(recorded.unstable).toEqual([]);
  expect(recorded.golden.get(suite)?.terminal).toMatchObject({
    projection: PROJECTION_VERSION,
    chatOrder: { terminal: { 1: { '["term1","attach1"]': [
      { type: 'terminal-attached', detail: [] },
      { type: 'terminal-output', detail: 1 },
      { type: 'terminal-output', detail: 2 },
    ] } } },
  });
  for (const variant of samples) expect(compareTraces(recorded.golden, variant).problems).toEqual([]);
  expect(original.get(suite)?.terminal).toMatchObject({ receiveOrder: { 1: [
    [null, 'terminal-attached', 'term1', 'running', 'attached'],
    [null, 'terminal-output', 'term1', 1],
    [null, 'terminal-output', 'term1', 2],
    [null, 'terminal-status', 'term1', 'running', 'attached'],
    [null, 'terminal-terminated', 'term1'],
  ] } });
  expect(original.get(suite)?.terminal).toMatchObject({
    broadcasts: { [traceGroup(null, 'terminal-status')]: { 1: [{ terminal: { outputByteOffset: 11 } }] } },
  });
});

test('compacted terminal data still compares exact bytes across chunkings', () => {
  const data = 'x'.repeat(TRACE_STRING_LIMIT + 1);
  const original = trace(attached([]), output(1, data), terminated);
  const text = serializeTraceTests(original.get(suite)!);
  const compact = new Map([[suite, decodeTraceTests(text)]]);
  expect(text).toContain('literalStringDigestPaths');
  const replay = (last: string) => trace(attached([{ sequence: 1, data: data.slice(1) }]), output(2, last), terminated);
  expect(compareTraces(compact, replay('x')).problems).toEqual([]);
  expect(compareTraces(compact, replay('y')).problems[0]?.difference.path).toEndWith('.output.data');
});

test('aliases registered terminal literals after joining chunks without changing other bytes', () => {
  const aliases = (cli: string, root: string, fence: string): FixtureTraceAlias[] => [
    { kind: 'cliExecutable', literal: cli, replacement: '{{cliExecutable1}}' },
    { kind: 'fixtureRoot', literal: root, replacement: '{{fixtureRoot1}}' },
    { kind: 'terminalFence', literal: fence, replacement: '{{terminalFence1}}' },
  ];
  const original = traceWithAliases(aliases("'/test/bun' '/project/main.ts'", '/test/first', 'fixture-fence-1'),
    attached([]), output(1, "'/test/bun' '/project/main.ts' --cwd /test/first/project\r\nfixture-fence-1\r\n"), status(1));
  const rust = traceWithAliases(aliases("'/test/bin/garcon-cli'", '/test/second', 'fixture-fence-2'),
    attached([{ sequence: 1, data: "'/test/bin/garcon" }]), output(2, "-cli' --cwd /test/sec"),
    output(3, 'ond/project\r\nfixture-fence-2\r\n'), status(3));
  expect(compareTraces(legacy(original), rust).problems).toEqual([]);
  expect(rust.get(suite)?.terminal).toMatchObject({
    broadcasts: { [traceGroup(null, 'terminal-attached')]: { 1: [
      { output: { data: '{{cliExecutable1}} --cwd {{fixtureRoot1}}/project\r\n{{terminalFence1}}\r\n' } },
    ] } },
  });
  const nearMiss = traceWithAliases(aliases('/test/cli', '/test/root', 'fixture-fence'),
    attached([]), output(1, '/test/cli-helper /test/root-other fixture-fence-with-suffix'));
  expect(nearMiss.get(suite)?.terminal).toMatchObject({
    broadcasts: { [traceGroup(null, 'terminal-attached')]: { 1: [
      { output: { data: '/test/cli-helper /test/root-other fixture-fence-with-suffix' } },
    ] } },
  });
});
test('rejects missing, duplicated, and reordered terminal byte ranges', () => {
  const original = trace(attached([]), output(1, 'a'), output(2, 'b'), output(3, 'c'));
  for (const frames of [
    [output(1, 'a'), output(3, 'c')],
    [output(1, 'a'), output(2, 'b'), output(2, 'b'), output(3, 'c')],
    [output(1, 'a'), output(3, 'c'), output(2, 'b')],
    [output(1, 'a'), output(2, 'c')],
    [output(1, 'b'), output(2, 'a'), output(3, 'c')],
  ]) {
    expect(compareTraces(original, trace(attached([]), ...frames)).problems).toHaveLength(1);
  }
});

test('does not free attach, termination, or takeover boundaries when coalescing bytes', () => {
  const prompt = output(1, '$ ');
  const takeover: TerminalStreamServerMessage = {
    type: 'terminal-taken-over', terminalId: 'term1', attachmentId: 'attach1', replacementClientId: 'other',
  };
  const replay: TerminalStreamServerMessage = {
    type: 'terminal-replay-batch', terminalId: 'term1', attachmentId: 'attach1', chunks: [{ sequence: 2, dataBase64: 'YQ==' }],
  };
  for (const candidate of [trace(prompt, attached([]), terminated), trace(attached([]), terminated, prompt)]) {
    expect(compareTraces(trace(attached([]), prompt, terminated), candidate).problems).toHaveLength(1);
  }
  expect(compareTraces(trace(attached([]), prompt, replay, takeover),
    trace(attached([]), prompt, takeover, replay)).problems).toHaveLength(1);
});

test('does not hide a discontinuous terminal sequence even when the bytes match', () => {
  const original = trace(attached([]), output(1, 'a'), output(2, 'bc'));
  const rust = trace(attached([]), output(1, 'a'), output(3, 'bc'));
  expect(compareTraces(legacy(original), rust).problems[0]?.difference.path).toContain('sequenceBreaks');
  expect(compareTraces(original, rust).problems[0]?.difference.path).toStartWith('$.chatOrder.terminal');
});

test('keeps terminal status payload differences after normalizing the output watermark', () => {
  const original = trace(attached([]), output(1, 'ab'), status(1));
  const rust = trace(attached([]), output(1, 'a'), output(2, 'b'), status(2, 'exited'));
  expect(compareTraces(legacy(original), rust).problems[0]?.difference.path).toContain('processStatus');
  const changedStatus = trace(attached([]), output(1, 'ab'), status(1, 'exited'));
  expect(compareTraces(original, changedStatus).problems[0]?.difference.path).toStartWith('$.chatOrder.terminalStatus');
});

test('does not merge output from different terminal ids or attachment episodes', () => {
  const another = attached([], { ...metadata, terminalId: 'term2', displaySequence: 2 });
  const first = [attached([]), another, output(1, 'a'), output(1, 'b', 'term2')];
  const repeat = { ...attached([]), attachmentId: 'attach2' };
  const original = trace(...first, repeat, { ...output(1, 'c'), attachmentId: 'attach2' });
  const rust = trace(...first, repeat, output(1, 'c'));
  expect(compareTraces(original, rust).problems).toHaveLength(1);
  expect(original.get(suite)?.terminal).toMatchObject({
    broadcasts: { [traceGroup(null, 'terminal-attached')]: { 1: [
      { output: { data: 'a' } }, { output: { data: 'b' } }, { output: { data: 'c' } },
    ] } },
  });
});

import { expect, test } from 'bun:test';
import type { TerminalMetadata, TerminalOutputChunk, TerminalStreamServerMessage } from '../../../../common/terminal.js';
import type { TraceRecord } from '../trace-sink.js';
import { traceGroup } from '../trace-unstable.js';
import { compareTraces, groupTrace } from '../traces.js';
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

function trace(...frames: TerminalStreamServerMessage[]) {
  const records = frames.map((frame, order): TraceRecord => ({
    test: 'terminal', order, socket: 1, stream: 'broadcasts', group: traceGroup(null, frame.type),
    value: JSON.parse(JSON.stringify(frame)) as Json,
  }));
  return new Map([[suite, groupTrace(records, true)]]);
}

test('compares the same terminal bytes across replay and live output chunkings', () => {
  const original = trace(attached([]), output(1, '$ '), output(2, 'job \u2603\r\n'), status(2));
  const rust = trace(attached([{ sequence: 1, data: '$ ' }]), output(2, 'job '), output(3, '\u2603\r\n'), status(3));
  expect(compareTraces(original, rust).problems).toEqual([]);
  expect(original.get(suite)?.terminal).toMatchObject({
    broadcasts: { [traceGroup(null, 'terminal-status')]: { 1: [{ terminal: { outputByteOffset: 11 } }] } },
  });
});

test('rejects missing, duplicated, and reordered terminal byte ranges', () => {
  const original = trace(attached([]), output(1, 'a'), output(2, 'b'), output(3, 'c'));
  for (const frames of [
    [output(1, 'a'), output(3, 'c')],
    [output(1, 'a'), output(2, 'b'), output(2, 'b'), output(3, 'c')],
    [output(1, 'a'), output(3, 'c'), output(2, 'b')],
  ]) {
    expect(compareTraces(original, trace(attached([]), ...frames)).problems).toHaveLength(1);
  }
});

test('does not hide a discontinuous terminal sequence even when the bytes match', () => {
  const original = trace(attached([]), output(1, 'a'), output(2, 'bc'));
  const rust = trace(attached([]), output(1, 'a'), output(3, 'bc'));
  expect(compareTraces(original, rust).problems[0]?.difference.path).toContain('sequenceBreaks');
});

test('keeps terminal status payload differences after normalizing the output watermark', () => {
  const original = trace(attached([]), output(1, 'ab'), status(1));
  const rust = trace(attached([]), output(1, 'a'), output(2, 'b'), status(2, 'exited'));
  expect(compareTraces(original, rust).problems[0]?.difference.path).toContain('processStatus');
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

import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { backendsForTrace, remoteBackendsForTrace } from '../../../integration-tests/support/execution-backend.js';
import { junitTestIdentity, parseJunit } from '../../compare-junit.js';
import originalOnlyTests from '../../suite-original-only.json';
import { PIN } from '../bun-version.js';
import { PROJECTION_VERSION } from '../chat-order.js';
import { compareTraces, formatTraceDifferences, groupTrace, mergeTraces, readTraces, recordStrictTraces, writeTraces,
  type ExcludedFrames, type Traces } from '../traces.js';
import { contractHeaders } from '../capture.js';
import { runSuite, suitesCli } from '../suites-cli.js';
import { originalTraceCensus } from '../suite-evidence-census.js';
import { originalOnlyTitle, type OriginalOnlyTest } from '../suite-outcomes.js';
import type { TraceRecord } from '../trace-sink.js';
import { namedTracePattern, tracesCli } from '../traces-cli.js';
import { CLAUDE_BACKGROUND_SETTLE_SUITE, CLAUDE_SCRIPTED_MODEL_SUITE, OPENCODE_SCRIPTED_MODEL_SUITE, PI_SCRIPTED_TOOLS_SUITE } from '../trace-literals.js';
import { RESTART_METADATA_REFRESH, traceGroup } from '../trace-unstable.js';
import type { Json } from '../wildcard.js';

test('selects one explicit reconnect direction only for a traced remote run', () => {
  const directions = ['remote-controller-dials', 'remote-executor-dials'] as const;
  expect(remoteBackendsForTrace({})).toEqual(directions);
  expect(remoteBackendsForTrace({ GARCON_TEST_TRACE_DIR: 'trace' })).toEqual(directions);
  for (const direction of directions) {
    expect(remoteBackendsForTrace({ GARCON_TEST_EXECUTION_BACKEND: direction })).toEqual(directions);
    expect(remoteBackendsForTrace({ GARCON_TEST_EXECUTION_BACKEND: direction, GARCON_TEST_TRACE_DIR: 'trace' })).toEqual([direction]);
  }
});

test('selects a traced fixture variant without changing untraced coverage', () => {
  const all = ['in-process', 'remote-controller-dials', 'remote-executor-dials'] as const;
  expect(backendsForTrace(all, { GARCON_TEST_EXECUTION_BACKEND: 'remote-controller-dials' })).toEqual(all);
  for (const backend of all) {
    const traced = { GARCON_TEST_EXECUTION_BACKEND: backend, GARCON_TEST_TRACE_DIR: 'trace' };
    expect(backendsForTrace(all, traced)).toEqual([backend]);
    expect(backendsForTrace(['remote-executor-dials'], traced)).toEqual(backend === 'remote-executor-dials' ? ['remote-executor-dials'] : []);
  }
});

test('records and compares both remote lanes without falling back to Local', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-trace-lanes-'));
  const suite = 'integration-tests/tests/server/lane-recording.test.ts';
  const group = traceGroup(null, 'lane-probe');
  const name = 'captures selected lane';
  const selected = join(root, 'selected');
  try {
    await mkdir(join(root, 'integration-tests/tests/server'), { recursive: true });
    await mkdir(join(root, 'parity'), { recursive: true });
    await mkdir(join(root, '.github/workflows'), { recursive: true });
    await writeFile(join(root, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(root, 'parity/known-differences.json'), '[]');
    await writeFile(join(root, 'parity/trace-unstable.json'), '[]');
    await writeFile(join(root, 'parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(root, 'parity/suite-trace-regressions.json'), '{"lanes":{}}');
    await writeFile(join(root, suite), `
import { expect, test } from 'bun:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
test(${JSON.stringify(name)}, async () => {
  const { GARCON_TEST_CONTROLLER: controller, GARCON_TEST_WORKER: worker, GARCON_TEST_RUST_CLI_BINARY: cli,
    GARCON_TEST_EXECUTION_BACKEND: lane, GARCON_TEST_TRACE_DIR: traces, GARCON_TEST_SUITE_LAUNCH_LOG: launches } = process.env;
  expect(worker).toBe(controller);
  expect(Boolean(cli)).toBe(controller === 'rust');
  await writeFile(${JSON.stringify(selected)}, lane!);
  await writeFile(launches!, 'controller:' + controller + '\\nworker:' + worker + '\\n');
  const trace = join(traces!, ${JSON.stringify(suite + '.jsonl')});
  await mkdir(dirname(trace), { recursive: true });
  await writeFile(trace, JSON.stringify({ test: ${JSON.stringify(name)}, order: 0, stream: 'broadcasts',
    socket: 1, group: ${JSON.stringify(group)}, value: { type: 'lane-probe', lane } }) + '\\n');
});`);
    for (const [lane, backend] of [['controller-dials', 'remote-controller-dials'], ['worker-dials', 'remote-executor-dials']]) {
      const out = join(root, 'parity/suite-traces', lane);
      expect(await tracesCli(['record', '--lane', lane, '--broadcasts-only', '--suite', suite, '--out', out], root)).toBe(0);
      const traces = await readTraces(out, 'json');
      expect(traces.get(suite)?.[name]).toMatchObject({ broadcasts: { [group]: { 1: [{ lane: backend }] } } });
      expect(await tracesCli(['replay', '--lane', lane, '--stack', 'rust,rust,rust', '--suite', suite, '--test', name], root)).toBe(0);
    }

    const comparison = ['--left', 'original,original,original', '--right', 'original,original,original', '--require-traces', suite];
    await rm(selected);
    expect(await suitesCli(['--lanes', 'controller-dials,local', ...comparison], root)).toBe(2);
    expect(await Bun.file(selected).exists()).toBe(false);
    const report = join(root, 'outcomes.md');
    expect(await suitesCli(['--lanes', 'controller-dials,worker-dials', '--report', report, ...comparison], root)).toBe(0);
    expect(await readFile(report, 'utf8')).toContain(`STACK EVIDENCE worker-dials ${suite}: paired=controller,worker`);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('strict suites report a trace with no stable original and still reject a real extra trace', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-strict-unstable-original-'));
  const suite = 'integration-tests/tests/server/unstable-original.test.ts';
  const name = 'unstable original';
  const reason = 'Synthetic ordering race in the original.';
  const extra = join(root, 'add-extra-trace');
  const out = join(root, 'parity/suite-traces/local');
  const report = join(root, 'outcomes.md');
  try {
    await mkdir(join(root, 'integration-tests/tests/server'), { recursive: true });
    await mkdir(join(root, 'parity'), { recursive: true });
    await mkdir(join(root, '.github/workflows'), { recursive: true });
    await writeFile(join(root, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(root, 'parity/known-differences.json'), '[]');
    await writeFile(join(root, 'parity/trace-unstable.json'), JSON.stringify([
      { lane: 'local', suite, test: name, path: '$.broadcasts', reason },
    ]));
    await writeFile(join(root, 'parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(root, 'parity/suite-trace-regressions.json'), '{"lanes":{}}');
    await writeFile(join(root, suite), `
import { test } from 'bun:test';
import { mkdir, writeFile } from 'node:fs/promises';
import { dirname, join } from 'node:path';
test(${JSON.stringify(name)}, async () => {
  const trace = join(process.env.GARCON_TEST_TRACE_DIR!, ${JSON.stringify(suite + '.jsonl')});
  await mkdir(dirname(trace), { recursive: true });
  await writeFile(process.env.GARCON_TEST_SUITE_LAUNCH_LOG!, 'controller:original\\n');
  const names = [${JSON.stringify(name)}];
  if (await Bun.file(${JSON.stringify(extra)}).exists()) names.push('undeclared trace');
  await writeFile(trace, names.map(test => JSON.stringify({
    test, order: 0, stream: 'broadcasts', socket: 1,
    group: ${JSON.stringify(traceGroup(null, 'test-event'))}, value: { type: 'test-event' },
  })).join('\\n') + '\\n');
});`);
    expect(await tracesCli(['record', '--broadcasts-only', '--suite', suite, '--out', out], root)).toBe(0);
    expect(await readTraces(out, 'json')).toEqual(new Map());
    const strict = ['--lanes', 'local', '--require-traces', '--report', report,
      '--left', 'original,original,original', '--right', 'original,original,original', suite];
    expect(await suitesCli(strict, root)).toBe(0);
    const passed = await readFile(report, 'utf8');
    expect(passed).toContain(`UNSTABLE ORIGINAL local ${suite} :: ${name}: ${reason}`);
    expect(passed).not.toContain('TRACE DIFFERS');
    expect(passed).not.toContain('TRACE REGRESSION');
    expect(passed).toContain('| local | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 1 | 1 |');
    await writeFile(extra, '');
    expect(await suitesCli(strict, root)).toBe(1);
    expect(await readFile(report, 'utf8')).toContain(`TRACE DIFFERS local ${suite} :: undeclared trace`);
    await writeTraces(out, new Map([[suite, { [name]: { broadcasts: {}, broadcastOrder: {} } }]]));
    expect(await tracesCli(['compare', out, join(root, 'raw'), '--broadcasts-only'], root)).toBe(2);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('suite and named replay report original-only trace titles without accepting original drift', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-original-only-traces-'));
  const file = 'tests/server/chat-activity-recovery.test.ts';
  const suite = `integration-tests/${file}`;
  const entries = (originalOnlyTests as readonly OriginalOnlyTest[]).filter(entry => entry.file === file);
  const titles = entries.map(originalOnlyTitle);
  const binary = join(root, 'garcon-server');
  const report = join(root, 'outcomes.md');
  const broken = join(root, 'break-original');
  const extra = join(root, 'capture-unrecorded');
  const group = traceGroup(null, 'fixture-frame');
  const baseline = { projection: PROJECTION_VERSION, chatOrder: {}, replyPayloads: {},
    broadcasts: { [group]: { 1: [{ type: 'fixture-frame', complete: true }] } } };
  const previous = process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
  try {
    await mkdir(join(root, 'integration-tests/tests/server'), { recursive: true });
    await mkdir(join(root, 'parity'), { recursive: true });
    await mkdir(join(root, '.github/workflows'), { recursive: true });
    await writeFile(join(root, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(root, 'parity/known-differences.json'), '[]');
    await writeFile(join(root, 'parity/trace-unstable.json'), '[]');
    await writeFile(join(root, 'parity/search-rebuild-progress.json'), '[]');
    await writeFile(join(root, 'parity/suite-trace-regressions.json'), '{"lanes":{}}');
    await writeFile(binary, '', { mode: 0o700 });
    for (const path of new Set(entries.map(entry => entry.nativeCounterpart))) {
      await mkdir(dirname(join(root, path)), { recursive: true });
      await writeFile(join(root, path), '');
    }
    expect(titles.length).toBeGreaterThan(0);
    const declarations = entries.map(entry => ({ name: entry.name, classname: entry.classname, title: originalOnlyTitle(entry) }));
    await writeFile(join(root, suite), `
import { describe, test } from 'bun:test';
import { appendFile, mkdir } from 'node:fs/promises';
import { dirname, join } from 'node:path';
const controller = process.env.GARCON_TEST_CONTROLLER;
async function capture(test, complete) {
  const file = join(process.env.GARCON_TEST_TRACE_DIR!, ${JSON.stringify(suite + '.jsonl')});
  await mkdir(dirname(file), { recursive: true });
  await appendFile(file, JSON.stringify({ test, order: 0, stream: 'broadcasts', socket: 1,
    group: ${JSON.stringify(group)}, value: { type: 'fixture-frame', complete } }) + '\\n');
  await appendFile(process.env.GARCON_TEST_SUITE_LAUNCH_LOG!, 'controller:' + controller + '\\n');
}
for (const entry of ${JSON.stringify(declarations)}) {
  const declare = () => test(entry.name, async () => {
    await capture(entry.title, controller === 'original' && !await Bun.file(${JSON.stringify(broken)}).exists());
    if (controller === 'rust') throw new Error('Bun preload not available');
  });
  if (entry.classname) describe(entry.classname, declare);
  else declare();
}
test('shared', () => capture('shared', true));
test('unrecorded', async () => {
  if (await Bun.file(${JSON.stringify(extra)}).exists()) await capture('unrecorded', true);
});
`);
    const goldens = Object.fromEntries([...titles, 'shared'].map(title => [title, baseline]));
    await writeTraces(join(root, 'parity/suite-traces/local'), new Map([[suite, goldens]]));
    process.env.GARCON_TEST_RUST_CONTROLLER_BINARY = binary;
    const compare = ['--lanes', 'local', '--require-traces', '--report', report,
      '--left', 'original,original,original', '--right', 'rust,original,original', suite];
    expect(await suitesCli(compare, root)).toBe(0);
    const first = await readFile(report, 'utf8');
    for (const [index, title] of titles.entries()) expect(first).toContain(
      `TRACE NOT COMPARED local ${suite} :: ${title} (right): not compared (original-only, counterpart: ${entries[index]!.nativeCounterpart})`,
    );
    expect(first).not.toContain('TRACE DIFFERS');
    const replay = ['replay', '--suite', suite, '--test', titles[0]!];
    expect(await tracesCli([...replay, '--stack', 'original,original,original'], root)).toBe(0);
    expect(await tracesCli([...replay, '--stack', 'rust,original,original'], root)).toBe(2);
    await writeFile(broken, '');
    expect(await suitesCli(compare, root)).toBe(1);
    expect(await readFile(report, 'utf8')).toContain(`TRACE DIFFERS local ${suite} :: ${titles[0]} (left)`);

    await writeTraces(join(root, 'parity/suite-traces/local'), new Map([[suite, { shared: baseline }]]));
    const commit = 'a'.repeat(40);
    const evidence = join(root, 'parity/evidence', commit, 'restart-crash-local-all-rust.md');
    expect(await suitesCli(['--lanes', 'local', '--evidence', commit, '--report', 'restart-crash-local-all-rust.md',
      '--left', 'original,original,original', '--right', 'rust,original,original', suite], root)).toBe(0);
    const evidenceText = await readFile(evidence, 'utf8');
    expect(evidenceText.split('\n').filter(line => line.startsWith(`TRACE NOT COMPARED local ${suite}`))).toEqual(
      titles.map((title, index) =>
        `TRACE NOT COMPARED local ${suite} :: ${title} (both sides): not compared (original-only, counterpart: ${entries[index]!.nativeCounterpart})`),
    );
    expect(evidenceText).not.toContain('TRACE DIFFERS');
    expect(await originalTraceCensus(root, commit, ['local'], [evidence])).toEqual({ complete: true,
      lines: ['TRACE CENSUS local: 1/1 strict goldens matched on original; 0 stale'] });

    await writeFile(extra, '');
    expect(await suitesCli(compare, root)).toBe(1);
    const undeclared = await readFile(report, 'utf8');
    for (const side of ['left', 'right']) expect(undeclared).toContain(`TRACE DIFFERS local ${suite} :: unrecorded (${side}) $`);
  } finally {
    if (previous === undefined) delete process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
    else process.env.GARCON_TEST_RUST_CONTROLLER_BINARY = previous;
    await rm(root, { recursive: true, force: true });
  }
});

test('records contract response headers without incidental headers', () => {
  expect(contractHeaders(new Headers({
    'X-Content-Type-Options': 'nosniff',
    'X-Garcon-Executor-Instance': 'fixture-instance',
    'X-Garcon-File-Revision': '7',
    'X-Garcon-File-List-Truncated': 'true',
    'X-Robots-Tag': 'noindex',
    'Referrer-Policy': 'no-referrer',
    'Link': '</canonical>; rel="canonical"',
    'X-Unrelated': 'ignored',
    'Content-Length': '12',
  }))).toEqual({
    'content-length': '12',
    'x-content-type-options': 'nosniff',
    'x-garcon-executor-instance': 'fixture-instance',
    'x-garcon-file-revision': '7',
    'x-garcon-file-list-truncated': 'true',
    'x-robots-tag': 'noindex',
    'referrer-policy': 'no-referrer',
    link: '</canonical>; rel="canonical"',
  });
});

test('orders HTTP and replies separately from arrival within each chat and event type', () => {
  expect(groupTrace([
    { test: 'example', order: 4, stream: 'broadcasts', group: 'chat-1 > changed', value: 'later' },
    { test: 'example', order: 1, stream: 'broadcasts', group: 'chat-1 > changed', value: 'earlier' },
    { test: 'example', order: 3, stream: 'broadcasts', group: 'chat-2 > changed', value: 'other chat' },
    { test: 'example', order: 2, stream: 'http', value: 'response' },
    { test: 'example', order: 0, stream: 'replies', value: 'reply' },
  ])).toEqual({
    example: {
      http: ['response'],
      replies: ['reply'],
      broadcasts: { 'chat-1 > changed': ['earlier', 'later'], 'chat-2 > changed': ['other chat'] },
    },
  });
});

test('normalizes only the Pi codemode header timing when projecting raw captures', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-pi-codemode-trace-'));
  const name = 'codemode result';
  const chatId = '{{chatId1}}';
  const group = traceGroup(chatId, 'chat-messages');
  const file = join(root, PI_SCRIPTED_TOOLS_SUITE + '.jsonl');
  const header = (seconds: string) => `Script completed\nWall time ${seconds} seconds\nOutput:\n`;
  const read = async (seconds: string, output = header('0.1'), toolId = 'execute') => {
    const record: TraceRecord = {
      test: name, order: 1, stream: 'broadcasts', group, socket: 1,
      value: {
        type: 'chat-messages', chatId, firstOrdinal: 6, lastOrdinal: 6,
        messages: [{ ordinal: 6, message: {
          type: 'tool-result', toolId, isError: false,
          content: { items: [{ type: 'text', text: header(seconds) }, { type: 'text', text: output }] },
        } }],
      },
    };
    const raw = JSON.stringify(record) + '\n';
    await writeFile(file, raw);
    const trace = await readTraces(root, 'jsonl', true);
    expect(await readFile(file, 'utf8')).toBe(raw);
    return trace;
  };
  try {
    await mkdir(dirname(file), { recursive: true });
    const baseline = await read('0.1');
    expect(baseline.get(PI_SCRIPTED_TOOLS_SUITE)?.[name]).toMatchObject({
      broadcasts: { [group]: { 1: [{ messages: [{ message: {
        content: { items: [{ text: header('{{piCodemodeWallTime}}') }, { text: header('0.1') }] },
      } }] }] } },
    });
    expect(compareTraces(baseline, await read('0.2')).problems).toEqual([]);
    expect(compareTraces(baseline, await read('0.2', header('0.2'))).problems[0]?.difference.path)
      .toEndWith('.messages[0].message.content.items[1].text');
    expect(compareTraces(await read('0.1', header('0.1'), 'another-tool'),
      await read('0.2', header('0.1'), 'another-tool')).problems[0]?.difference.path)
      .toEndWith('.messages[0].message.content.items[0].text');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('reprojects retained OpenCode queue and interrupt markers across streams', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-opencode-turn-trace-'));
  const suite = 'integration-tests/tests/server/opencode-scripted-queue.test.ts';
  const file = join(root, suite + '.jsonl');
  const queue = `SCRIPTED_OPENCODE_QUEUE_FIRST_${'a'.repeat(32)}`;
  const interrupt = `SCRIPTED_OPENCODE_INTERRUPT_SECOND_${'b'.repeat(32)}`;
  const name = 'replays the same marker';
  const raw = [
    { test: name, order: 1, stream: 'replies', socket: 1, request: '{{request1}}', value: { type: 'ws-pong', marker: queue } },
    { test: name, order: 2, stream: 'broadcasts', socket: 1, group: traceGroup(null, 'agent-run-failed'),
      value: { type: 'agent-run-failed', error: `${queue}: ${interrupt}` } },
  ].map(frame => JSON.stringify(frame)).join('\n') + '\n';
  try {
    await mkdir(dirname(file), { recursive: true });
    await writeFile(file, raw);
    const traces = await readTraces(root, 'jsonl', true);
    expect(traces.get(suite)?.[name]).toMatchObject({
      broadcasts: { [traceGroup(null, 'agent-run-failed')]: { 1: [
        { error: 'SCRIPTED_OPENCODE_QUEUE_FIRST_{{marker1}}: SCRIPTED_OPENCODE_INTERRUPT_SECOND_{{marker2}}' },
      ] } },
      replyPayloads: { 1: { '{{request1}}': [{ marker: 'SCRIPTED_OPENCODE_QUEUE_FIRST_{{marker1}}' }] } },
    });
    expect(await readFile(file, 'utf8')).toBe(raw);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('normalizes the Claude one-shot Cron clock without hiding a schedule or result change', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-claude-cron-'));
  const suite = CLAUDE_BACKGROUND_SETTLE_SUITE;
  const file = join(root, suite + '.jsonl');
  const read = async (time: string, cron = '0 9 1 1 *', result = 'Review fixture') => {
    const test = 'cron results';
    const rows = [
      `Scheduled one-shot task 0123abcd (${cron}). Next run: Jan 1 ${time}. Session-only (not written to disk).`,
      `0123abcd \u2014 ${cron} (one-shot) [session-only], next run Jan 1 ${time}: ${result}`,
    ].map((raw, index) => ({ ordinal: index + 1, message: { type: 'tool-result', content: { raw } } }));
    const frames: TraceRecord[] = [
      { test, order: 1, stream: 'broadcasts', socket: 1, group: traceGroup('chat', 'chat-messages'),
        value: { type: 'chat-messages', chatId: 'chat', firstOrdinal: 1, lastOrdinal: 2, messages: rows } },
      { test, order: 2, stream: 'replies', socket: 1, request: 'reload',
        value: { type: 'chat-reloaded', chatId: 'chat', messages: rows } },
    ];
    await writeFile(file, frames.map(frame => JSON.stringify(frame)).join('\n') + '\n');
    return readTraces(root, 'jsonl', true);
  };
  try {
    await mkdir(dirname(file), { recursive: true });
    const before = await read('8:59am');
    expect(compareTraces(before, await read('9:00am')).problems).toEqual([]);
    expect(compareTraces(before, await read('9:00am', '0 8 1 1 *')).problems).toHaveLength(1);
    expect(compareTraces(before, await read('9:00am', '0 9 1 1 *', 'Different output')).problems).toHaveLength(1);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('normalizes only the measured times in the Claude malformed-response error', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-claude-malformed-latency-'));
  const suite = CLAUDE_SCRIPTED_MODEL_SUITE;
  const file = join(root, suite + '.jsonl');
  const read = async (latency: number, last = 1, bytes = 857) => {
    const test = 'malformed response';
    const error = 'API Error: API returned an empty or malformed response (HTTP 200) \u2014 check for a proxy or gateway intercepting the request. '
      + `Response: ${bytes} bytes. This was the non-streaming retry, which failed with: no_events, StreamNoEventsError; 1 stream event received, first after ${latency} ms, none in the final ${last} ms.`;
    const frames: TraceRecord[] = [
      { test, order: 1, stream: 'broadcasts', socket: 1, group: traceGroup('chat', 'agent-run-failed'),
        value: { type: 'agent-run-failed', chatId: 'chat', error } },
      { test, order: 2, stream: 'broadcasts', socket: 1, group: traceGroup('chat', 'chat-messages'),
        value: { type: 'chat-messages', chatId: 'chat', firstOrdinal: 1, lastOrdinal: 1,
          messages: [{ ordinal: 1, message: { type: 'assistant-message', content: error } }] } },
    ];
    await writeFile(file, frames.map(frame => JSON.stringify(frame)).join('\n') + '\n');
    return readTraces(root, 'jsonl', true);
  };
  try {
    await mkdir(dirname(file), { recursive: true });
    const before = await read(9);
    expect(compareTraces(before, await read(10, 2)).problems).toEqual([]);
    expect(compareTraces(before, await read(10, 2, 900)).problems).toHaveLength(1);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('compares Claude task output paths across fixture temp roots and UIDs without re-recording', () => {
  const suite = CLAUDE_BACKGROUND_SETTLE_SUITE;
  const test = 'fixture task output paths';
  const sample = (root: string, uid: number, nonce: string, change?: 'text' | 'raw' | 'outputFile' | 'session' | 'task'): Traces => {
    const task = change === 'task' ? 'a123456789abcdef0' : 'a0123456789abcdef';
    const session = change === 'session' ? 'other-session' : '{{uuid}}';
    const outputFile = `{{fixture1}}/worker-home/tmp/claude-${uid}/${root}-garcon-integration-${nonce}-project/${session}/tasks/${task}.output`;
    const messages: Json[] = [{
      ordinal: 1,
      message: { type: 'tool-result', content: {
        items: [{ type: 'text', text: `Task output is ${change === 'text' ? 'missing' : 'available'} at: ${outputFile}.` }],
        toolUseResult: { outputFile: change === 'outputFile' ? outputFile.replace('-project/', '-another-project/') : outputFile },
      } },
    }, {
      ordinal: 2,
      message: { type: 'tool-result', content: {
        raw: `Command running in ${change === 'raw' ? 'foreground' : 'background'}. Output is being written to: ${outputFile}. Follow up.`,
      } },
    }];
    return new Map([[suite, groupTrace([
      { test, order: 1, stream: 'broadcasts', socket: 1, group: traceGroup('chat', 'chat-messages'),
        value: { type: 'chat-messages', chatId: 'chat', firstOrdinal: 1, lastOrdinal: 2, messages } },
      { test, order: 2, stream: 'replies', socket: 1, request: 'reload',
        value: { type: 'chat-reloaded', chatId: 'chat', messages } },
    ], true)]]);
  };
  const { golden, unstable } = recordStrictTraces([sample('-tmp', 1001, 'Abc123'), sample('-tmp', 1001, 'Def456')]);
  const stored = JSON.stringify(golden.get(suite)?.[test]);
  expect(unstable).toEqual([]);
  expect(stored).toContain('/claude-1001/-tmp-garcon-integration-{{token1}}-project');
  expect(stored).toContain('replyPayloads');
  expect(compareTraces(golden, sample('-home-build-tmp-vm.4', 2070, 'Vwx789')).problems).toEqual([]);
  for (const change of ['text', 'raw', 'outputFile', 'session', 'task'] as const) {
    expect(compareTraces(golden, sample('-home-build-tmp-vm.4', 2070, 'Vwx789', change)).problems).toHaveLength(1);
  }
  expect(JSON.stringify(golden.get(suite)?.[test])).toBe(stored);
});

test('compares slashless OpenCode patch result paths without dropping the file name or surrounding text', () => {
  const test = 'conditional apply_patch result';
  const result = (root: string) => `Success. Updated the following files:\nA ${root}{{fixture2}}/project/patch.txt`;
  const sample = (raw: string, suite = OPENCODE_SCRIPTED_MODEL_SUITE): Traces => new Map([[suite, groupTrace([
    { test, order: 1, stream: 'broadcasts', socket: 1, group: traceGroup('chat', 'chat-messages'),
      value: { type: 'chat-messages', chatId: 'chat', firstOrdinal: 1, lastOrdinal: 1, messages: [{
        ordinal: 1, message: { type: 'tool-result', isError: false, toolId: 'patch', content: { raw } },
      }] } },
  ], true)]]);
  const golden = sample(result('tmp'));
  const stored = JSON.stringify(golden.get(OPENCODE_SCRIPTED_MODEL_SUITE));
  expect(compareTraces(golden, sample(result('work'))).problems).toEqual([]);
  expect(compareTraces(golden, sample(result(''))).problems).toEqual([]);
  for (const changed of [
    result('work').replace('patch.txt', 'other.txt'),
    result('work').replace('{{fixture2}}', '{{fixture3}}'),
    result('work').replace('\nA ', '\nD '),
    result('work').replace('Updated', 'Checked'),
  ]) {
    expect(compareTraces(golden, sample(changed)).problems).toHaveLength(1);
  }
  expect(compareTraces(sample(result('tmp'), 'another-suite'), sample(result('work'), 'another-suite')).problems).toHaveLength(1);
  expect(JSON.stringify(golden.get(OPENCODE_SCRIPTED_MODEL_SUITE))).toBe(stored);
});

test('keeps the first bulk-ready snapshot when a socket receives it', () => {
  const group = traceGroup(null, 'executors-changed');
  const ready: TraceRecord = {
    test: 'startup', order: 0, socket: 1, stream: 'broadcasts', group,
    value: { type: 'executors-changed', executors: [
      { id: 'local', kind: 'local', bulk: null },
      { id: '{{uuid}}', kind: 'remote', label: 'Integration worker', direction: 'controller-connects',
        enabled: true, allowControllerCli: false, allowExecutorManagement: false,
        availability: 'ready', lastError: null, bulk: { availability: 'ready', lastError: null } },
    ] },
  };
  const excluded: ExcludedFrames = { restartMetadataRefresh: 0 };
  const startup = groupTrace([ready], true, excluded);
  expect(startup).toMatchObject({
    startup: { broadcasts: { [group]: { 1: [ready.value] } }, receiveOrder: { 1: [[null, 'executors-changed']] } },
  });
  expect(excluded.restartMetadataRefresh).toBe(0);
  const other: TraceRecord = {
    test: 'startup', order: 1, socket: 1, stream: 'broadcasts', group: traceGroup(null, 'settings-changed'),
    value: { type: 'settings-changed' },
  };
  const expected = new Map([['suite', groupTrace([ready, other], true)]]);
  const missing = new Map([['suite', groupTrace([other], true)]]);
  expect(compareTraces(expected, missing).problems).toHaveLength(1);
});

test('projects only the first workspace metadata repair refresh on a controller replacement socket', () => {
  const group = RESTART_METADATA_REFRESH.group;
  const refresh = (order: number, socket: number, afterControllerRestart?: true, reason = 'metadata-repaired'): TraceRecord => ({
    test: 'restart', order, socket, stream: 'broadcasts', group, afterControllerRestart,
    value: { type: 'chat-list-refresh-requested', chatId: null, reason },
  });
  const rows: TraceRecord = {
    test: 'restart', order: 5, socket: 2, stream: 'broadcasts',
    group: traceGroup('chat', 'chat-messages'), value: { type: 'chat-messages', chatId: 'chat' },
  };
  const firstStartup = refresh(0, 1);
  const firstRestart = refresh(1, 2, true);
  const secondOnSocket = refresh(2, 2, true);
  const laterRestart = refresh(3, 3, true);
  const otherRefresh = refresh(4, 4, true, 'other');
  const afterOther = refresh(6, 4, true);
  const ordinaryReconnect = refresh(7, 5);
  const excluded: ExcludedFrames = { restartMetadataRefresh: 0 };
  expect(groupTrace([firstStartup, firstRestart, secondOnSocket, laterRestart, otherRefresh, rows, afterOther, ordinaryReconnect], true, excluded)).toMatchObject({
    restart: {
      broadcasts: {
        [group]: { 1: [firstStartup.value], 2: [secondOnSocket.value], 4: [otherRefresh.value, afterOther.value], 5: [ordinaryReconnect.value] },
        [rows.group!]: { 2: [rows.value] },
      },
      broadcastOrder: { 2: { chat: [{ type: 'chat-messages' }] } },
      receiveOrder: {
        1: [[null, 'chat-list-refresh-requested', 'metadata-repaired']],
        2: [[null, 'chat-list-refresh-requested', 'metadata-repaired'], ['chat', 'chat-messages', null, null]],
        4: [[null, 'chat-list-refresh-requested', 'other'], [null, 'chat-list-refresh-requested', 'metadata-repaired']],
        5: [[null, 'chat-list-refresh-requested', 'metadata-repaired']],
      },
    },
  });
  expect(excluded.restartMetadataRefresh).toBe(2);
  const observed = new Map([['suite', groupTrace([firstRestart, rows], true)]]);
  const afterRefresh = new Map([['suite', groupTrace([rows], true)]]);
  expect(compareTraces(observed, afterRefresh).problems).toEqual([]);
});

test('keeps the initial disabled snapshot and subsequent search broadcasts', () => {
  const group = traceGroup(null, 'transcript-search-status');
  const frame = (order: number, phase: 'disabled' | 'ready'): TraceRecord => ({
    test: 'startup', order, socket: 1, stream: 'broadcasts', group,
    value: { type: 'transcript-search-status', status: {
      version: 1, phase, chats: { total: 0, indexed: 0, pending: 0, failed: 0, unindexed: 0 },
      queuedJobs: 0, backlogRows: 0, resync: null, activeChat: null, lastErrorCode: null, updatedAt: '{{timestamp}}',
    } },
  });
  const initial = frame(0, 'disabled');
  const ready = frame(1, 'ready');
  const disabled = frame(2, 'disabled');
  expect(groupTrace([initial, ready, disabled], true)).toMatchObject({
    startup: {
      broadcasts: { [group]: { 1: [initial.value, ready.value, disabled.value] } },
      receiveOrder: { 1: [
        [null, 'transcript-search-status', 'disabled'],
        [null, 'transcript-search-status', 'ready'],
        [null, 'transcript-search-status', 'disabled'],
      ] },
    },
  });
  const expected = new Map([['suite', groupTrace([initial, ready, disabled], true)]]);
  const missing = new Map([['suite', groupTrace([ready, disabled], true)]]);
  expect(compareTraces(expected, missing).problems).toHaveLength(1);
});

test('matches stable values and wildcards but reports order and shape differences', () => {
  const reports = (token: string, order: string[]): Traces => new Map([['scenario.test.ts', {
    'variable payload': { replies: [{ type: 'result', token }], http: [] },
    'ordered broadcasts': { broadcasts: { group: order } },
  }]]);
  const first = reports('abc123', ['first', 'second']);
  const second = reports('def456', ['second', 'first']);
  const { golden, problems, noise, unstableBroadcasts } = mergeTraces([first, second]);
  expect(noise).toEqual(['scenario.test.ts > variable payload at $.replies[0].token']);
  expect(problems).toHaveLength(0);
  expect(unstableBroadcasts).toHaveLength(1);
  expect(unstableBroadcasts[0]?.difference).toMatchObject({ path: '$.broadcasts.group[0]', kind: 'order' });
  const candidate = reports('def456', ['second', 'first']);
  expect(compareTraces(golden, candidate)).toEqual({ total: 2, problems: [], receiveOrder: [], freeFrameCounts: [], republications: [], acceptedRebuildProgress: [], stale: [], excludedBroadcasts: 1, excludedTests: 0, excludedPaths: 0, unstableOriginal: [] });
  const bad: Traces = new Map([['scenario.test.ts', {
    'variable payload': { http: [], replies: [] },
    'ordered broadcasts': { broadcasts: { group: ['second'], unexpected: ['new'] } },
  }]]);
  const result = compareTraces(golden, bad);
  expect(result.total).toBe(2);
  expect(formatTraceDifferences(result.problems)).toContain('| $.replies | length | 1 |');
  expect(result.problems[0]?.difference.path).toBe('$.broadcasts.unexpected');
});

test('refuses reordered HTTP exchanges instead of excluding them', () => {
  const fixture = (...http: string[]): Traces => new Map([['scenario.test.ts', { test: { http } }]]);
  const { problems, unstableBroadcasts } = mergeTraces([fixture('GET /first', 'GET /second'), fixture('GET /second', 'GET /first')]);
  expect(problems[0]?.difference).toMatchObject({ path: '$.http[0]', kind: 'order' });
  expect(unstableBroadcasts).toEqual([]);
});

test('uses later recordings to detect rare groups and applies only declared exclusions', () => {
  const suite = 'scenario.test.ts';
  const declaredGroup = traceGroup(null, 'startup');
  const rareGroup = traceGroup('chat', 'sometimes');
  const run = (status: number, broadcasts: Record<string, string[]>): Traces => new Map([[suite, {
    stable: { http: [{ status }], broadcasts },
    flaky: { http: [status] },
  }]]);
  const excluded = [{ suite, test: 'flaky', reason: 'test reason' }, { suite, chat: null, type: 'startup', reason: 'group reason' }];
  const { golden, problems, unstableBroadcasts } = mergeTraces([
    run(200, {}), run(200, { [declaredGroup]: ['startup'] }), run(200, { [rareGroup]: ['third run'] }),
  ], excluded);
  expect(problems).toEqual([]);
  expect(unstableBroadcasts[0]?.difference.kind).toBe('extra');
  expect(compareTraces(golden, run(200, { [rareGroup]: ['different'], [declaredGroup]: ['different'] }), [], excluded))
    .toEqual({ total: 1, problems: [], receiveOrder: [], freeFrameCounts: [], republications: [], acceptedRebuildProgress: [], stale: [], excludedTests: 1, excludedBroadcasts: 2, excludedPaths: 0, unstableOriginal: [] });
  expect(compareTraces(golden, run(201, {}), [], excluded).problems[0]?.difference.path).toBe('$.http[0].status');
});

test('excludes one unstable path, not its test, siblings, or the same path in another test', () => {
  const suite = 'scenario.test.ts';
  const row = (activityStatus: string | null, id = 'same') => ({ http: [{ body: { sessions: [{ activityStatus, id }] } }] });
  const run = (activity: string | null, id?: string, otherActivity: string | null = 'complete'): Traces =>
    new Map([[suite, { noisy: row(activity, id), other: row(otherActivity) }]]);
  const path = '$.http[0].body.sessions[0].activityStatus';
  const exclusions = [{ suite, test: 'noisy', path, reason: 'fixture activity race' }];
  expect(mergeTraces([run('complete'), run(null)]).problems[0]?.difference.path).toBe(path);
  const { golden, problems, noise } = mergeTraces([run('complete'), run(null)], exclusions);
  expect(problems).toEqual([]);
  expect(noise).toEqual([]);
  const matched = compareTraces(golden, run(null), [], exclusions);
  expect(matched).toMatchObject({ total: 2, problems: [], excludedTests: 0, excludedPaths: 1 });
  expect(compareTraces(golden, run(null, 'wrong'), [], exclusions).problems[0]?.difference.path)
    .toBe('$.http[0].body.sessions[0].id');
  expect(compareTraces(golden, run(null, 'same', null), [], exclusions).problems[0]).toMatchObject({
    test: 'other', difference: { path },
  });
});

test('the opt-in client writes one named trace with HTTP, replies and attributed broadcasts', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'parity-trace-fixture-'));
  const repoRoot = resolve(import.meta.dir, '../../..');
  const suite = 'parity/src/__tests__/fixtures/trace-demo.suite.ts';
  try {
    const run = Bun.spawn([process.execPath, 'test', `./${suite}`], {
      cwd: repoRoot,
      env: { ...process.env, TZ: 'UTC', GARCON_TEST_TRACE_DIR: directory },
      stdout: 'inherit',
      stderr: 'inherit',
    });
    expect(await run.exited).toBe(0);
    const traces = await readTraces(directory, 'jsonl');
    expect([...traces.keys()]).toEqual([suite]);
    const ordered = await readTraces(directory, 'jsonl', true);
    expect(ordered.get(suite)?.['names a top-level test and captures both client transports']).toMatchObject({
      receiveOrder: { 1: [[null, 'ws-pong'], ['1234567890123456', 'chat-title-updated']] },
    });
    expect(traces.get(suite)?.['names a top-level test and captures both client transports']).toEqual({
      http: [{
        request: { method: 'POST', path: '/sample?foo=bar' },
        status: 201,
        headers: expect.objectContaining({ 'x-content-type-options': 'nosniff' }),
        requestBody: { kind: 'json', value: { body: 'request' } },
        body: { kind: 'json', value: { echoed: { body: 'request' } } },
      }],
      replies: [expect.objectContaining({ type: 'ws-pong', clientRequestId: '{{uuid}}' })],
      broadcasts: {
        '["1234567890123456","chat-title-updated"]': [expect.objectContaining({ title: 'Synthetic', clientRequestId: 'an-http-command' })],
      },
    });
    expect(traces.get(suite)?.['assigns placeholders in exchange order rather than callback order']).toMatchObject({
      http: [
        { request: { path: '/first' }, body: { value: { chatId: '{{chatId1}}', url: 'http://{{loopback}}:{{port1}}' } } },
        { request: { path: '/second' }, body: { value: { chatId: '{{chatId2}}', url: 'http://{{loopback}}:{{port2}}' } } },
      ],
      broadcasts: { '["{{chatId2}}","changed"]': [{ type: 'changed', chatId: '{{chatId2}}' }] },
    });
    expect(traces.get(suite)).toMatchObject({
      'normalizes only the random suffix of scripted model markers': {
        broadcasts: { '[null,"scripted-markers"]': [{
          markers: [
            'SCRIPTED_OPENCODE_COMPACTION_PROMPT_{{marker}}',
            'SCRIPTED_OPENCODE_COMPACTION_SUMMARY_{{marker}}',
            'SCRIPTED_CLAUDE_ANSWER_{{marker}}',
            `SCRIPTED_OPENCODE_COMPACTION_PROMPT_${'d'.repeat(31)}`,
            'SCRIPTED_CODEX_ESCALATE_FIRST_{{marker1}}',
            'SCRIPTED_OPENCODE_PERMISSION_QUESTION_{{marker2}}',
            'SCRIPTED_PI_INTERRUPT_PROMPT_{{marker3}}',
            'SCRIPTED_PI_STEER_STOP_INPUT_{{marker4}}',
            'SCRIPTED_PI_INTERRUPT_PROMPT_{{marker5}}',
            'SCRIPTED_PI_INTERRUPT_PROMPT_{{marker3}}',
            'SCRIPTED_PI_PERSIST_SEARCHABLE_{{marker6}}',
            `SCRIPTED_PI_SEARCH_PROMPT_${'e'.repeat(31)}`,
            'SCRIPTED_PI_FAILURES_HTTP500_PROMPT_{{marker7}}',
            'SCRIPTED_OPENCODE_QUEUE_FIRST_{{marker8}}',
            'SCRIPTED_OPENCODE_INTERRUPT_SECOND_{{marker9}}',
            'SCRIPTED_OPENCODE_QUEUE_FIRST_{{marker8}}',
          ],
        }] },
      },
      'aliases only the fixture literals registered for this trace': {
        broadcasts: { '[null,"fixture-literals"]': [{
          tool: { command: '{{cliExecutable1}} --config {{fixtureRoot1}}/config --watch {{terminalFence1}}' },
          forms: ['{{cliExecutable1}}', '{{cliExecutable2}}', '{{cliExecutable3}}', "'{{cliExecutable3}}'"],
          nearMisses: ['/test/fixture-root-other/config', 'synthetic-fence-other', "'/project/cli.ts-helper' list"],
        }] },
      },
    });
    const dates = { utc: '{{today}}', fixtureLocal: '{{today}}', other: '2026-12-02' };
    expect(traces.get(suite)?.['normalizes dates in the fixture server zone']).toMatchObject({
      http: [{ body: { value: dates } }],
      broadcasts: { '[null,"fixture-dates"]': [{ type: 'fixture-dates', ...dates }] },
    });
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('names traces under conditional and parameterized describes', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'parity-trace-fixture-'));
  const repoRoot = resolve(import.meta.dir, '../../..');
  const suite = 'parity/src/__tests__/fixtures/trace-describe.suite.ts';
  try {
    const report = join(directory, 'outcomes.xml');
    const run = Bun.spawn([process.execPath, 'test', '--reporter=junit', `--reporter-outfile=${report}`, `./${suite}`], {
      cwd: repoRoot,
      env: { ...process.env, GARCON_TEST_TRACE_DIR: directory },
      stdout: 'ignore',
      stderr: 'pipe',
    });
    const [code, error] = await Promise.all([run.exited, new Response(run.stderr).text()]);
    expect({ code, error }).toMatchObject({ code: 0 });
    const traces = await readTraces(directory, 'jsonl');
    const names = Object.keys(traces.get(suite) ?? {}).sort();
    expect(names).toEqual([
      'if > same',
      'properties > permission=false (one %s)',
      'properties > permission=true (two)',
      'properties > unresolved $missing first',
      'properties > unresolved $missing second',
      'repeated > same %s',
      'row first > skipIf > same',
      'row second > skipIf > same',
      'specifiers > 0 first 2 3.5 %j %%',
      'specifiers > 1 %s %i 4 %j %%',
      'todoIf > same',
    ]);
    const repeated = (await Bun.file(join(directory, `${suite}.jsonl`)).text()).trimEnd().split('\n')
      .map(line => JSON.parse(line)).filter(row => row.test === 'repeated > same %s');
    expect(repeated.map(({ occurrence, order }) => [occurrence, order])).toEqual([[1, 0], [2, 0]]);
    // Bun writes nested describe paths in another order, so only single-level describes share a label.
    const parameterized = /^(?:properties|specifiers) > /;
    const junitNames = [...parseJunit(await Bun.file(report).text()).keys()]
      .map(key => junitTestIdentity(key).slice(1).filter(Boolean).join(' > '))
      .filter(name => parameterized.test(name));
    expect(junitNames.sort()).toEqual(names.filter(name => parameterized.test(name)));
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('a replay pattern selects exactly the named trace as Bun filters titles', async () => {
  const repoRoot = resolve(import.meta.dir, '../../..');
  const suite = 'parity/src/__tests__/fixtures/trace-describe.suite.ts';
  // Bun lists a nested describe path innermost first in JUnit, so the title segments are compared as a set.
  const segments = (label: string) => label.split(' > ').sort();
  for (const name of ['properties > permission=true (two)', 'properties > unresolved $missing second', 'row second > skipIf > same']) {
    const directory = await mkdtemp(join(tmpdir(), 'parity-trace-fixture-'));
    try {
      const run = await runSuite(repoRoot, suite, join(directory, 'selected.xml'),
        { ...process.env, GARCON_TEST_TRACE_DIR: directory }, undefined, namedTracePattern(name));
      expect(run.error).toBeUndefined();
      const passed = [...run.outcomes].filter(([, group]) => group.includes('pass'))
        .map(([key]) => junitTestIdentity(key).slice(1).filter(Boolean).join(' > '));
      expect(passed.map(segments)).toEqual([segments(name)]);
      expect(Object.keys((await readTraces(directory, 'jsonl', true)).get(suite) ?? {})).toEqual([name]);
    } finally {
      await rm(directory, { recursive: true, force: true });
    }
  }
});

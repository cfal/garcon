import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { backendsForTrace, remoteBackendsForTrace } from '../../../../integration-tests/support/execution-backend.js';
import { junitTestIdentity, parseJunit } from '../../compare-junit.js';
import originalOnlyTests from '../../suite-original-only.json';
import { PIN } from '../bun-version.js';
import { STARTUP_EXECUTOR_BULK_READY, compareTraces, formatTraceDifferences, groupTrace, mergeTraces, readTraces, writeTraces, type ExcludedFrames, type Traces } from '../traces.js';
import { contractHeaders } from '../capture.js';
import { runSuite, suitesCli } from '../suites-cli.js';
import { originalOnlyTitle, type OriginalOnlyTest } from '../suite-outcomes.js';
import type { TraceRecord } from '../trace-sink.js';
import { namedTracePattern, tracesCli } from '../traces-cli.js';
import { RESTART_METADATA_REFRESH, STARTUP_SEARCH_STATUS, traceGroup } from '../trace-unstable.js';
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
    await mkdir(join(root, 'rust/parity'), { recursive: true });
    await mkdir(join(root, '.github/workflows'), { recursive: true });
    await writeFile(join(root, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(root, 'rust/parity/known-differences.json'), '[]');
    await writeFile(join(root, 'rust/parity/trace-unstable.json'), '[]');
    await writeFile(join(root, 'rust/parity/suite-trace-regressions.json'), '{"lanes":{}}');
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
      const out = join(root, 'rust/parity/suite-traces', lane);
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
  const out = join(root, 'rust/parity/suite-traces/local');
  const report = join(root, 'outcomes.md');
  try {
    await mkdir(join(root, 'integration-tests/tests/server'), { recursive: true });
    await mkdir(join(root, 'rust/parity'), { recursive: true });
    await mkdir(join(root, '.github/workflows'), { recursive: true });
    await writeFile(join(root, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(root, 'rust/parity/known-differences.json'), '[]');
    await writeFile(join(root, 'rust/parity/trace-unstable.json'), JSON.stringify([
      { lane: 'local', suite, test: name, path: '$.broadcasts', reason },
    ]));
    await writeFile(join(root, 'rust/parity/suite-trace-regressions.json'), '{"lanes":{}}');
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
  const group = traceGroup(null, 'fixture-frame');
  const baseline = { broadcasts: { [group]: { 1: [{ type: 'fixture-frame', complete: true }] } }, broadcastOrder: {} };
  const previous = process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
  try {
    await mkdir(join(root, 'integration-tests/tests/server'), { recursive: true });
    await mkdir(join(root, 'rust/parity'), { recursive: true });
    await mkdir(join(root, '.github/workflows'), { recursive: true });
    await writeFile(join(root, PIN), `bun-version: ${Bun.version}\n`);
    await writeFile(join(root, 'rust/parity/known-differences.json'), '[]');
    await writeFile(join(root, 'rust/parity/trace-unstable.json'), '[]');
    await writeFile(join(root, 'rust/parity/suite-trace-regressions.json'), '{"lanes":{}}');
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
`);
    const goldens = Object.fromEntries([...titles, 'shared'].map(title => [title, baseline]));
    await writeTraces(join(root, 'rust/parity/suite-traces/local'), new Map([[suite, goldens]]));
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

const bulkReady = STARTUP_EXECUTOR_BULK_READY.group;

function executorChange(order: number, socket = 1, direction = 'controller-connects', label = 'Integration worker', cliGrant = false): TraceRecord {
  return {
    test: 'startup', order, socket, stream: 'broadcasts', group: bulkReady,
    value: { type: 'executors-changed', executors: [
      { id: 'local', kind: 'local', bulk: null },
      { id: '{{uuid}}', kind: 'remote', label, direction, enabled: true,
        allowControllerCli: cliGrant, allowExecutorManagement: false, availability: 'ready', lastError: null,
        bulk: { availability: 'ready', lastError: null } },
    ] },
  };
}

test('omits the attach-time bulk-ready executor frame on either remote lane, never on Local', () => {
  for (const [lane, direction] of [['controller-dials', 'controller-connects'], ['worker-dials', 'executor-connects']] as const) {
    const frame = executorChange(0, 1, direction);
    const excluded: ExcludedFrames = { startupSearchStatus: 0 };
    expect(groupTrace([frame], true, excluded, lane)).toMatchObject({ startup: { broadcasts: {}, broadcastOrder: {}, receiveOrder: {} } });
    expect(excluded.startupExecutorBulkReady).toBe(1);
    expect(groupTrace([frame], true)).toMatchObject({ startup: { broadcasts: { [bulkReady]: { 1: [frame.value] } } } });
  }
});

test('does not omit an executor frame when no such frame arrived', () => {
  const excluded: ExcludedFrames = { startupSearchStatus: 0, startupExecutorBulkReady: 0 };
  const group = traceGroup(null, 'settings-changed');
  const value = { type: 'settings-changed' };
  expect(groupTrace([{ test: 'startup', order: 0, stream: 'broadcasts', group, value }], true, excluded, 'controller-dials')).toMatchObject({
    startup: { broadcasts: { [group]: { 1: [value] } }, broadcastOrder: {}, receiveOrder: { 1: [[null, 'settings-changed']] } },
  });
  expect(excluded.startupExecutorBulkReady).toBe(0);
});

test('omits at most one bulk-ready executor frame across sockets', () => {
  const frame = executorChange(0);
  const excluded: ExcludedFrames = { startupSearchStatus: 0 };
  expect(groupTrace([frame, executorChange(1), executorChange(2, 2)], true, excluded, 'controller-dials')).toMatchObject({
    startup: { broadcasts: { [bulkReady]: { 1: [frame.value], 2: [frame.value] } }, broadcastOrder: {},
      receiveOrder: { 1: [[null, 'executors-changed']], 2: [[null, 'executors-changed']] } },
  });
  expect(excluded.startupExecutorBulkReady).toBe(1);
});

test('keeps bulk recovery on a new socket after another socket observed a flap', () => {
  const flap: TraceRecord = {
    test: 'startup', order: 0, socket: 1, stream: 'broadcasts', group: bulkReady,
    value: { type: 'executors-changed', executors: [{ id: '{{uuid}}', bulk: { availability: 'offline' } }] },
  };
  const recovered = executorChange(1, 2);
  const excluded: ExcludedFrames = { startupSearchStatus: 0, startupExecutorBulkReady: 0 };
  expect(groupTrace([flap, recovered], true, excluded, 'controller-dials')).toMatchObject({
    startup: { broadcasts: { [bulkReady]: { 1: [flap.value], 2: [recovered.value] } }, broadcastOrder: {},
      receiveOrder: { 1: [[null, 'executors-changed']], 2: [[null, 'executors-changed']] } },
  });
  expect(excluded.startupExecutorBulkReady).toBe(0);
});

test('keeps different executor payloads and later executor frames', () => {
  const other = executorChange(0, 1, 'controller-connects', 'Renamed worker');
  const ready = executorChange(1);
  const chat = '1234567890123456';
  const chatFrame: TraceRecord = {
    test: 'startup', order: 2, socket: 2, stream: 'broadcasts', group: traceGroup(chat, 'chat-messages'),
    value: { type: 'chat-messages', chatId: chat },
  };
  const late = executorChange(3, 2);
  const excluded: ExcludedFrames = { startupSearchStatus: 0, startupExecutorBulkReady: 0 };
  expect(groupTrace([other, ready, chatFrame, late], true, excluded, 'controller-dials')).toMatchObject({
    startup: { broadcasts: { [bulkReady]: { 1: [other.value, ready.value], 2: [late.value] } } },
  });
  expect(excluded.startupExecutorBulkReady).toBe(0);
});

test('keeps the CLI grant mutation and subsequent bulk-ready snapshots on reattach', () => {
  const mutation: TraceRecord = {
    test: 'startup', order: 0, socket: 1, stream: 'http', value: {
      request: { method: 'PATCH', path: '/api/v1/executors/{{uuid}}' }, status: 200,
      requestBody: { kind: 'json', value: { allowControllerCli: true } },
    },
  };
  const changed = executorChange(1, 1, 'executor-connects', 'Integration worker', true);
  const restarted = executorChange(2, 2, 'executor-connects', 'Integration worker', true);
  const excluded: ExcludedFrames = { startupSearchStatus: 0, startupExecutorBulkReady: 0 };
  expect(groupTrace([mutation, changed, restarted, { ...restarted, order: 3 }], true, excluded, 'worker-dials')).toMatchObject({
    startup: { broadcasts: { [bulkReady]: { 1: [changed.value], 2: [restarted.value, restarted.value] } }, broadcastOrder: {},
      receiveOrder: { 1: [[null, 'executors-changed']], 2: [[null, 'executors-changed'], [null, 'executors-changed']] } },
  });
  expect(excluded.startupExecutorBulkReady).toBe(0);
});

test('an executor mutation without a socket does not close the first socket startup window', () => {
  const mutation: TraceRecord = {
    test: 'startup', order: 0, stream: 'http', value: {
      request: { method: 'PATCH', path: '/api/v1/executors/{{uuid}}' }, status: 200,
      requestBody: { kind: 'json', value: { allowControllerCli: true } },
    },
  };
  const ready = executorChange(1, 1, 'controller-connects', 'Integration worker', true);
  const excluded: ExcludedFrames = { startupSearchStatus: 0 };
  expect(groupTrace([mutation, ready, { ...ready, order: 2 }], true, excluded, 'controller-dials')).toMatchObject({
    startup: { broadcasts: { [bulkReady]: { 1: [ready.value] } }, broadcastOrder: {}, receiveOrder: { 1: [[null, 'executors-changed']] } },
  });
  expect(excluded.startupExecutorBulkReady).toBe(1);
});

test.each(['local', 'worker-dials'] as const)('projects only index-zero metadata repair refreshes after restart on %s', lane => {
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
  const excluded: ExcludedFrames = { startupSearchStatus: 0 };
  expect(groupTrace([firstStartup, firstRestart, secondOnSocket, laterRestart, otherRefresh, rows, afterOther, ordinaryReconnect], true, excluded, lane)).toMatchObject({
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
});

test('leaves out the startup search status frame and keeps every later search status in order', () => {
  const search = STARTUP_SEARCH_STATUS.group;
  const chat = traceGroup('1234567890123456', 'chat-messages');
  const status = (phase: string, total = 0): Json => ({
    type: 'transcript-search-status', status: {
      version: 1, phase, chats: { total, indexed: 0, pending: 0, failed: 0, unindexed: 0 },
      queuedJobs: 0, backlogRows: 0, resync: null, activeChat: null, lastErrorCode: null, updatedAt: '{{timestamp}}',
    },
  });
  const exchange = (path: string, features?: Json): Json => ({
    request: { method: features ? 'PUT' : 'GET', path }, status: 200, headers: {},
    ...(features ? { requestBody: { kind: 'json', value: { features } } } : {}),
  });
  const disable = exchange('/api/v1/app/settings', { transcriptSearch: { enabled: false } });
  const records: TraceRecord[] = [
    { test: 'one', order: 0, stream: 'broadcasts', group: search, socket: 1, value: status('disabled') },
    { test: 'one', order: 1, stream: 'http', socket: 1, value: disable },
    { test: 'one', order: 2, stream: 'broadcasts', group: search, socket: 1, value: status('disabled') },
    // A late socket whose first status answers its own settings update keeps that status.
    { test: 'one', order: 3, stream: 'http', socket: 2, value: disable },
    { test: 'one', order: 4, stream: 'broadcasts', group: search, socket: 2, value: status('disabled') },
    // An unrelated settings update and a search read publish nothing, so the next status is the startup frame.
    { test: 'one', order: 5, stream: 'http', socket: 3, value: exchange('/api/v1/app/settings', { agentCommands: {} }) },
    { test: 'one', order: 6, stream: 'http', socket: 3, value: exchange('/api/v1/chats/search/status') },
    { test: 'one', order: 7, stream: 'broadcasts', group: search, socket: 3, value: status('disabled') },
    { test: 'one', order: 8, stream: 'broadcasts', group: search, socket: 4, value: status('ready') },
    { test: 'one', order: 9, stream: 'broadcasts', group: search, socket: 4, value: status('disabled') },
    { test: 'two', order: 10, stream: 'broadcasts', group: search, socket: 1, value: status('disabled') },
    { test: 'two', order: 11, stream: 'broadcasts', group: chat, socket: 1, value: { type: 'chat-messages' } },
    { test: 'two', order: 12, stream: 'broadcasts', group: search, socket: 2, value: status('disabled', 1) },
    { test: 'two', order: 13, stream: 'broadcasts', group: search, socket: 2, value: status('disabled') },
    { test: 'three', order: 14, stream: 'broadcasts', group: search, value: status('disabled') },
    { test: 'four', order: 15, stream: 'http', value: {
      request: { method: 'POST', path: '/api/v1/chats/search/rebuild' }, status: 200,
    } },
    { test: 'four', order: 16, stream: 'broadcasts', group: search, value: status('disabled') },
  ];
  const excluded = { startupSearchStatus: 0 };
  expect(groupTrace(records, true, excluded)).toMatchObject({
    one: {
      broadcasts: { [search]: { 1: [status('disabled')], 2: [status('disabled')], 4: [status('ready'), status('disabled')] } },
      broadcastOrder: {},
      receiveOrder: {
        1: [[null, 'transcript-search-status', 'disabled']],
        2: [[null, 'transcript-search-status', 'disabled']],
        4: [[null, 'transcript-search-status', 'ready'], [null, 'transcript-search-status', 'disabled']],
      },
    },
    two: {
      broadcasts: { [chat]: { 1: [{ type: 'chat-messages' }] }, [search]: { 2: [status('disabled', 1), status('disabled')] } },
      broadcastOrder: { 1: { 1234567890123456: [{ type: 'chat-messages' }] } },
      receiveOrder: {
        1: [['1234567890123456', 'chat-messages', null, null]],
        2: [[null, 'transcript-search-status', 'disabled'], [null, 'transcript-search-status', 'disabled']],
      },
    },
    three: { broadcasts: {}, broadcastOrder: {}, receiveOrder: {} },
    four: { broadcasts: { [search]: { 1: [status('disabled')] } }, broadcastOrder: {},
      receiveOrder: { 1: [[null, 'transcript-search-status', 'disabled']] } },
  });
  expect(excluded.startupSearchStatus).toBe(4);
  const full = groupTrace(records) as Record<string, { http: Json[]; broadcasts: Record<string, Json[]> }>;
  expect(full.one?.broadcasts[search]).toEqual([status('disabled'), status('disabled'), status('ready'), status('disabled')]);
  expect(full.one?.http).toHaveLength(4);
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
  expect(compareTraces(golden, candidate)).toEqual({ total: 2, problems: [], receiveOrder: [], freeFrameCounts: [], republications: [], excludedBroadcasts: 1, excludedTests: 0, excludedPaths: 0, unstableOriginal: [] });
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
    .toEqual({ total: 1, problems: [], receiveOrder: [], freeFrameCounts: [], republications: [], excludedTests: 1, excludedBroadcasts: 2, excludedPaths: 0, unstableOriginal: [] });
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
  const repoRoot = resolve(import.meta.dir, '../../../..');
  const suite = 'rust/parity/src/__tests__/fixtures/trace-demo.suite.ts';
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
  const repoRoot = resolve(import.meta.dir, '../../../..');
  const suite = 'rust/parity/src/__tests__/fixtures/trace-describe.suite.ts';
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
      'row first > skipIf > same',
      'row second > skipIf > same',
      'specifiers > 0 first 2 3.5 %j %%',
      'specifiers > 1 %s %i 4 %j %%',
      'todoIf > same',
    ]);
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
  const repoRoot = resolve(import.meta.dir, '../../../..');
  const suite = 'rust/parity/src/__tests__/fixtures/trace-describe.suite.ts';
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

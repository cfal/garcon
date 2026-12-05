import { expect, test } from 'bun:test';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { parseJunit } from '../../compare-junit.js';
import { auditCapturedFrames, auditHttpPayload, auditLane } from '../audit-recording-field-removal.js';
import { checkRecordingRemoval, parseRemovalSpec, type RemovalInventory, type RemovalSpec } from '../check-recording-field-removal.js';
import { PROJECTION_VERSION } from '../chat-order.js';
import { reverseRecordingRemoval } from '../reverse-recording-field-removal.js';
import type { Scenario } from '../scenario.js';
import { traceRepeatEvidence } from '../trace-occurrences.js';
import { serializeTraceTests } from '../trace-storage.js';
import { readRawCaptureEvidence } from '../traces.js';
import { expandTraps } from '../traps.js';
import type { Json } from '../wildcard.js';

const group = '[null,"snapshot"]';
const other = '[null,"other"]';
const framing = 'parity/suite-traces/local/integration-tests/tests/server/sample.test.ts.json';
const untouched = 'parity/suite-traces/worker-dials/integration-tests/tests/server/other.test.ts.json';
const scenario = 'parity/golden/sample.json';
const scenarioDef = 'parity/scenarios/sample.json';
const policy = 'parity/trace-unstable.json';
const spec = parseRemovalSpec({
  frames: [{ chat: null, type: 'snapshot', field: ['snapshot', 'derived'] }],
  responses: [{ method: 'GET', path: '/example', status: 200, field: ['nested', 'derived'] }],
});
const payload = (value: number, keep: boolean): Json => ({ type: 'snapshot', snapshot: { value, ...(keep ? { derived: null } : {}) } });
function suite(keep: boolean) {
  return {
    named: {
      projection: PROJECTION_VERSION,
      broadcasts: {
        [group]: { '1': [payload(1, keep), payload(2, keep)] },
        [other]: { '1': [{ type: 'other', derived: true, note: 'fixed[..]' }] },
      },
      chatOrder: {},
      broadcastOrder: {},
      replyPayloads: {},
      receiveOrder: { '1': [[null, 'snapshot'], [null, 'other'], [null, 'snapshot']] },
    },
    sibling: { broadcasts: {} },
  };
}

function responses(keep: boolean) {
  return {
    scenario: 'sample',
    cases: [200, 201, 0].map(status => ({
      name: status === 0 ? 'disk-snapshot' : String(status), expected: { request: { method: 'GET', path: '/example' }, status,
        headers: { 'content-type': 'application/json' },
        body: { kind: 'json', value: { nested: { ...(keep || status !== 200 ? { derived: 'old' } : {}), preserved: '[..]' } } } },
      noise: ['$.body.value.nested.preserved'],
    })),
  };
}

async function checked(
  rewrite: (data: { files: Map<string, string | null>; frames: ReturnType<typeof suite>; http: ReturnType<typeof responses> }) => void,
  shape: RemovalSpec = spec,
  definition: Json = { name: 'sample', steps: [200, 201].map(status => ({ name: String(status), http: { method: 'GET', path: '/example' } })) },
  extraBase: Record<string, Json> = {},
  extraInventory: RemovalInventory = {},
) {
  const root = await mkdtemp(join(tmpdir(), 'garcon-recording-removal-'));
  const git = (...args: string[]) => execFileSync('git', args, { cwd: root, encoding: 'utf8' }).trim();
  const write = async (file: string, content: string) => {
    const path = join(root, file);
    await mkdir(dirname(path), { recursive: true });
    await writeFile(path, content);
  };
  const json = (value: Json) => JSON.stringify(value, null, 2) + '\n';
  const commit = async (name: string) => {
    git('add', '.');
    git('-c', 'user.name=Test', '-c', 'user.email=test@example.test', 'commit', '-qm', name);
    return git('rev-parse', 'HEAD');
  };
  try {
    git('init', '-q');
    for (const [file, content] of [
      [framing, serializeTraceTests(suite(true))], [scenario, json(responses(true))],
      [untouched, serializeTraceTests({ unrelated: { broadcasts: {} } })], [policy, '[]\n'], [scenarioDef, json(definition)],
    ]) await write(file!, content!);
    for (const [file, value] of Object.entries(extraBase)) await write(file, json(value));
    const base = await commit('base');
    const files = new Map<string, string | null>();
    const frames = suite(false);
    const http = responses(false);
    rewrite({ files, frames, http });
    if (!files.has(framing)) files.set(framing, serializeTraceTests(frames));
    if (!files.has(scenario)) files.set(scenario, json(http));
    for (const [file, content] of files) {
      if (content === null) await rm(join(root, file));
      else await write(file, content);
    }
    const head = await commit('head');
    await write(framing, 'not committed');
    const result = await checkRecordingRemoval(root, base, head, shape);
    const inventory: RemovalInventory = {};
    const emitted = new Map<string, string>();
    const dry = await checkRecordingRemoval(root, base, undefined, shape, async (file, text, removed) => {
      inventory[file] = removed;
      emitted.set(file, text);
    });
    const reversed = dry.problems.length ? undefined : await reverseRecordingRemoval(root, base, head, { ...inventory, ...extraInventory }, shape);
    return { ...result, emitted, reversed };
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

test('rejects an otherwise advisory same-socket interleaving', async () => {
  const result = await checked(({ frames }) => {
    frames.named.receiveOrder['1'].reverse();
    frames.named.receiveOrder['1'].push(frames.named.receiveOrder['1'].shift()!);
  });
  expect(result.problems).toContainEqual(expect.objectContaining({ file: framing, case: 'named', path: '$.receiveOrder["1"][0][1]' }));
  expect(result.counts.local).toEqual({ files: 1, cases: 1, frames: 2, responses: 0 });
  expect(result.counts.scenario).toEqual({ files: 1, cases: 1, frames: 0, responses: 1 });
  expect(result.reversed?.problems).toHaveLength(1);
});

test('lossless deterministic output is independently reversed from the committed head blobs', async () => {
  const { problems, emitted, reversed } = await checked(() => {});
  expect(problems).toEqual([]);
  expect(emitted.get(framing)).toBe(serializeTraceTests(suite(false)));
  expect(emitted.get(scenario)).toBe(JSON.stringify(responses(false), null, 2) + '\n');
  expect(reversed).toEqual({ restored: 2, problems: [] });
});

test('reverse proof refuses an inventoried fragment containing the selected property and its sibling', async () => {
  const before = JSON.stringify(responses(true), null, 2) + '\n';
  const start = before.indexOf('{', before.indexOf('"nested":')) + 1;
  const end = before.indexOf('}', start);
  const malformed = before.slice(0, start) + before.slice(end);
  const result = await checked(({ files }) => { files.set(scenario, malformed); }, spec, undefined, {}, {
    [scenario]: [{ case: '200', path: '$.cases[0].expected.body.value.nested.derived',
      parts: ['cases', 0, 'expected', 'body', 'value', 'nested', 'derived'], offset: start, text: before.slice(start, end) }],
  });
  expect(result.reversed?.problems.join('\n')).toContain('inventoried fragment is not exactly one selected JSON property');
});

test.each([
  ['settings revisions', [null, 'settings-changed', 1], [null, 'settings-changed', 2], '$.receiveOrder["1"][0][2]'],
  ['causal chat tuples', ['chat', 'chat-messages', 0, 0], ['chat', 'agent-run-finished', 'completed'], '$.receiveOrder["1"][0].length'],
] satisfies [string, Json[], Json[], string][])('rejects a receive-only swap of %s', async (_name, first, second, path) => {
  const suite = 'parity/suite-traces/local/integration-tests/tests/server/revisions.test.ts.json';
  const key = '[null,"settings-changed"]';
  const recording = (keep: boolean, swap = false): Json => ({ settings: {
    projection: PROJECTION_VERSION, chatOrder: {}, broadcastOrder: {}, replyPayloads: {},
    broadcasts: { [key]: { '1': [1, 2].map(version => ({ type: 'settings-changed', settings: { version, ...(keep ? { derived: null } : {}) } })) } },
    receiveOrder: { '1': swap ? [second, first] : [first, second] },
  } });
  const { problems, reversed } = await checked(({ files }) => {
    files.set(suite, JSON.stringify(recording(false, true), null, 2) + '\n');
  }, parseRemovalSpec({ frames: [{ chat: null, type: 'snapshot', field: ['snapshot', 'derived'] },
    { chat: null, type: 'settings-changed', field: ['settings', 'derived'] }],
    responses: [{ method: 'GET', path: '/example', status: 200, field: ['nested', 'derived'] }] }),
  undefined, { [suite]: recording(true) });
  expect(problems).toContainEqual(expect.objectContaining({ file: suite, case: 'settings', path }));
  expect(reversed?.problems).toHaveLength(1);
});

test('leaves scenario WebSocket frames and socketless suite broadcasts alone and rejects forged inventory', async () => {
  const ws = 'parity/golden/ws.json';
  const socketless = 'parity/suite-traces/local/integration-tests/tests/server/socketless.test.ts.json';
  const golden = (keep: boolean): Json => ({ scenario: 'ws', cases: [
    { name: 'ws', expected: { frames: [payload(1, keep)] }, noise: [] }, { name: 'disk-snapshot', expected: {}, noise: [] },
  ] });
  const legacy = (keep: boolean) => ({ title: { broadcasts: { [group]: [payload(1, keep)] } } });
  const base = {
    'parity/scenarios/ws.json': { name: 'ws', steps: [{ name: 'ws', ws: { path: '/' } }] },
    [ws]: golden(true), [socketless]: legacy(true),
  };
  const clean = await checked(() => {}, spec, undefined, base);
  expect(clean.problems).toEqual([]);
  expect(clean.emitted.has(ws)).toBe(false);
  expect(clean.emitted.has(socketless)).toBe(false);
  const forged = (file: string, name: string, path: string, parts: (string | number)[], expected: Json, actual: Json):
    [string, RemovalInventory[string]] => {
    const before = JSON.stringify(expected, null, 2) + '\n';
    const after = JSON.stringify(actual, null, 2) + '\n';
    const offset = before.indexOf(',\n', before.indexOf('"value": 1'));
    const text = before.slice(offset, offset + before.length - after.length);
    expect(after.slice(0, offset) + text + after.slice(offset)).toBe(before);
    return [file, [{ case: name, path, parts, offset, text }]];
  };
  const bad = await checked(({ files }) => {
    files.set(ws, JSON.stringify(golden(false), null, 2) + '\n');
    files.set(socketless, JSON.stringify(legacy(false), null, 2) + '\n');
  }, spec, undefined, base, Object.fromEntries([
    forged(ws, 'ws', '$.cases[0].expected.frames[0].snapshot.derived',
      ['cases', 0, 'expected', 'frames', 0, 'snapshot', 'derived'], golden(true), golden(false)),
    forged(socketless, 'title', `$.broadcasts[${JSON.stringify(group)}][0].snapshot.derived`,
      ['title', 'broadcasts', group, 0, 'snapshot', 'derived'], legacy(true), legacy(false)),
  ]));
  expect(bad.problems.map(problem => problem.file)).toEqual([ws, socketless]);
  expect(bad.reversed?.problems).toHaveLength(2);
  expect(bad.reversed?.problems.every(problem => problem.includes('removal is outside the declared shapes'))).toBe(true);
});

test('rejects an extra changed value in a file carrying the field', async () => {
  const { problems } = await checked(({ http }) => { http.cases[0]!.expected.body.value.nested.preserved = 'new'; });
  expect(problems).toEqual([expect.objectContaining({ file: scenario, case: '200', path: '$.cases[0].expected.body.value.nested.preserved' })]);
});

test('rejects a changed file with no matching field, even when another file carries it', async () => {
  const { problems } = await checked(({ files }) => {
    files.set(untouched, serializeTraceTests({ unrelated: { broadcasts: { unexpected: true } } }));
  });
  expect(problems).toEqual([expect.objectContaining({ file: untouched, case: 'unrelated', path: '$.broadcasts.unexpected',
    reason: 'recording changed without carrying the selected field' })]);
});

test('rejects a dropped case', async () => {
  const { problems } = await checked(({ http }) => { http.cases.splice(1, 1); });
  expect(problems).toEqual([expect.objectContaining({ file: scenario, case: '201', path: '$.cases[1]', reason: 'case removed' })]);
});

test('rejects reordering the frames themselves, not just their advisory positions', async () => {
  const { problems } = await checked(({ frames }) => { frames.named.broadcasts[group]['1'].reverse(); });
  expect(problems).toEqual([expect.objectContaining({
    file: framing, case: 'named', path: `$.broadcasts[${JSON.stringify(group)}]["1"][0].snapshot.value`,
  })]);
});

test('rejects receive tuple loss or a changed discriminator', async () => {
  const { problems } = await checked(({ frames }) => {
    frames.named.receiveOrder['1'][0]!.push('new discriminator');
  });
  expect(problems).toEqual([expect.objectContaining({ file: framing, case: 'named', path: '$.receiveOrder["1"][0].length' })]);
});

test('rejects a field-bearing file that stayed at its base blob, and a new allowance', async () => {
  const { problems } = await checked(({ files }) => {
    files.set(framing, serializeTraceTests(suite(true)));
    files.set(policy, '[{"case":"named","path":"$.broadcasts","reason":"hide the change"}]\n');
  });
  expect(problems).toHaveLength(2);
  expect(problems).toContainEqual(expect.objectContaining({ file: framing, case: 'named', reason: 'field-bearing recording did not change' }));
  expect(problems).toContainEqual(expect.objectContaining({ file: policy, reason: 'exclusion or allowance file changed' }));
});

test('rejects an added case and a new file', async () => {
  const { problems } = await checked(({ http, files }) => {
    http.cases.push({ ...http.cases[0]!, name: 'added' });
    files.set('parity/golden/added.json', '{}\n');
  });
  expect(problems).toHaveLength(2);
  expect(problems).toContainEqual(expect.objectContaining({ file: scenario, case: 'added', reason: 'case added' }));
  expect(problems).toContainEqual(expect.objectContaining({ file: 'parity/golden/added.json', reason: 'file added' }));
});

test('rejects an empty shape and an omitted response selector field', () => {
  expect(() => parseRemovalSpec({ frames: [], responses: [] })).toThrow('Invalid removal shape');
  expect(() => parseRemovalSpec({ frames: [], responses: [{ method: 'GET', path: '/example', field: ['derived'] }] }))
    .toThrow('responses[0]');
});

test('rejects a zero-hit required selector, a hit on an unrecorded selector, and a wrongly nested base path', async () => {
  const response = spec.responses[0]!;
  const frame = { ...spec.frames[0]! };
  const withResponse = (change: Json) => parseRemovalSpec({ frames: [frame], responses: [change] });
  for (const [change, reason, path] of [
    [{ ...response, path: '/absent' }, 'expected at least one committed occurrence', '$'],
    [{ ...response, unrecorded: true }, 'expected zero committed occurrences', '$'],
    [{ ...response, field: ['derived'] }, 'selected field missing in base response or frame', '$.cases[0].expected.body.value.derived'],
  ] satisfies [Json, string, string][]) {
    const result = await checked(() => {}, withResponse(change));
    expect(result.problems).toContainEqual(expect.objectContaining({ path, reason: expect.stringContaining(reason) }));
  }
});

test('refuses an ambiguous expanded HTTP join before projecting the golden', async () => {
  const result = await checked(() => {}, spec, { name: 'sample', traps: true, steps: [
    { name: '200', http: { method: 'GET', path: '/example' } },
    { name: '200~head', http: { method: 'GET', path: '/example' } },
    { name: '201', http: { method: 'GET', path: '/example' } },
  ] });
  expect(result.problems[0]?.reason).toContain('200~head at $.steps: ambiguous expanded request');
});

test('joins both generated GET aliases and the wrapped PUT, leaving lookalikes and errors untouched', async () => {
  const aliases: Scenario = { name: 'aliases', description: 'literal paths', traps: true, steps: [
    { name: 'read', http: { method: 'GET', path: '/snapshot' } },
    { name: 'write', http: { method: 'PUT', path: '/snapshot' } },
  ] };
  const routes = ['/snapshot', '/snapshot/../snapshot', '//snapshot'];
  const shape = parseRemovalSpec({ frames: spec.frames.map(frame => ({ ...frame })), responses: [
    ...spec.responses, ...routes.map(path => ({ method: 'GET', path, status: 200, field: ['derived'] })),
    { method: 'PUT', path: '/snapshot', status: 200, field: ['settings', 'derived'] },
  ] });
  const golden = (keep: boolean) => ({
    scenario: aliases.name,
    cases: [...expandTraps(aliases).map(({ name, http }) => {
      const method = http!.method;
      const path = http!.path!;
      const status = http!.auth === undefined ? 200 : 401;
      const selected = status === 200 && ((method === 'GET' && routes.includes(path)) || method === 'PUT');
      const snapshot = { saved: 'yes', ...(keep || !selected ? { derived: null } : {}) };
      return { name, expected: { request: { method, path }, status,
        body: { kind: 'json', value: method === 'PUT' ? { settings: snapshot } : snapshot } }, noise: [] };
    }), { name: 'disk-snapshot', expected: {}, noise: [] }],
  });
  const file = 'parity/golden/aliases.json';
  const rewrite = (mutation?: (head: ReturnType<typeof golden>) => void) =>
    checked(({ files }) => {
      const head = golden(false);
      mutation?.(head);
      files.set(file, JSON.stringify(head, null, 2) + '\n');
    }, shape, undefined, { 'parity/scenarios/aliases.json': JSON.parse(JSON.stringify(aliases)), [file]: golden(true) });
  const good = await rewrite();
  expect(good.problems).toEqual([]);
  expect(good.routes.map(route => route.responses)).toEqual([1, 1, 1, 1, 1]);
  expect(good.reversed?.restored).toBe(3);
  for (const name of ['read~forged-token', 'read~head', 'read~trailing-slash', 'write']) {
    const failure = await rewrite(head => {
      const value = head.cases.find(entry => entry.name === name)!.expected as { body: { value: Record<string, Json> } };
      if (name === 'write') value.body.value.derived = null; // Wrong nesting.
      else delete value.body.value.derived;
    });
    expect(failure.problems).toContainEqual(expect.objectContaining({ file, case: name, path: expect.stringContaining('body.value.derived') }));
  }
});

test.each([
  ['retained null', '$.cases[0].expected.body.value.nested.derived', ({ http }) => {
    (http.cases[0]!.expected.body.value.nested as Record<string, Json>).derived = null;
  }],
  ['changed sibling header', '$.cases[0].expected.headers["content-type"]', ({ http }) => {
    http.cases[0]!.expected.headers['content-type'] = 'text/plain';
  }],
  ['changed disk case', '$.cases[2].expected.body.value.nested.preserved', ({ http }) => {
    http.cases[2]!.expected.body.value.nested.preserved = 'new disk value';
  }],
  ['lost revision', `$.broadcasts[${JSON.stringify(group)}]["1"].length`, ({ frames }) => {
    frames.named.broadcasts[group]['1'].pop();
  }],
  ['duplicate revision', `$.broadcasts[${JSON.stringify(group)}]["1"].length`, ({ frames }) => {
    frames.named.broadcasts[group]['1'].push(payload(1, false));
  }],
  ['different recipient', `$.broadcasts[${JSON.stringify(group)}]["2"]`, ({ frames }) => {
    (frames.named.broadcasts[group] as Record<string, Json>)['2'] = [payload(1, false)];
  }],
] satisfies [string, string, Parameters<typeof checked>[0]][])('rejects %s', async (_name, path, rewrite) => {
  const result = await checked(rewrite);
  expect(result.problems).toContainEqual(expect.objectContaining({ path }));
  expect(result.reversed?.problems.length).toBeGreaterThan(0);
});

test('rejects dropped files and suite titles', async () => {
  const result = await checked(({ files, frames }) => {
    files.set(untouched, null);
    files.set(framing, serializeTraceTests({ named: frames.named }));
  });
  expect(result.problems).toContainEqual(expect.objectContaining({ file: untouched, reason: 'file removed' }));
  expect(result.problems).toContainEqual(expect.objectContaining({ file: framing, case: 'sibling', reason: 'case removed' }));
});

test('unfurled frame audit rejects an extra identical revision and a retained nullable field', () => {
  const frame = { type: 'snapshot', settings: { version: 2 }, snapshot: { other: 1 } };
  const trace = { test: 'named', stream: 'broadcasts', group, socket: 1, order: 0, value: frame };
  const golden = { named: { broadcasts: { [group]: { '1': [frame] } } } };
  expect(auditCapturedFrames(golden, [trace], spec)).toMatchObject({ frames: 1, problems: [] });
  const extra = auditCapturedFrames(golden, [trace, { ...trace, order: 1 }], spec);
  expect(extra.problems[0]).toContain('["1"].length: expected 1, got 2');
  const retained = auditCapturedFrames(golden, [{ ...trace, value: { ...frame, snapshot: { other: 1, derived: null } } }], spec);
  expect(retained.problems[0]).toContain('.snapshot.derived: selected field is still present on the wire');
});

test('legacy occurrence boundaries need complete blocks, executed JUnit rows, and a matching declaration', () => {
  const file = 'tests/server/repeated.test.ts';
  const classname = 'suite';
  const name = 'reuse a socket ordinal %s';
  const title = `${classname} > ${name}`;
  const testcase = `<testcase file="${file}" classname="${classname}" name="${name}"`;
  const executed = parseJunit(`<testsuites>${testcase} />${testcase} /></testsuites>`);
  const skipped = parseJunit(`<testsuites>${testcase} />${testcase}><skipped /></testcase></testsuites>`);
  const declaration = { file, classname, name, occurrences: 2, reason: 'test', nativeCounterpart: 'native test' };
  const evidence = traceRepeatEvidence(`integration-tests/${file}`, executed, [declaration]);
  const frame = { type: 'snapshot', settings: { version: 1 }, snapshot: { other: 1 } };
  const row = { test: title, stream: 'broadcasts', group, socket: 1, order: 1, value: frame };
  const pong = { test: title, stream: 'replies', socket: 1, order: 0, value: { type: 'ws-pong' } };
  const records = [pong, row, pong, row];
  const golden = { [title]: { broadcasts: { [group]: { '1': [frame, frame] } } } };
  const audit = (capture: Json[], proof = evidence) => auditCapturedFrames(golden, capture, spec, undefined, proof);
  expect(audit(records)).toMatchObject({ frames: 2, problems: [] });
  expect(audit([pong, row, { ...row, order: 2 }, pong, row]).problems[0]).toContain('expected 2, got 3');
  expect(audit([pong, row, row, pong, row]).problems[0]).toContain('duplicate receive ordinal 1 in occurrence 1');
  expect(audit([pong, { ...row, order: 2 }, pong, row]).problems[0]).toContain('incomplete legacy capture-order block');
  expect(audit(records, traceRepeatEvidence(`integration-tests/${file}`, skipped, [declaration])).problems[0]).toContain('matching executed JUnit');
  expect(audit(records, traceRepeatEvidence(`integration-tests/${file}`, executed, [])).problems[0]).toContain('matching executed JUnit');
  expect(audit([pong, row]).problems[0]).toContain('expected 2 executed occurrences, got 1 capture blocks');
});

test('explicit occurrence receipts preserve occurrence order and reject a duplicate within it', () => {
  const frame = { type: 'snapshot', settings: { version: 1 }, snapshot: { other: 1 } };
  const next = { ...frame, settings: { version: 2 } };
  const first = { test: 'named', occurrence: 1, stream: 'broadcasts', group, socket: 1, order: 3, value: frame };
  const second = { ...first, occurrence: 2, order: 1, value: next };
  const golden = { named: { broadcasts: { [group]: { '1': [frame, next] } } } };
  expect(auditCapturedFrames(golden, [second, first], spec)).toMatchObject({ frames: 2, problems: [] });
  expect(auditCapturedFrames(golden, [first, first, second], spec).problems[0]).toContain('duplicate receive ordinal 3 in occurrence 1');
  expect(auditCapturedFrames(golden, [first, { ...first, order: 4 }, second], spec).problems[0]).toContain('expected 2, got 3');
});

test('lane audit reconciles the traced-run manifest and checks retained fields in a goldenless suite', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-frame-audit-'));
  const write = async (path: string, value: string) => {
    const file = join(root, path);
    await mkdir(dirname(file), { recursive: true });
    await writeFile(file, value);
    return file;
  };
  const git = (...args: string[]) => execFileSync('git', args, { cwd: root, encoding: 'utf8' }).trim();
  const proven = framing.slice('parity/suite-traces/local/'.length, -5);
  const unrecorded = 'integration-tests/tests/server/goldenless.test.ts';
  const frame = { type: 'snapshot', settings: { version: 2 }, snapshot: { other: 1 } };
  const retained = async (suite: string, keep: boolean) => {
    const path = `raw/local/${suite}/original-compare-left`;
    await write(`${path}/trace/${suite}.jsonl`, JSON.stringify({ test: 'named', stream: 'broadcasts', group, socket: 1, order: 0,
      value: keep ? { ...frame, snapshot: { ...frame.snapshot, derived: null } } : frame }) + '\n');
    const junit = await write(`${path}/left.xml`, '<testsuites><testsuite><testcase name="named" /></testsuite></testsuites>\n');
    await write(`${path}/left.xml.launches`, 'controller:original\n');
    const proof = await readRawCaptureEvidence(join(root, path, 'trace'), junit);
    await write(`${path}/capture.json`, JSON.stringify(proof.digests));
    return `TRACE CAPTURE KEPT local ${suite} (left): ${join(root, path)}\n`;
  };
  try {
    git('init', '-q');
    await write(framing, serializeTraceTests({ named: { broadcasts: { [group]: { '1': [frame] } } } }));
    await write('parity/suite-original-only.json', '[]\n');
    await write('parity/trace-unstable.json', JSON.stringify([
      { lane: 'local', suite: unrecorded, test: 'named', path: '$.broadcasts', reason: 'fixture order' },
      { lane: 'worker-dials', suite: 'integration-tests/tests/server/other-lane.test.ts', test: 'named',
        path: '$.broadcasts', reason: 'other lane fixture order' },
    ]));
    git('add', 'parity');
    git('-c', 'user.name=Test', '-c', 'user.email=test@example.test', 'commit', '-qm', 'golden');
    const header = 'Stacks (controller, worker, CLI): left=original,original,original; right=rust,rust,rust. Bun test.\n';
    const known = await retained(proven, false);
    const unknown = await retained(unrecorded, false);
    const run = (report: string) => auditLane(root, 'HEAD', join(root, 'raw'), report, 'local', 'original', spec);
    expect(await run(header + known + unknown)).toMatchObject({
      rawFrames: 2, frames: 1, problems: [],
      withoutGolden: [{ suite: unrecorded, suiteHasGolden: false, titles: ['named'], frames: 1 }],
    });
    expect((await run(header + known)).problems[0]).toContain(`${unrecorded}: not listed`);
    await retained(unrecorded, true);
    expect((await run(header + known + unknown)).problems[0]).toContain(`${unrecorded} :: named at $.broadcasts`);
    expect((await run(header + known + unknown)).problems[0]).toContain('selected field is still present on the wire');
    await rm(join(root, 'raw/local', unrecorded), { recursive: true });
    expect((await run(header + known + unknown)).problems[0]).toContain(`${unrecorded}: retained trace capture is missing`);
    expect((await run(header + known)).problems).toEqual([
      `local :: ${unrecorded}: not listed in the traced-run manifest`,
      `local :: ${unrecorded}: retained trace capture is missing`,
    ]);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test.each(['local', 'controller-dials'] as const)('lane audit checks aliases, omissions and original-only launch evidence on %s', async (lane) => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-frame-audit-'));
  const write = async (path: string, value: string) => {
    const file = join(root, path);
    await mkdir(dirname(file), { recursive: true });
    await writeFile(file, value);
    return file;
  };
  const git = (...args: string[]) => execFileSync('git', args, { cwd: root, encoding: 'utf8' }).trim();
  const full = framing.slice('parity/suite-traces/local/'.length, -5);
  const path = `raw/${lane}/${full}/rust-compare-right`;
  const nativeLaunches = lane === 'local' ? 'controller:rust\n' : 'controller:rust\nworker:rust\n';
  const setting = (id: string, recent: string) => ({
    type: 'snapshot', settings: { version: 2, recentAgentSettings: [{ apiProviderId: id }],
      paths: { recentProjectPaths: [recent] } }, snapshot: { saved: true },
  });
  const broadcast = (frame: Json) => ({ [group]: { '1': [frame] } });
  const title = 'suite > named';
  const raw = setting('provider_aa11bb', '/other');
  try {
    git('init', '-q');
    const golden = { projection: PROJECTION_VERSION,
      broadcasts: broadcast(setting('provider_{{token1}}', '/first')),
      tokenAnchors: [{ path: ['broadcasts', group, '1', 0, 'settings', 'recentAgentSettings', 0, 'apiProviderId'], slot: 0, kind: 'hex:6/lower' }],
    };
    await write(framing.replace('/local/', `/${lane}/`), serializeTraceTests({ [title]: golden, 'suite > old': golden }));
    await write('parity/suite-original-only.json', JSON.stringify([{ file: full.slice('integration-tests/'.length), classname: 'suite',
      name: 'old', reason: 'reference fixture', nativeCounterpart: 'counterpart' }]));
    await write('parity/trace-unstable.json', JSON.stringify([{ lane, suite: full, test: title,
      path: `$.broadcasts[${JSON.stringify(group)}]["1"][0].settings.paths.recentProjectPaths[0]`, reason: 'fixture order' }]));
    git('add', 'parity');
    git('-c', 'user.name=Test', '-c', 'user.email=test@example.test', 'commit', '-qm', 'golden');
    const junit = await write(`${path}/right.xml`, `<testsuites><testsuite>
      <testcase file="${full.slice('integration-tests/'.length)}" name="old" classname="suite"><failure /></testcase>
      <testcase file="${full.slice('integration-tests/'.length)}" name="named" classname="suite" />
      </testsuite></testsuites>\n`);
    const capture = async (frames: Json[], launches = nativeLaunches) => {
      await write(`${path}/right.xml.launches`, launches);
      await write(`${path}/trace/${full}.jsonl`, frames.map((value, order) =>
        JSON.stringify({ test: title, stream: 'broadcasts', group, socket: 1, order, value })).join('\n') + '\n');
      const proof = await readRawCaptureEvidence(join(root, path, 'trace'), junit);
      await write(`${path}/capture.json`, JSON.stringify(proof.digests));
    };
    await capture([raw]);
    const report = 'Stacks (controller, worker, CLI): left=original,original,original; right=rust,rust,rust. Bun test.\n'
      + `TRACE CAPTURE KEPT ${lane} ${full} (right): ${join(root, path)}\n`;
    const run = () => auditLane(root, 'HEAD', join(root, 'raw'), report, lane, 'rust', spec);
    expect(await run()).toMatchObject({ problems: [], frames: 1,
      skippedOriginalOnly: [{ suite: full, titles: ['suite > old'], nativeNotExercised: false }],
    });
    await capture([raw, raw]);
    expect((await run()).problems[0]).toContain('.length: expected 1, got 2');
    await capture([{ ...raw, settings: { ...raw.settings, version: 3 } }]);
    expect((await run()).problems[0]).toContain('.settings.version: ordered revision differs');
    for (const role of ['controller', 'worker', 'cli']) {
      await capture([raw], nativeLaunches + `${role}:original\n`);
      expect((await run()).problems[0]).toContain('launch evidence does not match the lane and stack');
    }
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('raw HTTP check uses literal method, path, status and direct or wrapped location', () => {
  const routes = [
    { method: 'GET', path: '/api/v1/app/settings', status: 200, field: ['uiEffective'] },
    { method: 'GET', path: '/api/v1/app/settings/../settings', status: 200, field: ['uiEffective'] },
    { method: 'GET', path: '//api/v1/app/settings', status: 200, field: ['uiEffective'] },
    { method: 'PUT', path: '/api/v1/app/telegram/token', status: 200, field: ['settings', 'uiEffective'] },
    { method: 'POST', path: '/api/v1/app/telegram/recipient/resolve', status: 200, field: ['settings', 'uiEffective'] },
  ];
  const shape = parseRemovalSpec({ frames: [], responses: routes });
  for (const { method, path, status, field } of routes) {
    const capture = (value: Json) => ({ request: { method, path }, status, body: { kind: 'json', value } });
    const direct = field.length === 1;
    const before = capture(direct ? { uiEffective: null } : { settings: { uiEffective: null } });
    expect(auditHttpPayload(before, shape)).toEqual({ selected: true, problem: '$.body.value.' + field.join('.') });
    expect(auditHttpPayload(capture(direct ? {} : { settings: {} }), shape)).toEqual({ selected: true });
    expect(auditHttpPayload({ ...before, status: 409 }, shape)).toEqual({ selected: false });
    expect(auditHttpPayload({ ...before, request: { method: 'PATCH', path } }, shape)).toEqual({ selected: false });
    expect(auditHttpPayload({ ...before, request: { method, path: path + '-lookalike' } }, shape)).toEqual({ selected: false });
  }
});

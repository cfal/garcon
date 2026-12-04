import { expect, test } from 'bun:test';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { auditCapturedFrames, auditHttpPayload } from '../audit-recording-field-removal.js';
import { checkRecordingRemoval, parseRemovalSpec, type RemovalInventory, type RemovalSpec } from '../check-recording-field-removal.js';
import { PROJECTION_VERSION } from '../chat-order.js';
import { reverseRecordingRemoval } from '../reverse-recording-field-removal.js';
import type { Scenario } from '../scenario.js';
import { serializeTraceTests } from '../trace-storage.js';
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
    const reversed = dry.problems.length ? undefined : await reverseRecordingRemoval(root, base, head, inventory);
    return { ...result, emitted, reversed };
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

test('only the exact deletion and same-socket advisory interleaving pass; reads git, not the worktree', async () => {
  const result = await checked(({ frames }) => {
    frames.named.receiveOrder['1'].reverse();
    frames.named.receiveOrder['1'].push(frames.named.receiveOrder['1'].shift()!);
  });
  expect(result.problems).toEqual([]);
  expect(result.counts.local).toEqual({ files: 1, cases: 1, frames: 2, responses: 0 });
  expect(result.counts.scenario).toEqual({ files: 1, cases: 1, frames: 0, responses: 1 });
  expect(result.receiveMoves).toEqual([{ file: framing, case: 'named', path: '$.receiveOrder["1"]', positions: [0, 1] }]);
  expect(result.reversed?.problems).toHaveLength(1);
});

test('lossless deterministic output is independently reversed from the committed head blobs', async () => {
  const { problems, emitted, reversed } = await checked(() => {});
  expect(problems).toEqual([]);
  expect(emitted.get(framing)).toBe(serializeTraceTests(suite(false)));
  expect(emitted.get(scenario)).toBe(JSON.stringify(responses(false), null, 2) + '\n');
  expect(reversed).toEqual({ restored: 2, problems: [] });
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

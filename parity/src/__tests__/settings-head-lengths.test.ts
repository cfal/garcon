import { expect, test } from 'bun:test';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { auditScenarioHttp } from '../audit-recording-field-removal.js';
import { checkRecordingRemoval, parseRemovalSpec, type RemovalInventory } from '../check-recording-field-removal.js';
import { reverseRecordingRemoval } from '../reverse-recording-field-removal.js';
import type { Scenario } from '../scenario.js';
import { expandTraps } from '../traps.js';
import { isObject, type Json } from '../wildcard.js';

const name = 'test-head';
const path = '/api/v1/app/settings';
const golden = `parity/golden/${name}.json`;
const originalLength = '500';
const removed = { text: '雪' };
const newLength = String(500 - Buffer.byteLength(`,"uiEffective":${JSON.stringify(removed)}`));
const spec = parseRemovalSpec({
  frames: [],
  responses: [`${path}/../settings`, `/${path}`].map(path => ({ method: 'GET', path, status: 200, field: ['uiEffective'] })),
  headLengths: { method: 'HEAD', path, status: 200, encoding: 'identity', body: 'empty',
    cases: [{ scenario: name, case: 'settings~head', oldLength: originalLength }] },
});

function fixture() {
  const scenario: Scenario = { name, description: 'Settings HEAD trap fixture', traps: true, steps: [
    { name: 'settings', http: { method: 'GET', path, auth: 'none' } },
    { name: 'other', http: { method: 'GET', path: '/other', auth: 'none' } },
  ] };
  const cases = expandTraps(scenario).map(step => {
    const { method, path } = step.http!;
    return { name: step.name, expected: { request: { method, path }, status: 200, headers: method === 'HEAD'
      ? { 'content-type': 'application/json', 'content-length': originalLength }
      : { 'content-type': 'application/json', 'content-encoding': 'gzip' },
    body: method === 'HEAD' ? { kind: 'empty' } : { kind: 'json', value: {
      value: 'fixed', uiEffective: step.name === 'settings' ? { text: 'earlier GET' } : removed,
    } } } };
  });
  cases.push({ ...cases[0]!, name: 'disk-snapshot' });
  return { scenario, cases };
}

async function withFixture(run: (ctx: {
  root: string; base: string; emit: () => Promise<{ result: Awaited<ReturnType<typeof checkRecordingRemoval>>;
    text: string; inventory: RemovalInventory }>; save: (text: string) => Promise<string>;
}) => Promise<void>, plant?: (data: ReturnType<typeof fixture>) => void) {
  const root = await mkdtemp(join(tmpdir(), 'garcon-head-length-'));
  const git = (...args: string[]) => execFileSync('git', args, { cwd: root, encoding: 'utf8' }).trim();
  const json = (value: unknown) => JSON.stringify(value, null, 2) + '\n';
  const save = async (text: string) => {
    await writeFile(join(root, golden), text);
    git('add', 'parity');
    git('-c', 'user.name=Test', '-c', 'user.email=test@example.test', 'commit', '--allow-empty', '-qm', 'fixture');
    return git('rev-parse', 'HEAD');
  };
  try {
    const data = fixture();
    plant?.(data);
    git('init', '-q');
    await mkdir(join(root, 'parity/scenarios'), { recursive: true });
    await mkdir(join(root, 'parity/golden'));
    await writeFile(join(root, `parity/scenarios/${name}.json`), json(data.scenario));
    const base = await save(json({ scenario: name, cases: data.cases }));
    const emit = async () => {
      const inventory: RemovalInventory = {};
      let text = '';
      const result = await checkRecordingRemoval(root, base, undefined, spec, async (file, emitted, edits) => {
        inventory[file] = edits;
        text = emitted;
      });
      return { result, text, inventory };
    };
    await run({ root, base, emit, save });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

test('derives UTF-8 HEAD length from both siblings, not the earlier GET, and reverses the installed blob', async () => {
  await withFixture(async ({ root, base, emit, save }) => {
    const { text, inventory, result } = await emit();
    expect(result.problems).toEqual([]);
    expect(result.headLengths).toEqual([{ scenario: name, case: 'settings~head', oldLength: originalLength,
      length: newLength, removedBytes: 500 - Number(newLength) }]);
    const head = await save(text);
    expect((await checkRecordingRemoval(root, base, head, spec)).problems).toEqual([]);
    expect(await reverseRecordingRemoval(root, base, head, inventory, spec)).toEqual({ restored: 1, problems: [] });
  });
});

test.each([
  ['off by one', 'settings~head', 'content-length', String(Number(newLength) + 1)],
  ['wrong case', 'other~head', 'content-length', newLength],
  ['another header', 'settings~head', 'content-type', 'text/plain'],
] as const)('rejects a HEAD edit %s in both directions', async (_label, title, key, replacement) => {
  await withFixture(async ({ root, base, emit, save }) => {
    const { result, text, inventory } = await emit();
    expect(result.problems).toEqual([]);
    const document = JSON.parse(text);
    document.cases.find((row: { name: string }) => row.name === title).expected.headers[key] = replacement;
    const head = await save(JSON.stringify(document, null, 2) + '\n');
    expect((await checkRecordingRemoval(root, base, head, spec)).problems).toContainEqual(expect.objectContaining({ case: title,
      path: expect.stringContaining(key) }));
    expect((await reverseRecordingRemoval(root, base, head, inventory, spec)).problems.length).toBeGreaterThan(0);
  });
});

test.each([
  ['missing sibling', (data: ReturnType<typeof fixture>) => {
    data.cases.splice(data.cases.findIndex(row => row.name === 'settings~dot-segment'), 1);
  }, 'expanded case has no base recording'],
  ['ambiguous sibling', (data: ReturnType<typeof fixture>) => {
    data.scenario.steps.push({ name: 'settings~double-slash', http: { method: 'GET', path: `/${path}` } });
  }, 'ambiguous expanded request'],
  ['nonliteral sibling', (data: ReturnType<typeof fixture>) => {
    const body = data.cases.find(row => row.name === 'settings~dot-segment')!.expected.body;
    body.value!.uiEffective = { text: '{{token}}' };
  }, 'is not literal'],
] as const)('refuses derivation with a %s', async (_label, plant, reason) => {
  await withFixture(async ({ emit }) => {
    const { result, text } = await emit();
    expect(result.problems).toContainEqual(expect.objectContaining({ reason: expect.stringContaining(reason) }));
    expect(text).toBe('');
  }, plant);
});

test('scenario HTTP audit requires each pinned wire HEAD and actual identity GET bytes', async () => {
  await withFixture(async ({ root, emit, save }) => {
    const { result, text } = await emit();
    expect(result.problems).toEqual([]);
    const head = await save(text);
    const http = join(root, 'http.jsonl');
    const document = JSON.parse(text) as { cases: { name: string; expected: Json }[] };
    const headers = { 'content-type': 'application/json', 'content-length': newLength };
    const reply = { status: 200, headers, bodyBytes: 0 };
    const identityGet = { status: 200, headers, bodyBase64: Buffer.from('{}' + ' '.repeat(Number(newLength) - 2)).toString('base64') };
    const evidence = { head: reply, identityHead: reply, identityGet };
    const run = async (replacement: Json | undefined, drop = false) => {
      const rows = document.cases.filter(row => row.name.startsWith('settings~') && (!drop || row.name !== 'settings~head'))
        .filter(row => isObject(row.expected)).map(row => JSON.stringify({ scenario: name, case: row.name,
          value: row.expected, ...(row.name === 'settings~head' && { headLengthEvidence: replacement }) }));
      await writeFile(http, rows.join('\n') + '\n');
      return auditScenarioHttp(root, head, http, spec);
    };
    expect(await run(evidence)).toEqual({ headLengths: 1, responses: 2, problems: [] });
    expect((await run(undefined, true)).problems.join()).toContain('missing HEAD capture');
    expect((await run(undefined)).problems.join()).toContain('missing wire capture');
    expect((await run({ ...evidence, head: { ...reply, bodyBytes: 1 } })).problems.join()).toContain('zero wire body bytes');
    expect((await run({ ...evidence, identityHead: { ...reply, headers: { ...headers, 'content-type': 'text/plain' } } }))
      .problems.join()).toContain('wire HEAD header differs');
    expect((await run({ ...evidence, identityGet: { ...identityGet, bodyBase64: 'e30=' } })).problems.join()).toContain('GET wire length');
    expect((await run({ ...evidence, identityGet: { ...identityGet, headers: { ...headers, 'content-encoding': 'gzip' } } }))
      .problems.join()).toContain('expected identity GET');
  });
});

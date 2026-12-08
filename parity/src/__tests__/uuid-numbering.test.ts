import { describe, expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import type { Capture } from '../capture.js';
import type { Golden } from '../golden.js';
import { diskNormalizer, normalizeCapture, normalizeValue, uuidNumbering, type ServerValues } from '../normalize.js';
import { compareScenario } from '../report.js';
import type { Json } from '../wildcard.js';

const server = {
  origin: 'http://127.0.0.1:4100',
  port: '4100',
  token: 'session-token',
  credentials: { username: 'parity', password: 'secret-password' },
  fixture: [],
  dirs: {
    root: '/tmp/garcon-parity-1',
    configDir: '/tmp/garcon-parity-1/config',
    workspaceDir: '/tmp/garcon-parity-1/workspace',
    projectDir: '/tmp/garcon-parity-1/project',
    homeDir: '/tmp/garcon-parity-1/home',
  },
} satisfies ServerValues;

// The identifiers one run made, and those another run made in their place.
const a = '0f6c2a4e-1b2c-4d3e-8f90-123456789abc';
const b = '9d8e7f60-5a4b-4c3d-8e2f-0123456789ab';
const c = 'c1d2e3f4-a5b6-4c7d-8e9f-a0b1c2d3e4f5';
const d = '3e4f5a6b-7c8d-4e9f-a0b1-c2d3e4f5a6b7';

function exchange(value: Json, path = '/api/v1/boards'): Capture {
  return { request: { method: 'GET', path, auth: 'token' }, status: 200, headers: {}, body: { kind: 'json', value } };
}

function body(capture: Capture): Json {
  return (normalizeCapture(capture, server) as { body: Json }).body;
}

// The first difference when one run's capture is the golden and another's is replayed against it.
function replay(recorded: Capture, replayed: Capture) {
  const golden: Golden = { scenario: 'uuids', cases: [{ name: 'boards', expected: normalizeCapture(recorded, server), noise: [] }] };
  return compareScenario(golden, [{ name: 'boards', capture: normalizeCapture(replayed, server) }], golden.scenario).cases[0]!.difference;
}

describe('unnamed UUIDs of a case', () => {
  test('are numbered by first appearance, and one UUID in any letter case keeps its number', () => {
    expect(normalizeCapture(exchange({ boards: [{ id: a }, { id: b }], selected: a.toUpperCase() }, `/api/v1/boards/${b}`), server))
      .toMatchObject({
        request: { path: '/api/v1/boards/{{uuid2}}' },
        body: { value: { boards: [{ id: '{{uuid1}}' }, { id: '{{uuid2}}' }], selected: '{{uuid1}}' } },
      });
    expect(normalizeValue(`${a}/${b}/${a}`)).toBe('{{uuid1}}/{{uuid2}}/{{uuid1}}');
  });

  test('start from {{uuid1}} in every case', () => {
    expect([body(exchange({ id: a })), body(exchange({ id: b }))]).toEqual([
      { kind: 'json', value: { id: '{{uuid1}}' } }, { kind: 'json', value: { id: '{{uuid1}}' } },
    ]);
    expect([normalizeValue([a, b]), normalizeValue([b])]).toEqual([['{{uuid1}}', '{{uuid2}}'], ['{{uuid1}}']]);
  });

  test('follow the order a recording sorts fields in, not the order the server wrote them in', () => {
    const sorted = body(exchange({ alpha: b, zeta: a }));
    expect(body(exchange({ zeta: a, alpha: b }))).toEqual(sorted);
    expect(sorted).toEqual({ kind: 'json', value: { alpha: '{{uuid1}}', zeta: '{{uuid2}}' } });
    // A key that holds a UUID is numbered like a value.
    expect(normalizeValue({ byId: { [b]: 'two', [a]: 'one' }, first: a })).toEqual({
      byId: { '{{uuid1}}': 'two', '{{uuid2}}': 'one' }, first: '{{uuid2}}',
    });
  });

  test('leave carried names, fixed values, and values of the start out of the numbering', () => {
    const carried: Array<readonly [string, string]> = [[a, '{{create.body.id}}']];
    expect(normalizeCapture(exchange({ created: a, other: b, token: 'session-token' }, `/api/v1/boards/${a}`), server, { carried }))
      .toMatchObject({
        request: { path: '/api/v1/boards/{{create.body.id}}' },
        body: { value: { created: '{{create.body.id}}', other: '{{uuid1}}', token: '{{token}}' } },
      });
    const normalize = diskNormalizer(server, { carried, fixed: [b] });
    expect(normalize({ created: a, fixed: b, made: c, again: c.toUpperCase(), other: d }, uuidNumbering())).toEqual({
      again: '{{uuid1}}', created: '{{create.body.id}}', fixed: b, made: '{{uuid1}}', other: '{{uuid2}}',
    });
  });

  test('of a body too large to record are numbered before its digest', () => {
    const large = (text: string): Capture => ({ ...exchange(null), body: { kind: 'large-text', value: text } });
    const padding = 'x'.repeat(70_000);
    const normalized = `{{uuid1}} {{uuid2}} {{uuid1}} ${padding}`;
    expect(body(large(`${a} ${b} ${a} ${padding}`))).toEqual({
      kind: 'text-digest', length: Buffer.byteLength(normalized), sha256: createHash('sha256').update(normalized).digest('hex'),
    });
    expect(body(large(`${c} ${d} ${c} ${padding}`))).toEqual(body(large(`${a} ${b} ${a} ${padding}`)));
    expect(body(large(`${a} ${a} ${a} ${padding}`))).not.toEqual(body(large(`${a} ${b} ${a} ${padding}`)));
  });
});

describe('replay of numbered UUIDs', () => {
  const boards = (one: string, two: string, order: Json) => exchange({ boards: [{ id: one, name: 'one' }, { id: two, name: 'two' }], order });

  test('passes when another run made other UUIDs in the same places', () => {
    expect(replay(boards(a, b, [b, a]), boards(c, d, [d, c]))).toBeNull();
  });

  test('fails when named fields pair with swapped UUIDs', () => {
    expect(replay(boards(a, b, [b, a]), boards(c, d, [c, d]))).toMatchObject({
      path: '$.body.value.order[0]', kind: 'value', expected: '"{{uuid2}}"', actual: '"{{uuid1}}"',
    });
    expect(replay(exchange({ one: a, two: b, selected: b }), exchange({ one: c, two: d, selected: c }))).toMatchObject({
      path: '$.body.value.selected', expected: '"{{uuid2}}"', actual: '"{{uuid1}}"',
    });
  });

  test('fails when two items share one UUID', () => {
    expect(replay(boards(a, b, []), boards(c, c, []))).toMatchObject({
      path: '$.body.value.boards[1].id', kind: 'value', expected: '"{{uuid2}}"', actual: '"{{uuid1}}"',
    });
    expect(replay(exchange({ ids: [a, a] }), exchange({ ids: [c, d] }))).toMatchObject({
      path: '$.body.value.ids[1]', expected: '"{{uuid1}}"', actual: '"{{uuid2}}"',
    });
  });
});

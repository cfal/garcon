import { expect, test } from 'bun:test';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { PROJECTION_VERSION } from '../chat-order.js';
import { originalTraceCensus, originalTraceEvidence } from '../suite-evidence-census.js';
import { writeTraces, type TraceDifference } from '../traces.js';
import type { Json } from '../wildcard.js';

const commit = 'a'.repeat(40);
const first = 'integration-tests/tests/server/claimed.test.ts';
const second = 'integration-tests/tests/server/omitted.test.ts';
const golden = { projection: PROJECTION_VERSION, chatOrder: {}, broadcasts: {} };
const left = 'original,original,original';
const right = 'rust,rust,rust';

test('the census requires all original matches across same-SHA shards, including original-only titles with goldens', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-evidence-census-'));
  try {
    const dir = join(root, 'server/parity');
    const a = { match: golden };
    const b = { 'original-only title': golden };
    await writeTraces(join(dir, 'suite-traces/local'), new Map<string, Record<string, Json>>([[first, a], [second, b]]));
    await writeTraces(join(dir, 'suite-traces/worker-dials'), new Map([[first, a]]));
    await writeFile(join(dir, 'known-differences.json'), '[]');
    await writeFile(join(dir, 'trace-unstable.json'), JSON.stringify([{
      suite: second, test: 'unstable without golden', lane: 'local', path: '$.broadcasts', reason: 'fixture variation',
    }]));
    await writeFile(join(dir, 'search-rebuild-progress.json'), '[]');
    await writeFile(join(dir, 'suite-trace-regressions.json'), '{"lanes":{}}');
    const report = (file: string, details: string[], sha = commit, leftStack = left) => writeFile(join(root, file),
      [`# Suite parity at ${sha}`, '', `Stacks (controller, worker, CLI): left=${leftStack}; right=${right}. Bun 1.4.3.`, ...details].join('\n'));
    const row = originalTraceEvidence('local', first, 'left', a, a, [], true)!;
    const dialRow = originalTraceEvidence('worker-dials', first, 'left', a, a, [], true)!;
    const other = originalTraceEvidence('local', second, 'left', b, b, [], true)!;
    await report('one.md', [row, dialRow]);
    await report('two.md', [other]);
    const census = (files: string[]) => originalTraceCensus(root, commit, ['local', 'worker-dials'], files);
    expect(await census(['one.md'])).toEqual({ complete: false, lines: [
      `TRACE CENSUS MISSING local ${second} :: original-only title`,
      'TRACE CENSUS local: 1/2 strict goldens matched on original; 0 stale',
      'TRACE CENSUS worker-dials: 1/1 strict goldens matched on original; 0 stale',
    ] });
    expect((await census(['one.md', 'two.md'])).complete).toBe(true);

    const problem: TraceDifference = { suite: first, test: 'match', difference: {
      path: '$.broadcasts', kind: 'value', expected: '{}', actual: '[]',
    } };
    for (const [actual, problems, passing] of [[{}, [], true], [a, [problem], true], [a, [], false]] as const) {
      await report('bad.md', [originalTraceEvidence('local', first, 'left', a, actual, problems, passing)!]);
      const result = await census(['one.md', 'two.md', 'bad.md']);
      expect(result.complete).toBe(false);
      expect(result.lines).toContain(`TRACE CENSUS UNMATCHED local ${first} :: match`);
    }
    await report('wrong-revision.md', [row], 'b'.repeat(40));
    await expect(census(['wrong-revision.md'])).rejects.toThrow('Evidence SHA does not match');
    await report('mixed-stack.md', [row], commit, 'original,rust,original');
    await expect(census(['mixed-stack.md'])).rejects.toThrow('Invalid original trace evidence');
    await writeTraces(join(dir, 'suite-traces/local'), new Map<string, Record<string, Json>>([
      [first, { match: { ...golden, broadcasts: { changed: true } } }], [second, b],
    ]));
    await expect(census(['one.md', 'two.md'])).rejects.toThrow('Evidence golden digest differs');
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test('stale strict goldens prevent a complete census even when every current golden matched', async () => {
  const root = await mkdtemp(join(tmpdir(), 'garcon-evidence-stale-census-'));
  try {
    const dir = join(root, 'server/parity');
    const current = { match: golden };
    const stale = { previous: { ...golden, projection: PROJECTION_VERSION - 1 }, unstamped: { chatOrder: {} } };
    await writeTraces(join(dir, 'suite-traces/local'), new Map<string, Record<string, Json>>([[first, current], [second, stale]]));
    await writeFile(join(dir, 'known-differences.json'), '[]');
    await writeFile(join(dir, 'trace-unstable.json'), '[]');
    await writeFile(join(dir, 'search-rebuild-progress.json'), '[]');
    await writeFile(join(dir, 'suite-trace-regressions.json'), '{"lanes":{}}');
    const row = originalTraceEvidence('local', first, 'left', current, current, [], true);
    await writeFile(join(root, 'report.md'), [
      `# Suite parity at ${commit}`,
      `Stacks (controller, worker, CLI): left=${left}; right=${right}. Bun 1.4.3.`,
      row,
    ].join('\n'));
    expect(await originalTraceCensus(root, commit, ['local'], ['report.md'])).toEqual({ complete: false, lines: [
      `TRACE CENSUS STALE local ${second} :: previous`,
      `TRACE CENSUS STALE local ${second} :: unstamped`,
      'TRACE CENSUS local: 1/3 strict goldens matched on original; 2 stale',
    ] });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

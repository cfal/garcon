import { expect, test } from 'bun:test';
import { parseKnownDifferences } from '../known-differences.js';
import { compareScenario, renderReport, replayPassed, replaySummary } from '../report.js';
import type { CaseRun } from '../runner.js';
import type { Json } from '../wildcard.js';

test('names the scenarios that were never recorded, which also fail a replay', () => {
  const recorded = compareScenario({ scenario: 'recorded', cases: [{ name: 'ok', expected: 1, noise: [] }] },
    [{ name: 'ok', capture: 1, fallbacks: [] }], 'recorded');
  const missing = compareScenario(null, [], 'never-recorded');
  const summary = replaySummary([recorded, missing], renderReport('original', [recorded, missing], false));
  expect(summary.split('\n').at(-1)).toBe('Never recorded: never-recorded');
});

test('a marked response does not consume a known difference or count as a native match', () => {
  const golden = { scenario: 's', cases: [
    { name: 'implemented', expected: { status: 200 }, noise: [] },
    { name: 'fallback', expected: { status: 200 }, noise: [] },
    { name: 'unported', expected: { status: 200 }, noise: [] },
  ] };
  const known = parseKnownDifferences([
    { scenario: 's', case: 'unported', path: '$.status', result: 404, reason: 'synthetic known difference' },
  ]);
  const result = compareScenario(golden, [
    { name: 'implemented', capture: { status: 200 }, fallbacks: [] },
    { name: 'fallback', capture: { status: 200 }, fallbacks: ['GET /fallback'] },
    { name: 'unported', capture: { status: 501 }, fallbacks: [], unavailable: { kind: 'unported' } },
  ], 's', known);
  expect(result.cases[2]).toMatchObject({ difference: null, native: false, unavailable: { kind: 'unported' } });
  expect(replayPassed([result])).toBe(false);
  expect(replayPassed([result], true)).toBe(true);
  const report = renderReport('native', [result], true);
  expect(report).toContain('Matched via fallback: 1/3 cases');
  expect(report).toContain('| s | 2/3 | 1/3 | 1 | 0 | 0 | 0 |');
  expect(report).toContain('- s/unported: unported');
});

test('compares downstream cases with the golden rather than applying known differences', () => {
  const known = parseKnownDifferences(['approved', 'matched'].map((name) => ({
    scenario: 's', case: name, path: '$.status', result: 404, reason: 'synthetic known difference',
  })));
  const golden = { scenario: 's', cases: ['approved', 'matched'].map((name) => ({
    name, expected: { status: 200 }, noise: [],
  })) };
  const result = compareScenario(golden, [
    { name: 'approved', capture: { status: 404 }, fallbacks: [], afterUnportedWrite: 'put' },
    { name: 'matched', capture: { status: 200 }, fallbacks: [], afterUnportedWrite: 'put' },
  ], 's', known);
  expect(result.cases[0]).toMatchObject({ difference: null, native: false, unavailable: {
    kind: 'after-unported-write', write: 'put', difference: { path: '$.status', expected: '200', actual: '404' },
  } });
  expect(result.cases[1]).toMatchObject({ difference: null, native: true });
  expect(replayPassed([result])).toBe(false);
  expect(replayPassed([result], true)).toBe(true);
});

test('names each failing case with its first difference', () => {
  const golden = { scenario: 's', cases: [{ name: 'differs', expected: { a: 1 }, noise: [] }] };
  const result = compareScenario(golden, [{ name: 'differs', capture: { a: 2 }, fallbacks: [] }], 's');
  expect(replaySummary([result], renderReport('original', [result], false)).split('\n').at(-1))
    .toBe('FAIL s/differs at $.a: expected 1, got 2');
});

test('counts the scenarios whose disk snapshot matched, and fails a golden recorded without one', () => {
  const snapshot = { files: {} };
  const golden = { scenario: 's', cases: [{ name: 'ok', expected: 1, noise: [] }, { name: 'disk-snapshot', expected: snapshot, noise: [] }] };
  const runs = (files: Json): CaseRun[] => [{ name: 'ok', capture: 1, fallbacks: [] }, { name: 'disk-snapshot', capture: { files }, fallbacks: [] }];
  const matched = compareScenario(golden, runs({}), 's');
  const differs = compareScenario(golden, runs({ extra: 1 }), 's');
  const report = renderReport('original', [matched, differs], false);
  expect(report).toContain('Disk snapshots matched: 1/2 scenarios');
  expect(replaySummary([differs], report)).toContain('FAIL s/disk-snapshot at $.files.extra: expected (absent), got 1');
  expect(replayPassed([differs])).toBe(false);
  const before = { scenario: 'before', cases: [{ name: 'ok', expected: 1, noise: [] }] };
  const stale = compareScenario(before, runs({}), 'before');
  expect(replaySummary([stale], renderReport('original', [stale], false)))
    .toContain('FAIL before/disk-snapshot at $: expected (not recorded), got a generated case; run bun run parity:record');
  expect(replayPassed([stale])).toBe(false);
});

test('fails a generated case that was never recorded', () => {
  const golden = { scenario: 's', cases: [{ name: 'recorded', expected: 1, noise: [] }] };
  const runs = [
    { name: 'recorded', capture: 1, fallbacks: [] },
    { name: 'added-later', capture: 2, fallbacks: [] },
  ];
  const result = compareScenario(golden, runs, 's');
  expect(result.cases.map((entry) => [entry.name, entry.difference?.kind ?? null])).toEqual([
    ['recorded', null],
    ['added-later', 'extra'],
  ]);
});

import { expect, test } from 'bun:test';
import { compareScenario, renderReport, replayPassed, replaySummary } from '../report.js';
import type { CaseRun } from '../runner.js';
import type { Json } from '../wildcard.js';

test('names the scenarios that were never recorded, which also fail a replay', () => {
  const recorded = compareScenario({ scenario: 'recorded', cases: [{ name: 'ok', expected: 1, noise: [] }] },
    [{ name: 'ok', capture: 1 }], 'recorded');
  const missing = compareScenario(null, [], 'never-recorded');
  const summary = replaySummary([recorded, missing], renderReport('original', [recorded, missing]));
  expect(summary.split('\n').at(-1)).toBe('Never recorded: never-recorded');
});

test('names each failing case with its first difference', () => {
  const golden = { scenario: 's', cases: [{ name: 'differs', expected: { a: 1 }, noise: [] }] };
  const result = compareScenario(golden, [{ name: 'differs', capture: { a: 2 } }], 's');
  expect(replaySummary([result], renderReport('original', [result])).split('\n').at(-1))
    .toBe('FAIL s/differs at $.a: expected 1, got 2');
});

test('counts the scenarios whose disk snapshot matched, and fails a golden recorded without one', () => {
  const snapshot = { files: {} };
  const golden = { scenario: 's', cases: [{ name: 'ok', expected: 1, noise: [] }, { name: 'disk-snapshot', expected: snapshot, noise: [] }] };
  const runs = (files: Json): CaseRun[] => [{ name: 'ok', capture: 1 }, { name: 'disk-snapshot', capture: { files } }];
  const matched = compareScenario(golden, runs({}), 's');
  const differs = compareScenario(golden, runs({ extra: 1 }), 's');
  const report = renderReport('original', [matched, differs]);
  expect(report).toContain('Disk snapshots matched: 1/2 scenarios');
  expect(replaySummary([differs], report)).toContain('FAIL s/disk-snapshot at $.files.extra: expected (absent), got 1');
  expect(replayPassed([differs])).toBe(false);
  const before = { scenario: 'before', cases: [{ name: 'ok', expected: 1, noise: [] }] };
  const stale = compareScenario(before, runs({}), 'before');
  expect(replaySummary([stale], renderReport('original', [stale])))
    .toContain('FAIL before/disk-snapshot at $: expected (not recorded), got a generated case; run bun parity/cli.ts record --scenario before');
  expect(replayPassed([stale])).toBe(false);
});

test('fails a generated case that was never recorded', () => {
  const golden = { scenario: 's', cases: [{ name: 'recorded', expected: 1, noise: [] }] };
  const runs = [
    { name: 'recorded', capture: 1 },
    { name: 'added-later', capture: 2 },
  ];
  const result = compareScenario(golden, runs, 's');
  expect(result.cases.map((entry) => [entry.name, entry.difference?.kind ?? null])).toEqual([
    ['recorded', null],
    ['added-later', 'extra'],
  ]);
});

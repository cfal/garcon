import { expect, test } from 'bun:test';
import { resolve } from 'node:path';
import {
  laneDurations,
  laneForTestPattern,
  median,
  parseTestArguments,
  partitionByWeight,
  readSuiteDurations,
  selectTestFiles,
} from '../suite-shards.ts';
import { scanServerSuiteFiles, selectServerSuites } from '../../integration-tests/support/server-suite-inventory.ts';
import type { ExecutionBackend } from '../../integration-tests/support/execution-backend.ts';

const integrationRoot = resolve(import.meta.dir, '../../integration-tests');
const snapshot = readSuiteDurations();
const serverBackends: readonly ExecutionBackend[] = ['local', 'remote-controller-dials', 'remote-executor-dials'];
const shardTotals: Record<ExecutionBackend, number> = { local: 4, 'remote-controller-dials': 4, 'remote-executor-dials': 3 };

function shardSlices(files: readonly string[], total: number, durations?: Readonly<Record<string, number>>): string[][] {
  return Array.from({ length: total }, (_, offset) => selectTestFiles(files, { index: offset + 1, total }, durations));
}

function expectExactPartition(inventory: readonly string[], slices: readonly string[][]): void {
  const flat = slices.flat();
  expect(flat.length).toBe(new Set(inventory).size);
  expect([...new Set(flat)].sort()).toEqual([...new Set(inventory)].sort());
}

test('median handles odd, even and empty inputs', () => {
  expect(median([9, 1, 3])).toBe(3);
  expect(median([10, 2, 8, 4])).toBe(6);
  expect(() => median([])).toThrow();
});

test('shard weights use longest first with ties by file name then shard number', () => {
  const files = ['c.test.ts', 'b.test.ts', 'a.test.ts', 'd.test.ts'];
  const durations = { 'a.test.ts': 100, 'b.test.ts': 100, 'c.test.ts': 100, 'd.test.ts': 50 };
  expect(partitionByWeight(files, 2, durations)).toEqual([
    ['a.test.ts', 'c.test.ts'],
    ['b.test.ts', 'd.test.ts'],
  ]);
  expect(partitionByWeight(['a.test.ts', 'b.test.ts'], 2, { 'a.test.ts': 100, 'b.test.ts': 100 })).toEqual([
    ['a.test.ts'],
    ['b.test.ts'],
  ]);
});

test('unmeasured files receive the median measured duration and stale entries are ignored', () => {
  const durations = { 'a.test.ts': 1000, 'b.test.ts': 1000, 'c.test.ts': 100, 'd.test.ts': 100, 'removed.test.ts': 99999 };
  expect(median([1000, 1000, 100, 100])).toBe(550);
  const files = ['d.test.ts', 'a.test.ts', 'c.test.ts', 'new.test.ts', 'b.test.ts'];
  expect(partitionByWeight(files, 2, durations)).toEqual([
    ['a.test.ts', 'new.test.ts'],
    ['b.test.ts', 'c.test.ts', 'd.test.ts'],
  ]);
});

test('partition is deterministic across input orders and rejects invalid shard totals', () => {
  const files = Array.from({ length: 40 }, (_, index) => `tests/server/suite-${String(index).padStart(2, '0')}.test.ts`);
  const durations = Object.fromEntries(files.map((file, index) => [file, (index * 37) % 11 === 0 ? 1000 : 500]));
  const baseline = partitionByWeight(files, 4, durations);
  expect(partitionByWeight([...files].reverse(), 4, durations)).toEqual(baseline);
  expect(partitionByWeight([...files.slice(17), ...files.slice(0, 17)], 4, durations)).toEqual(baseline);
  expect(() => partitionByWeight(files, 0, durations)).toThrow('Shard total');
  expect(() => partitionByWeight(files, 1.5, durations)).toThrow('Shard total');
});

test('selectTestFiles without a shard sorts deterministically without mutating input', () => {
  const input = ['b.test.ts', 'a.test.ts', 'b.test.ts'];
  expect(selectTestFiles(input)).toEqual(['a.test.ts', 'b.test.ts']);
  expect(input).toEqual(['b.test.ts', 'a.test.ts', 'b.test.ts']);
  expect(() => selectTestFiles([], { index: 1, total: 2 })).toThrow('No test files selected.');
  expect(() => selectTestFiles(['a.test.ts'], { index: 3, total: 2 })).toThrow();
});

test('laneForTestPattern maps integration directories to snapshot lanes', () => {
  expect(laneForTestPattern('tests/chromium/*.test.ts')).toBe('chromium');
  expect(laneForTestPattern('tests/webkit/*.test.ts')).toBe('webkit');
  expect(laneForTestPattern('/abs/tests/chromium/*.test.ts')).toBe('chromium');
  expect(laneForTestPattern('*.test.js')).toBeUndefined();
});

test('each server runner --list shard matches selectTestFiles on selectServerSuites with lane snapshot durations', () => {
  for (const backend of serverBackends) {
    const total = shardTotals[backend];
    const inventory = selectServerSuites(scanServerSuiteFiles(integrationRoot), backend);
    for (let index = 1; index <= total; index++) {
      const result = Bun.spawnSync([process.execPath, 'run-server-tests.ts', `--shard=${index}/${total}`, '--list'], {
        cwd: integrationRoot,
        env: { ...process.env, GARCON_TEST_EXECUTION_BACKEND: backend },
      });
      expect(result.exitCode, result.stderr.toString()).toBe(0);
      const listed = result.stdout.toString().trim().split('\n').filter(Boolean);
      expect(listed).toEqual(selectTestFiles(inventory, { index, total }, laneDurations(snapshot, backend)));
    }
  }
});

test('real server and Chromium inventories with new, renamed and removed files partition once per backend', () => {
  const scanned = scanServerSuiteFiles(integrationRoot);
  const chromiumFiles = [...new Bun.Glob('tests/chromium/*.test.ts').scanSync({ cwd: integrationRoot })];

  for (const backend of serverBackends) {
    const base = selectServerSuites(scanned, backend);
    const durations = laneDurations(snapshot, backend);
    const renamed = [...base.slice(1), 'tests/server/zz-renamed-new-suite.test.ts'];
    const removed = base.slice(1);
    const withNew = [...base, 'tests/server/a-brand-new-suite.test.ts', 'tests/server/z-another-new-suite.test.ts'];
    for (const variant of [base, renamed, removed, withNew]) {
      const slices = shardSlices(variant, shardTotals[backend], durations);
      expectExactPartition(variant, slices);
      expect(shardSlices([...variant].reverse(), shardTotals[backend], durations)).toEqual(slices);
    }
  }

  expectExactPartition(chromiumFiles, shardSlices(chromiumFiles, 3, laneDurations(snapshot, 'chromium')));
});

test('checked-in snapshot keeps every lane within ten percent of average unless the heaviest shard is one file', () => {
  const cases = [
    { lane: 'local', total: 4, files: selectServerSuites(scanServerSuiteFiles(integrationRoot), 'local') },
    { lane: 'remote-controller-dials', total: 4, files: selectServerSuites(scanServerSuiteFiles(integrationRoot), 'remote-controller-dials') },
    { lane: 'remote-executor-dials', total: 3, files: selectServerSuites(scanServerSuiteFiles(integrationRoot), 'remote-executor-dials') },
    { lane: 'chromium', total: 3, files: [...new Bun.Glob('tests/chromium/*.test.ts').scanSync({ cwd: integrationRoot })] },
  ];
  for (const { lane, total, files } of cases) {
    const durations = laneDurations(snapshot, lane)!;
    const defaultWeight = median(Object.values(durations));
    const weightOf = (file: string) => durations[file] ?? defaultWeight;
    const slices = shardSlices(files, total, durations);
    const totals = slices.map(slice => slice.reduce((sum, file) => sum + weightOf(file), 0));
    const average = totals.reduce((a, b) => a + b, 0) / total;
    const maxTotal = Math.max(...totals);
    const heaviest = totals.indexOf(maxTotal);
    expect(maxTotal <= average * 1.1 || slices[heaviest]!.length === 1, `${lane}: max ${maxTotal}, avg ${average}, files ${slices[heaviest]!.length}`).toBe(true);
  }
});

test('shell-schedules runs on every backend with a 50 second weight in exactly one shard', () => {
  const file = 'tests/server/shell-schedules.test.ts';
  const scanned = scanServerSuiteFiles(integrationRoot);
  expect(scanned).toContain(file);
  for (const backend of serverBackends) {
    const inventory = selectServerSuites(scanned, backend);
    expect(inventory).toContain(file);
    expect(laneDurations(snapshot, backend)?.[file]).toBe(50000);
    const slices = shardSlices(inventory, shardTotals[backend], laneDurations(snapshot, backend));
    expectExactPartition(inventory, slices);
    expect(slices.flat().filter(item => item === file)).toEqual([file]);
  }
});

test('parseTestArguments strips shard from runner arguments', () => {
  expect(parseTestArguments(['--max-concurrency=1', '--shard=2/4', '--timeout=30000'])).toEqual({
    shard: { index: 2, total: 4 },
    testArgs: ['--max-concurrency=1', '--timeout=30000'],
  });
});

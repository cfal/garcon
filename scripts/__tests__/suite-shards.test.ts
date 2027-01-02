import { expect, test } from 'bun:test';
import { join } from 'node:path';
import { suiteDurations } from '../refresh-suite-durations.ts';
import { selectTestFiles, suiteSeconds } from '../suite-shards.ts';

const cwd = join(import.meta.dir, '../../integration-tests');

function expectBalanced(shards: string[][], files: string[]) {
  expect(shards.flat().sort()).toEqual(files);
  const loads = shards.map(shard => shard.reduce((total, file) => total + suiteSeconds(file), 0));
  expect(Math.max(...loads)).toBeLessThan(Math.min(...loads) * 1.1);
}

test.each([['local', 4], ['remote-controller-dials', 4], ['remote-executor-dials', 3]] as const)('%s runs every suite in one of %i balanced shards', (backend, total) => {
  const list = (...args: string[]) => Bun.spawnSync(['bun', 'run-server-tests.ts', '--list', ...args], {
    cwd, env: { ...process.env, GARCON_TEST_EXECUTION_BACKEND: backend },
  }).stdout.toString().trim().split('\n');
  expectBalanced(Array.from({ length: total }, (_, index) => list(`--shard=${index + 1}/${total}`)), list());
});

test('Chromium runs every file in one of 3 balanced shards', () => {
  const files = [...new Bun.Glob('tests/chromium/*.test.ts').scanSync({ cwd })].sort();
  expect(files.some(file => suiteSeconds(file) > 30)).toBe(true);
  expect(suiteSeconds('./' + files[0])).toBe(suiteSeconds(files[0]!));
  expectBalanced([1, 2, 3].map(index => selectTestFiles(files, { index, total: 3 })), files);
});

test('suite durations come from the log groups of a job', () => {
  expect(suiteDurations([
    '2027-01-01T10:00:00.000Z ##[group]Run tests',
    '2027-01-01T10:00:01.000Z ##[endgroup]',
    '2027-01-01T10:00:02.100Z ##[group]tests/server/a.test.ts:',
    '2027-01-01T10:00:09.000Z (pass) works',
    '2027-01-01T10:00:14.200Z ##[endgroup]',
    '2027-01-01T10:00:15.000Z ##[group]tests/server/cut-off.test.ts:',
  ].join('\r\n'))).toEqual({ 'tests/server/a.test.ts': 12 });
});

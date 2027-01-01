import { expect, test } from 'bun:test';
import {
  buildDurationSnapshot,
  parseJobLogDurations,
  parseRefreshArguments,
  selectDurationJobs,
} from '../refresh-suite-durations.ts';

const BASE = Date.parse('2027-01-01T00:00:00Z');
const stamp = (offsetMs: number): string => `${new Date(BASE + offsetMs).toISOString().slice(0, -1)}000Z`;

function group(file: string, start: number, end: number, closed = true): string {
  return [
    `${stamp(start)} ##[group]${file}:`,
    `${stamp(end)} \x1b[32m(pass)\x1b[0m synthetic case [${Math.max(1, end - start - 20)}.00ms]`,
    ...(closed ? [`${stamp(end)} ##[endgroup]`] : []),
  ].join('\n');
}

test('parseJobLogDurations reads grouped test files, ignores runner groups and handles unclosed groups', () => {
  const log = [
    `${stamp(0)} ##[group]Run bun test`,
    `${stamp(10)} bun test v1.4.3`,
    group('tests/server/alpha.test.ts', 100, 1600),
    group('tests/server/beta.test.ts', 1700, 2700, false),
    `${stamp(0)} plain non-timestamped line tests/server/fake.test.ts:`,
    group('tests/chromium/gamma.test.ts', 3000, 7500),
  ].join('\n');
  expect(parseJobLogDurations(log)).toEqual({
    'tests/server/alpha.test.ts': 1500,
    'tests/server/beta.test.ts': 1000,
    'tests/chromium/gamma.test.ts': 4500,
  });
});

test('selectDurationJobs keeps successful completed shard jobs and prefers later attempts', () => {
  const jobs = [
    { id: 1, name: 'Server protocol integration / local / server-1-of-4', status: 'completed', conclusion: 'failure', run_attempt: 1 },
    { id: 2, name: 'Server protocol integration / local / server-1-of-4', status: 'completed', conclusion: 'success', run_attempt: 2 },
    { id: 3, name: 'Server protocol integration / local / server-1-of-4', status: 'completed', conclusion: 'success', run_attempt: 1 },
    { id: 4, name: 'Server protocol integration / local / sacs', status: 'completed', conclusion: 'success', run_attempt: 1 },
    { id: 5, name: 'Server protocol integration', status: 'completed', conclusion: 'success', run_attempt: 1 },
    { id: 6, name: 'Server protocol integration / remote-controller-dials / server-1-of-4', status: 'completed', conclusion: 'cancelled', run_attempt: 1 },
    { id: 7, name: 'Server protocol integration / remote-controller-dials / server-2-of-4', status: 'in_progress', conclusion: null, run_attempt: 1 },
    { id: 8, name: 'Chromium E2E', status: 'completed', conclusion: 'success', run_attempt: 1 },
    { id: 9, name: 'Chromium E2E / 1 of 3', status: 'completed', conclusion: 'success', run_attempt: 1 },
    { id: 10, name: 'Chromium E2E / 2 of 3', status: 'completed', conclusion: 'skipped', run_attempt: 1 },
    { id: 11, name: 'Server protocol integration / remote-executor-dials / server-1-of-3', status: 'completed', conclusion: 'success', run_attempt: 1 },
  ];
  expect(selectDurationJobs(jobs)).toEqual([
    { id: 9, name: 'Chromium E2E / 1 of 3', lane: 'chromium' },
    { id: 2, name: 'Server protocol integration / local / server-1-of-4', lane: 'local' },
    { id: 11, name: 'Server protocol integration / remote-executor-dials / server-1-of-3', lane: 'remote-executor-dials' },
  ]);
});

function syntheticRun(offset: number) {
  const jobs = [
    { id: 100 + offset, name: 'Server protocol integration / local / server-1-of-4', status: 'completed', conclusion: 'success', run_attempt: 1 },
    { id: 200 + offset, name: 'Server protocol integration / remote-controller-dials / server-1-of-4', status: 'completed', conclusion: 'success', run_attempt: 1 },
    { id: 300 + offset, name: 'Server protocol integration / remote-executor-dials / server-1-of-3', status: 'completed', conclusion: 'success', run_attempt: 1 },
    { id: 400 + offset, name: 'Chromium E2E / 1 of 3', status: 'completed', conclusion: 'success', run_attempt: 1 },
  ];
  const logsByJobId = {
    [100 + offset]: group('tests/server/shared.test.ts', 0, 1000 + offset) + '\n' + group('tests/server/local-only.test.ts', 0, 500),
    [200 + offset]: group('tests/server/shared.test.ts', 0, 2000 + offset),
    [300 + offset]: group('tests/server/shared.test.ts', 0, 3000 + offset),
    [400 + offset]: group('tests/chromium/browser.test.ts', 0, 4000 + offset),
  };
  return { jobs, logsByJobId };
}

test('buildDurationSnapshot medians across runs per lane, scopes files to lanes and is order independent', () => {
  const runA = syntheticRun(0);
  const runB = syntheticRun(2000);
  const jobsByRun = { 11: runA.jobs, 22: runB.jobs };
  const logsByJobId = { ...runA.logsByJobId, ...runB.logsByJobId };
  const snapshot = buildDurationSnapshot({ repository: 'owner/repo', runIds: [22, 11], jobsByRun, logsByJobId });
  expect(snapshot).toEqual({
    version: 1,
    generatedFrom: { repository: 'owner/repo', runIds: [11, 22] },
    lanes: {
      'local': { 'tests/server/local-only.test.ts': 500, 'tests/server/shared.test.ts': 2000 },
      'remote-controller-dials': { 'tests/server/shared.test.ts': 3000 },
      'remote-executor-dials': { 'tests/server/shared.test.ts': 4000 },
      'chromium': { 'tests/chromium/browser.test.ts': 5000 },
    },
  });
  expect(JSON.stringify(snapshot)).toBe(JSON.stringify(buildDurationSnapshot({
    repository: 'owner/repo', runIds: [11, 22], jobsByRun: { 22: runB.jobs, 11: runA.jobs }, logsByJobId,
  })));
});

test('buildDurationSnapshot fails when any lane lacks measurements', () => {
  const run = syntheticRun(0);
  const jobsByRun = { 11: run.jobs.filter(job => !job.name.startsWith('Chromium')) };
  const logsByJobId = run.logsByJobId;
  expect(() => buildDurationSnapshot({ repository: 'owner/repo', runIds: [11], jobsByRun, logsByJobId }))
    .toThrow('No successful job durations found for lane chromium.');
});

test('parseRefreshArguments validates run ids and supports repeated and comma separated forms', () => {
  const parsed = parseRefreshArguments(['--run', '30', '--run=10,20', '--repo', 'o/r', '--output', 'out/snap.json']);
  expect(parsed.runs).toEqual([30, 10, 20]);
  expect(parsed.repository).toBe('o/r');
  expect(parsed.output).toBe('out/snap.json');
  expect(parseRefreshArguments(['--help']).help).toBe(true);
  for (const args of [[], ['--run', 'abc'], ['--run', '0'], ['--run', '10', '--run', '10'], ['--run'], ['--bogus']]) {
    expect(() => parseRefreshArguments(args)).toThrow();
  }
});

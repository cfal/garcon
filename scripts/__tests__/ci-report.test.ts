import { afterEach, expect, test } from 'bun:test';
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import {
  buildCiReport,
  extractRequiredChecks,
  parseReportArgs,
  renderMarkdown,
  selectRuleset,
  summarizeSamples,
  type RawJob,
  type RawRun,
} from '../ci-report.ts';

const T0 = Date.parse('2027-01-01T00:00:00Z');
const NOW = T0 + 10_000_000;
const at = (sec: number): string => new Date(T0 + sec * 1000).toISOString();
const dirs: string[] = [];

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

let nextId = 500_000;

interface JobOpts {
  attempt?: number; conclusion?: string | null; status?: string;
  createdSec?: number | null; assigned?: boolean; workflow?: string; id?: number;
}

function job(runId: number, name: string, startSec: number | null, endSec: number | null, o: JobOpts = {}): RawJob {
  const assigned = o.assigned ?? startSec !== null;
  return {
    id: o.id ?? nextId++,
    name,
    workflow_name: o.workflow ?? 'Integration Tests',
    run_attempt: o.attempt ?? 1,
    status: o.status ?? (endSec !== null ? 'completed' : assigned ? 'in_progress' : 'queued'),
    conclusion: o.conclusion !== undefined ? o.conclusion : endSec !== null ? 'success' : null,
    created_at: o.createdSec === null ? null : at(o.createdSec ?? Math.max(0, (startSec ?? 0) - 5)),
    started_at: startSec !== null ? at(startSec) : null,
    completed_at: endSec !== null ? at(endSec) : null,
    runner_id: assigned ? 555 : 0,
    runner_name: assigned ? `GitHub Actions ${o.id ?? 1}` : '',
    steps: assigned ? [{ started_at: startSec !== null ? at(startSec) : null }] : [],
  };
}

function run(id: number, prNumber: number | null, sha: string, createdSec = 0, o: Partial<RawRun> = {}): RawRun {
  return {
    id, name: 'Integration Tests', conclusion: 'success', head_sha: sha, run_attempt: 1, created_at: at(createdSec),
    pull_requests: prNumber !== null ? [{ number: prNumber }] : [], ...o,
  };
}

function build(runs: RawRun[], jobsByRun: Record<number, RawJob[]>, requiredChecks = ['req-a', 'req-b'], count = 50) {
  return buildCiReport({
    repository: 'cfal/garcon', ruleset: { id: 13898674, name: 'main' }, requiredChecks, runs, jobsByRun, count, nowMs: NOW,
  });
}

test('parallel jobs are not counted twice on the critical chain while runner minutes sum execution', () => {
  const jobs = [
    job(1, 'req-a', 10, 30, { id: 11, createdSec: 0 }),
    job(1, 'req-b', 10, 30, { id: 12, createdSec: 0 }),
    job(1, 'parallel-helper', 15, 25, { id: 13, createdSec: 0 }),
  ];
  const report = build([run(1, 10, 'sha-a')], { 1: jobs });
  const view = report.revisions[0]!.allAttempts;
  expect(view.succeeded).toBe(true);
  expect(view.timingToSuccess).toEqual({ totalMs: 30_000, waitMs: 10_000, runMs: 20_000 });
  expect(report.timing.allAttemptsSuccess.total).toEqual({ n: 1, medianMs: 30_000, p90Ms: 30_000 });
  expect(report.timing.allAttemptsSuccess.wait.medianMs).toBe(10_000);
  expect(report.timing.allAttemptsSuccess.run.medianMs).toBe(20_000);
  expect(report.runnerMinutes.allAttemptsTotal).toBe(0.83);
});

test('critical chain follows the longest prerequisite branch without summing parallel prerequisites', () => {
  const jobs = [
    job(1, 'left-branch', 0, 100, { id: 1, createdSec: 0 }),
    job(1, 'right-branch', 0, 150, { id: 2, createdSec: 0 }),
    job(1, 'req-a', 160, 200, { id: 3, createdSec: 150 }),
    job(1, 'req-b', 0, 30, { id: 4, createdSec: 0 }),
  ];
  const report = build([run(1, 1, 'sha-chain')], { 1: jobs });
  expect(report.revisions[0]!.allAttempts.timingToSuccess).toEqual({ totalMs: 200_000, waitMs: 10_000, runMs: 190_000 });
});

test('a run cancelled before it got a runner costs nothing', () => {
  const r = run(5, 20, 'sha-cancel', 0, { conclusion: 'cancelled' });
  const unassignedNull = { ...job(5, 'req-a', null, 900, { id: 51, assigned: false, conclusion: 'cancelled', createdSec: 0 }), runner_id: null };
  const jobs = [
    unassignedNull,
    job(5, 'req-b', null, 900, { id: 52, assigned: false, conclusion: 'cancelled', createdSec: 0 }),
    job(5, 'queued-job', null, null, { id: 53, assigned: false, status: 'queued', conclusion: null, createdSec: 0 }),
    job(5, 'skipped-job', null, 1, { id: 54, assigned: false, conclusion: 'skipped', status: 'completed' }),
  ];
  const report = build([r], { 5: jobs });
  expect(report.runnerMinutes.allAttemptsTotal).toBe(0);
  expect(report.cancellations).toMatchObject({
    cancelledRuns: 1, cancelledBeforeRunnerJobs: 2, cancelledJobAttemptsAllAttempts: 2, cancelledRunnerMinutesAllAttempts: 0,
  });
  const view = report.revisions[0]!.allAttempts;
  expect(view.succeeded).toBe(false);
  expect(view.timingToSuccess).toBeNull();
  expect(view.firstFailure).toBeNull();
  expect(report.timing.allAttemptsSuccess.total.n).toBe(0);

  const partial = build([r], { 5: [...jobs, job(5, 'early-build', 0, 60, { id: 55, conclusion: 'cancelled', createdSec: 0 })] });
  expect(partial.cancellations.cancelledRunnerMinutesAllAttempts).toBe(1);
  expect(partial.cancellations.cancelledBeforeRunnerJobs).toBe(2);
});

test('retries are attributed to their attempt and successful first attempts stay apart from all attempts', () => {
  const r = run(7, 30, 'sha-retry', 0, { run_attempt: 2 });
  const jobs = [
    job(7, 'req-a', 5, 25, { id: 71, attempt: 1, conclusion: 'failure', createdSec: 0 }),
    job(7, 'req-b', 10, 40, { id: 72, attempt: 1, conclusion: 'success', createdSec: 0 }),
    job(7, 'req-a', 150, 200, { id: 73, attempt: 2, conclusion: 'success', createdSec: 120 }),
    job(7, 'helper-retry', null, 180, { id: 74, attempt: 2, assigned: false, conclusion: 'cancelled', createdSec: 120 }),
  ];
  const report = build([r], { 7: jobs });
  const rev = report.revisions[0]!;
  expect(rev.firstAttempt.succeeded).toBe(false);
  expect(rev.firstAttempt.completed).toBe(true);
  expect(rev.firstAttempt.timingToSuccess).toBeNull();
  expect(rev.firstAttempt.timingToComplete).toEqual({ totalMs: 40_000, waitMs: 10_000, runMs: 30_000 });
  expect(rev.firstAttempt.firstFailure).toMatchObject({ job: 'req-a', attempt: 1, conclusion: 'failure' });
  expect(rev.allAttempts.succeeded).toBe(true);
  expect(rev.allAttempts.timingToSuccess).toEqual({ totalMs: 200_000, waitMs: 40_000, runMs: 80_000 });

  expect(report.timing.successfulFirstAttempts.total.n).toBe(0);
  expect(report.timing.allAttemptsSuccess.total).toEqual({ n: 1, medianMs: 200_000, p90Ms: 200_000 });
  expect(report.timing.firstAttemptComplete.total.medianMs).toBe(40_000);
  expect(report.retries.byAttempt).toEqual([
    { attempt: 1, jobAttempts: 2, runnerMinutes: 0.83 },
    { attempt: 2, jobAttempts: 2, runnerMinutes: 0.83 },
  ]);
  expect(report.retries).toMatchObject({ retriedRuns: 1, revisionsWithRetries: 1, retriedJobAttempts: 2, retryRunnerMinutes: 0.83 });
  expect(report.runnerMinutes).toMatchObject({ firstAttemptTotal: 0.83, allAttemptsTotal: 1.67, retryTotal: 0.83 });
});

test('a required check skipped by the plan satisfies the ruleset without setting the finish time', () => {
  const skipped = job(1, 'req-b', null, 90, { id: 2, assigned: false, status: 'completed', conclusion: 'skipped' });
  const report = build([run(1, 1, 'sha-skip')], { 1: [job(1, 'req-a', 0, 20, { id: 1 }), skipped] });
  expect(report.revisions[0]!.allAttempts).toMatchObject({ succeeded: true, lastRequiredJob: { job: 'req-a' } });
  expect(report.timing.successfulFirstAttempts.total).toEqual({ n: 1, medianMs: 20_000, p90Ms: 20_000 });
  expect(build([run(1, 1, 'sha-missing')], { 1: [job(1, 'req-a', 0, 20)] }).revisions[0]!.allAttempts.succeeded).toBe(false);
  expect(build([run(1, 1, 'sha-all-skipped')], { 1: [skipped, { ...skipped, id: 3, name: 'req-a' }] }).timing.allAttemptsSuccess.total.n).toBe(0);
});

test('jobs that a partial rerun lists again count once', () => {
  const r = run(8, 31, 'sha-partial', 0, { run_attempt: 2 });
  const first = [
    job(8, 'req-a', 0, 60, { id: 81, createdSec: 0 }),
    job(8, 'req-b', 0, 30, { id: 82, conclusion: 'failure', createdSec: 0 }),
  ];
  const listedAgain = { ...first[0]!, id: 83, run_attempt: 2, created_at: at(200) };
  const report = build([r], { 8: [...first, listedAgain, job(8, 'req-b', 210, 240, { id: 84, attempt: 2, createdSec: 200 })] });
  expect(report.revisions[0]!.allAttempts.succeeded).toBe(true);
  expect(report.retries.byAttempt).toEqual([
    { attempt: 1, jobAttempts: 2, runnerMinutes: 1.5 },
    { attempt: 2, jobAttempts: 1, runnerMinutes: 0.5 },
  ]);
  expect(report.runnerMinutes.byJob.find(j => j.job === 'req-a')).toMatchObject({ firstAttemptMinutes: 1, allAttemptsMinutes: 1 });
});

test('a newer failed run of a reopened pull request outranks an older successful retry', () => {
  const report = build([run(1, 9, 'sha-reopened', 0, { run_attempt: 2 }), run(2, 9, 'sha-reopened', 300)], {
    1: [job(1, 'req-a', 0, 20), job(1, 'req-b', 0, 20, { conclusion: 'failure' }), job(1, 'req-b', 400, 420, { attempt: 2, createdSec: 390 })],
    2: [job(2, 'req-a', 300, 320), job(2, 'req-b', 300, 330, { conclusion: 'failure' })],
  });
  expect(report.revisions).toHaveLength(1);
  expect(report.revisions[0]!.allAttempts.succeeded).toBe(false);
});

test('pull requests that share a commit are separate revisions', () => {
  const report = build([run(1, 41, 'sha-shared'), run(2, 42, 'sha-shared')], {
    1: [job(1, 'req-a', 0, 20)], 2: [job(2, 'req-b', 0, 20)],
  });
  expect(report.revisions.map(revision => revision.pr).sort()).toEqual([41, 42]);
  expect(report.revisions.map(revision => revision.allAttempts.succeeded)).toEqual([false, false]);
});

test('a parallel build that ends after the check was queued is not its prerequisite', () => {
  const report = build([run(1, 1, 'sha-parallel')], { 1: [
    job(1, 'plan', 2, 10, { createdSec: 0 }),
    job(1, 'build-rust', 12, 600, { createdSec: 10 }),
    job(1, 'build-web', 540, 603, { createdSec: 10 }),
    job(1, 'req-a', 602, 700, { createdSec: 600 }),
    job(1, 'req-b', 12, 30, { createdSec: 10 }),
  ] });
  expect(report.revisions[0]!.allAttempts.timingToSuccess).toEqual({ totalMs: 700_000, waitMs: 6_000, runMs: 694_000 });
});

test('median and p90 report sample sizes', () => {
  expect(summarizeSamples([1, 2, 3, 4, 5, 6, 7, 8, 9, 10])).toEqual({ n: 10, medianMs: 5, p90Ms: 9 });
  expect(summarizeSamples([])).toEqual({ n: 0, medianMs: null, p90Ms: null });
  expect(summarizeSamples([5, null, NaN])).toEqual({ n: 1, medianMs: 5, p90Ms: 5 });

  const runs: RawRun[] = [], jobsByRun: Record<number, RawJob[]> = {};
  for (const [index, seconds] of [500, 100, 300, 200, 400].entries()) {
    const id = 100 + index;
    runs.push(run(id, 50 + index, `sha-${index}`, 0));
    jobsByRun[id] = [job(id, 'req-a', 0, seconds, { id: id * 10 }), job(id, 'req-b', 0, seconds - 10, { id: id * 10 + 1 })];
  }
  expect(build(runs, jobsByRun).timing.successfulFirstAttempts.total).toEqual({ n: 5, medianMs: 300_000, p90Ms: 500_000 });
});

test('runner minutes per workflow and job, last job, and first failure are computed from normalized jobs', () => {
  const jobs = [
    job(1, 'req-a', 0, 60, { id: 1 }),
    job(1, 'req-b', 0, 50, { id: 2, conclusion: 'failure', workflow: 'Web Tests' }),
    job(1, 'early-fail', 0, 50, { id: 3, conclusion: 'failure' }),
    job(1, 'late-fast-fail', 20, 30, { id: 4, conclusion: 'timed_out', workflow: 'Web Tests' }),
    job(1, 'tail-job', 10, 90, { id: 5, workflow: 'Other Workflow' }),
  ];
  const report = build([run(1, 1, 'sha-w')], { 1: jobs });
  const view = report.revisions[0]!.allAttempts;
  expect(view.firstFailure).toMatchObject({ job: 'late-fast-fail', conclusion: 'timed_out', minutesAfterTrigger: 0.5 });
  expect(view.lastJob).toEqual({ job: 'tail-job', conclusion: 'success' });
  expect(view.lastRequiredJob).toEqual({ job: 'req-a', conclusion: 'success' });
  expect(report.lastJobs.find(j => j.job === 'tail-job')).toMatchObject({ allAttempts: 1, allAttemptsRequired: 0 });
  expect(report.lastJobs.find(j => j.job === 'req-a')).toMatchObject({ allAttemptsRequired: 1 });
  expect(report.runnerMinutes.byWorkflow.find(w => w.workflow === 'Web Tests')!.allAttemptsMinutes).toBe(1);
  expect(report.runnerMinutes.byJob.find(j => j.job === 'tail-job')).toMatchObject({ workflow: 'Other Workflow', firstAttemptMinutes: 1.33 });
  expect(report.runnerMinutes.byWorkflow.find(w => w.workflow === 'Integration Tests')!.firstAttemptMinutes).toBe(1.83);
});

test('required names come from the ruleset and grouping groups runs of one revision', () => {
  const rulesets = [
    { id: 1, name: 'tag', target: 'tag', enforcement: 'active' },
    { id: 2, name: 'main-off', target: 'branch', enforcement: 'disabled' },
    { id: 3, name: 'other', target: 'branch', enforcement: 'active' },
    { id: 13898674, name: 'main', target: 'branch', enforcement: 'active' },
  ];
  expect(selectRuleset(rulesets)).toEqual({ id: 13898674, name: 'main' });
  expect(() => selectRuleset(rulesets.slice(0, 2))).toThrow('No active branch ruleset');
  expect(extractRequiredChecks({
    rules: [{ type: 'deletion' }, { type: 'required_status_checks', parameters: { required_status_checks: [{ context: 'web-tests' }, { context: 'server-tests' }, { context: 'web-tests' }] } }],
  })).toEqual(['server-tests', 'web-tests']);

  const runs = [run(1, 10, 'sha-1', 0), run(2, 10, 'sha-1', 0, { name: 'Web Tests' }), run(3, 10, 'sha-2', 100), run(4, null, 'sha-3', 200, { pull_requests: [] })];
  const jobsByRun = {
    1: [job(1, 'req-a', 0, 10)], 2: [job(2, 'req-b', 0, 10)], 3: [job(3, 'req-a', 0, 10), job(3, 'req-b', 0, 10)], 4: [],
  };
  const report = build(runs, jobsByRun, ['req-a', 'req-b'], 2);
  expect(report.sample.revisions).toBe(2);
  expect(report.sample.workflowRuns).toBe(2);
  expect(report.revisions[0]!.headSha).toBe('sha-3');
  expect(report.revisions[1]!.pr).toBe(10);
  expect(report.revisions[1]!.allAttempts.succeeded).toBe(true);
});

test('parseReportArgs validates count and repo and rejects dropped flags', () => {
  expect(parseReportArgs(['--count=25', '--json'])).toMatchObject({ count: 25, json: true });
  for (const args of [['--count', '0'], ['--count', '501'], ['--repo', 'bad'], ['--input', 'x'], ['--save-raw', 'x'], ['--run-id', '1']]) {
    expect(() => parseReportArgs(args)).toThrow();
  }
});

test('CLI fetches ruleset, runs and all job attempts via gh GET and prints JSON and Markdown', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'ci-report-cli-'));
  dirs.push(dir);
  const bin = join(dir, 'bin'), fixtures = join(dir, 'fixtures');
  mkdirSync(bin, { recursive: true });
  mkdirSync(fixtures, { recursive: true });
  const callsLog = join(dir, 'calls.log');
  writeFileSync(join(fixtures, 'rulesets.json'), JSON.stringify([{ id: 13898674, name: 'main', target: 'branch', enforcement: 'active' }]));
  writeFileSync(join(fixtures, 'ruleset.json'), JSON.stringify({ rules: [{ type: 'required_status_checks', parameters: { required_status_checks: [{ context: 'req-a' }, { context: 'req-b' }] } }] }));
  writeFileSync(join(fixtures, 'runs.json'), JSON.stringify({ workflow_runs: [run(101, 1, 'sha-101'), run(102, 2, 'sha-102')] }));
  writeFileSync(join(fixtures, 'jobs-101.json'), JSON.stringify({ jobs: [job(101, 'req-a', 0, 30), job(101, 'req-b', 0, 40)], total_count: 2 }));
  writeFileSync(join(fixtures, 'jobs-102.json'), JSON.stringify({ jobs: [job(102, 'req-a', 0, 20), job(102, 'req-b', 0, 25)], total_count: 2 }));

  const stub = join(bin, 'gh');
  writeFileSync(stub, [
    '#!/bin/sh',
    '[ "$1" = api ] && [ "$2" = --method ] && [ "$3" = GET ] || exit 7',
    'echo "$1 $2 $3 $4" >> "$GH_CALLS_LOG"',
    'case "$4" in',
    '  *rulesets?per_page=100) cat "$GH_FIXTURE_DIR/rulesets.json" ;;',
    '  *rulesets/13898674) cat "$GH_FIXTURE_DIR/ruleset.json" ;;',
    '  *actions/runs?event=pull_request*) cat "$GH_FIXTURE_DIR/runs.json" ;;',
    '  *actions/runs/101/jobs*) cat "$GH_FIXTURE_DIR/jobs-101.json" ;;',
    '  *actions/runs/102/jobs*) cat "$GH_FIXTURE_DIR/jobs-102.json" ;;',
    '  *) exit 9 ;;',
    'esac',
    '',
  ].join('\n'));
  chmodSync(stub, 0o755);
  const root = resolve(import.meta.dir, '../..');
  const env = { ...process.env, PATH: `${bin}:${process.env.PATH}`, GH_FIXTURE_DIR: fixtures, GH_CALLS_LOG: callsLog, GITHUB_REPOSITORY: 'cfal/garcon' };

  const jsonRun = Bun.spawnSync([process.execPath, 'run', 'ci:report', '--json'], { cwd: root, env, stdout: 'pipe', stderr: 'pipe' });
  expect(jsonRun.exitCode, jsonRun.stderr.toString()).toBe(0);
  const parsed = JSON.parse(jsonRun.stdout.toString());
  expect(parsed.requiredChecks).toEqual(['req-a', 'req-b']);
  expect(parsed.sample.revisions).toBe(2);
  expect(parsed.timing.allAttemptsSuccess.total).toEqual({ n: 2, medianMs: 25_000, p90Ms: 40_000 });

  const mdRun = Bun.spawnSync([process.execPath, 'scripts/ci-report.ts'], { cwd: root, env, stdout: 'pipe', stderr: 'pipe' });
  expect(mdRun.exitCode, mdRun.stderr.toString()).toBe(0);
  const md = mdRun.stdout.toString();
  for (const heading of ['# CI report for cfal/garcon', '## Time from trigger to required checks', '## Runner minutes', '## Job that finished last', '## Cancellations and retries', '## First failure']) {
    expect(md).toContain(heading);
  }
  expect(md).toContain('0m 25s / 0m 40s (n=2)');

  const calls = (await Bun.file(callsLog).text()).trim().split('\n');
  expect(calls.length).toBeGreaterThanOrEqual(6);
  for (const line of calls) expect(line.startsWith('api --method GET ')).toBe(true);
  expect(calls.some(line => line.includes('/logs') || line.includes('/artifacts'))).toBe(false);
  expect(renderMarkdown(parsed)).toContain('## Runner minutes');
});

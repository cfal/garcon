import { expect, test } from 'bun:test';
import { renderReport, type Job, type Run } from '../ci-report.ts';

const at = (minute: number) => new Date(Date.parse('2027-01-01T00:00:00Z') + minute * 60_000).toISOString();

function job(name: string, created: number, started: number, completed: number, more: Partial<Job> = {}): Job {
  return {
    name, workflow_name: 'W', run_attempt: 1, conclusion: 'success', runner_id: 1,
    created_at: at(created), started_at: at(started), completed_at: at(completed), ...more,
  };
}

function run(id: number, number: number, created = 0, head_sha = 'sha'): Run {
  return { id, head_sha, created_at: at(created), pull_requests: [{ number }] };
}

function report(runs: Run[], ...jobs: Job[][]) {
  const text = renderReport(runs, new Map(runs.map((entry, index) => [entry.id, jobs[index]])), ['a', 'b']);
  return {
    text, first: /first attempt: (.*)/.exec(text)![1], all: /including retries: (.*)/.exec(text)![1], total: /Runner minutes: (.*)/.exec(text)![1],
    row: (name: string) => text.split('\n').find(line => line.startsWith(`| W | ${name} |`)),
  };
}

test('a revision is green when its last required check passed, and jobs report waiting and running apart', () => {
  const result = report([run(1, 1)], [job('a', 0, 2, 10), job('b', 1, 4, 30), job('other', 0, 0, 50, { conclusion: 'timed_out' })]);
  expect(result.first).toBe('30.0 / 30.0 (1 revisions)');
  expect(result.total).toBe('84.0, of which retries 0.0');
  expect(result.row('b')).toBe('| W | b | 1 | 0 | 0 | 0 | 3.0 / 3.0 | 26.0 / 26.0 | 26.0 | 1 |');
  expect(result.row('other')).toBe('| W | other | 1 | 0 | 1 | 0 | 0.0 / 0.0 | 50.0 / 50.0 | 50.0 | 0 |');
});

test('a check the plan skips satisfies the revision without setting its time, and a missing check does not', () => {
  const skipped = job('b', 0, 90, 90, { conclusion: 'skipped', runner_id: 0 });
  expect(report([run(1, 1)], [job('a', 0, 0, 20), skipped]).all).toBe('20.0 / 20.0 (1 revisions)');
  expect(report([run(1, 1)], [job('a', 0, 0, 20)]).all).toBe('- (0 revisions)');
});

test('the median and P90 run over the revisions', () => {
  const ends = [10, 20, 30];
  expect(report(ends.map(end => run(end, end)), ...ends.map(end => [job('a', 0, 0, end), job('b', 0, 0, 1)])).all).toBe('20.0 / 30.0 (3 revisions)');
});

test('jobs cancelled before they got a runner cost nothing', () => {
  const result = report([run(1, 1)], [job('a', 0, 5, 900, { conclusion: 'cancelled', runner_id: 0 }), job('a', 0, 0, 1, { conclusion: 'cancelled' })]);
  expect(result.row('a')).toBe('| W | a | 1 | 0 | 0 | 2 | 0.0 / 0.0 | 1.0 / 1.0 | 1.0 | 0 |');
});

test('retries count apart from first attempts, and jobs that a partial rerun lists again count once', () => {
  const passed = job('a', 0, 0, 10);
  const result = report([run(1, 1)], [
    passed, job('b', 0, 0, 20, { conclusion: 'failure' }), { ...passed, run_attempt: 2, created_at: at(30) }, job('b', 30, 31, 40, { run_attempt: 2 }),
  ]);
  expect(result.first).toBe('- (0 revisions)');
  expect(result.all).toBe('40.0 / 40.0 (1 revisions)');
  expect(result.total).toBe('39.0, of which retries 9.0');
});

test('a newer failed run outranks an older successful retry, and pull requests that share a commit stay apart', () => {
  const green = [job('a', 0, 0, 20), job('b', 0, 0, 60, { run_attempt: 2 })];
  expect(report([run(2, 1, 30), run(1, 1)], [job('a', 30, 30, 40, { conclusion: 'failure' })], green).all).toBe('- (0 revisions)');
  expect(report([run(1, 1), run(2, 2)], [green[0]], [green[1]]).all).toBe('- (0 revisions)');
});

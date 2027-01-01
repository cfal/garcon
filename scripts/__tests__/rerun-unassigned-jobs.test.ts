import { expect, test } from 'bun:test';
import { readdirSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { decideRerun, MAX_ATTEMPTS, SUMMARY_JOB, type GithubGet } from '../rerun-unassigned-jobs.ts';

const REPOSITORY = 'example/project';
const HEAD = 'a'.repeat(40);
const NEWER = 'b'.repeat(40);
const DROPPED = 'The job was not acquired by Runner of type hosted even after multiple attempts';
const workflows = resolve(import.meta.dir, '../../.github/workflows');

interface FakeJob {
  name: string;
  conclusion: string;
  annotation?: string;
  steps?: { name: string; conclusion: string }[];
}

interface Scenario {
  run?: Record<string, unknown>;
  jobs?: FakeJob[];
  branchHead?: string;
  openPullHeads?: string[];
}

const darwinDropped: FakeJob = { name: 'darwin', conclusion: 'cancelled', annotation: DROPPED };
const summaryFailed: FakeJob = { name: SUMMARY_JOB, conclusion: 'failure', annotation: 'Process completed with exit code 1.' };
const linuxPassed: FakeJob = { name: 'Linux distribution (glibc)', conclusion: 'success' };
const pullRequest = { event: 'pull_request', head_branch: 'topic/one', head_repository: { owner: { login: 'contributor' } } };

function decide(scenario: Scenario, attempt = 1) {
  const jobs = scenario.jobs ?? [linuxPassed, darwinDropped];
  const responses: Record<string, unknown> = {
    [`repos/${REPOSITORY}/actions/runs/7`]: {
      event: 'push', status: 'completed', run_attempt: attempt, head_branch: 'main', head_sha: HEAD,
      head_repository: { owner: { login: 'example' } }, ...scenario.run,
    },
    [`repos/${REPOSITORY}/actions/runs/7/attempts/${attempt}/jobs?per_page=100`]: {
      jobs: jobs.map(({ name, conclusion, steps }, id) => ({ id, name, conclusion, steps })),
    },
    [`repos/${REPOSITORY}/commits/main`]: { sha: scenario.branchHead ?? HEAD },
    [`repos/${REPOSITORY}/commits/v1.2.3`]: { sha: HEAD },
    [`repos/${REPOSITORY}/pulls?state=open&head=contributor%3Atopic%2Fone`]:
      (scenario.openPullHeads ?? [HEAD]).map(sha => ({ head: { sha } })),
  };
  jobs.forEach(({ annotation }, id) => {
    responses[`repos/${REPOSITORY}/check-runs/${id}/annotations`] = annotation ? [{ message: annotation }] : [];
  });
  const api: GithubGet = endpoint => {
    if (!(endpoint in responses)) throw new Error(`Unexpected request: ${endpoint}`);
    return responses[endpoint];
  };
  return decideRerun({ repository: REPOSITORY, runId: 7, attempt }, api);
}

test.each<[string, Scenario]>([
  ['the current main commit', {}],
  ['a release tag', { run: { head_branch: 'v1.2.3' } }],
  ['an open pull request whose summary check failed with it', { run: pullRequest, jobs: [darwinDropped, summaryFailed] }],
  ['several dropped jobs', { jobs: [darwinDropped, { ...darwinDropped, name: 'native / iOS unsigned simulator app' }] }],
])('reruns jobs that never got a runner on %s', async (_, scenario) => {
  expect(await decide(scenario)).toMatchObject({ rerun: true });
});

test.each<[string, Scenario, string]>([
  ['main has a newer commit', { branchHead: NEWER }, 'no longer current'],
  ['the pull request has a newer commit', { run: pullRequest, openPullHeads: [NEWER] }, 'no longer current'],
  ['the pull request is closed or merged', { run: pullRequest, openPullHeads: [] }, 'no longer current'],
  ['the fork was deleted', { run: { ...pullRequest, head_repository: null } }, 'no longer current'],
  ['the run was cancelled while waiting for a runner',
    { jobs: [{ name: 'darwin', conclusion: 'cancelled', annotation: 'The run was canceled by @someone.' }] }, 'no job was dropped'],
  ['a newer run cancelled it while it waited',
    { jobs: [{ name: 'darwin', conclusion: 'cancelled', annotation: 'Canceling since a higher priority waiting request exists' }] },
    'no job was dropped'],
  ['another job really failed',
    { jobs: [darwinDropped, { name: 'Linux distribution (glibc)', conclusion: 'failure', annotation: 'Process completed with exit code 1.' }] },
    'Linux distribution (glibc)'],
  ['a newer attempt is running', { run: { status: 'in_progress' } }, 'newer attempt'],
  ['a newer attempt has finished', { run: { run_attempt: 2 } }, 'newer attempt'],
])('leaves the run alone when %s', async (_, scenario, reason) => {
  const decision = await decide(scenario);
  expect(decision.rerun).toBe(false);
  expect(decision.reason).toContain(reason);
});

test('stops at the attempt limit', async () => {
  expect(await decide({}, MAX_ATTEMPTS - 1)).toMatchObject({ rerun: true });
  expect(await decide({}, MAX_ATTEMPTS)).toMatchObject({ rerun: false });
});

interface WorkflowJob {
  name?: string;
  needs?: string[];
  if?: string;
  permissions?: Record<string, string>;
  'runs-on'?: string;
  strategy?: { matrix?: { include?: { runner?: string }[] } };
  steps?: { uses?: string; run?: string; with?: Record<string, unknown>; env?: Record<string, string> }[];
}

interface Workflow {
  name: string;
  on: Record<string, { workflows?: string[]; types?: string[] }>;
  permissions?: Record<string, string>;
  jobs: Record<string, WorkflowJob>;
}

const load = (file: string) => Bun.YAML.parse(readFileSync(resolve(workflows, file), 'utf8')) as Workflow;
const retry = load('rerun-unassigned-jobs.yml');

test('every workflow with a macOS job is retried', () => {
  const usesMac = ({ jobs }: Workflow) => Object.values(jobs).some(job =>
    [job['runs-on'], ...(job.strategy?.matrix?.include ?? []).map(row => row.runner)]
      .some(runner => runner?.startsWith('macos-')));
  const names = readdirSync(workflows).filter(file => file.endsWith('.yml')).map(load).filter(usesMac).map(({ name }) => name);
  expect(retry.on).toEqual({ workflow_run: { workflows: names.sort(), types: ['completed'] } });
});

test('the retry job runs only trusted code with the permissions it needs', () => {
  expect(retry.permissions).toEqual({});
  const { rerun } = retry.jobs;
  expect(rerun.permissions).toEqual({ actions: 'write', checks: 'read', contents: 'read', 'pull-requests': 'read' });
  const checkout = rerun.steps?.find(step => step.uses?.startsWith('actions/checkout@'));
  expect(checkout?.with).toEqual({ 'persist-credentials': false });
  for (const step of rerun.steps ?? []) {
    if (step.uses) expect(step.uses).toMatch(/^[^@]+@[0-9a-f]{40}$/);
    expect(step.run ?? '').not.toContain('${{');
  }
});

test('the ignored summary check only reports the results of other build jobs', () => {
  const { jobs } = load('build-exe.yml');
  expect(jobs['build-exe']?.name).toBe('Linux distribution (${{ matrix.libc }})');
  const summary = jobs['build-check'];
  expect(summary?.name).toBe(SUMMARY_JOB);
  expect(summary?.needs).toEqual(['version', 'web', 'build-exe', 'darwin']);
  expect(summary?.steps).toHaveLength(1);
});

test('planned exclusions neither request nor prevent a retry for an unassigned runner', async () => {
  const linuxSkipped = { name: 'Linux distribution', conclusion: 'skipped' };
  const darwinSkipped = { name: 'darwin', conclusion: 'skipped' };
  const archivesSkipped = { name: 'Verify rolling archives', conclusion: 'skipped' };
  const linuxDropped = { ...darwinDropped, name: linuxPassed.name };
  const retry = async (...jobs: FakeJob[]) => (await decide({ run: pullRequest, jobs: [...jobs, archivesSkipped] })).rerun;
  expect(await retry(linuxSkipped, darwinSkipped, summaryFailed)).toBe(false);
  expect(await retry(linuxDropped, darwinSkipped, summaryFailed)).toBe(true);
  expect(await retry(linuxSkipped, darwinDropped, summaryFailed)).toBe(true);
  expect(await retry(linuxPassed, darwinSkipped, { ...summaryFailed, conclusion: 'success' })).toBe(false);
  expect(await retry(linuxSkipped, darwinSkipped, { name: 'version', conclusion: 'failure' }, summaryFailed)).toBe(false);
});

test('macOS smoke retries an unassigned plan only when the prerequisite check explains its failure', async () => {
  const guard = load('rust-macos.yml').jobs['macos-smoke']!.steps?.[0];
  expect(guard).toMatchObject({ name: 'Require a successful plan', run: 'test "$PLAN_RESULT" = success' });
  const plan = { ...darwinDropped, name: 'plan' };
  const smoke = { name: 'macos-smoke', conclusion: 'failure' };
  const blocked = { ...smoke, steps: [{ name: 'Require a successful plan', conclusion: 'failure' }] };
  const retry = async (...jobs: FakeJob[]) => (await decide({ run: pullRequest, jobs })).rerun;
  expect(await retry(plan, blocked)).toBe(true);
  expect(await retry(plan, smoke)).toBe(false);
  expect(await retry(plan, { ...blocked, steps: [...blocked.steps, { name: 'Cleanup', conclusion: 'failure' }] })).toBe(false);
  expect(await retry(plan, { ...blocked, conclusion: 'cancelled' })).toBe(false);
  expect(await retry({ name: 'plan', conclusion: 'failure' }, blocked)).toBe(false);
  const passed = { name: 'plan', conclusion: 'success' };
  expect(await retry(passed, { ...smoke, conclusion: 'skipped' })).toBe(false);
  expect(await retry(passed, { ...darwinDropped, name: smoke.name })).toBe(true);
});

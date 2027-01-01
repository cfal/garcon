import { githubApi } from './release-github.js';

const RUNNER_NOT_ACQUIRED = 'The job was not acquired by Runner';
const ACCEPTED_CONCLUSIONS = new Set(['success', 'skipped', 'neutral']);
export const SUMMARY_JOB = 'build-exe';
export const MAX_ATTEMPTS = 20;

interface WorkflowRun {
  event: string;
  status: string;
  run_attempt: number;
  head_branch: string;
  head_sha: string;
  head_repository: { owner: { login: string } } | null;
}

interface Job {
  id: number;
  name: string;
  conclusion: string | null;
  steps?: { name: string; conclusion: string | null }[];
}

export interface RunAttempt {
  repository: string;
  runId: number;
  attempt: number;
}

export interface RerunDecision {
  rerun: boolean;
  reason: string;
}

export type GithubGet = (endpoint: string) => unknown;

const skip = (reason: string): RerunDecision => ({ rerun: false, reason });

async function neverGotRunner(repository: string, job: Job, api: GithubGet): Promise<boolean> {
  const annotations = await api(`repos/${repository}/check-runs/${job.id}/annotations`) as { message: string }[];
  return annotations.some(({ message }) => message.startsWith(RUNNER_NOT_ACQUIRED));
}

async function isCurrent(repository: string, run: WorkflowRun, api: GithubGet): Promise<boolean> {
  if (run.event === 'pull_request') {
    if (!run.head_repository) return false;
    const head = encodeURIComponent(`${run.head_repository.owner.login}:${run.head_branch}`);
    const pulls = await api(`repos/${repository}/pulls?state=open&head=${head}`) as { head: { sha: string } }[];
    return pulls.some(pull => pull.head.sha === run.head_sha);
  }
  const commit = await api(`repos/${repository}/commits/${encodeURIComponent(run.head_branch)}`) as { sha: string };
  return commit.sha === run.head_sha;
}

export async function decideRerun(
  { repository, runId, attempt }: RunAttempt,
  api: GithubGet = githubApi,
): Promise<RerunDecision> {
  if (attempt >= MAX_ATTEMPTS) return skip(`attempt ${attempt} reached the limit of ${MAX_ATTEMPTS}`);
  const run = await api(`repos/${repository}/actions/runs/${runId}`) as WorkflowRun;
  if (run.status !== 'completed' || run.run_attempt !== attempt) return skip('a newer attempt has started');

  const { jobs } = await api(
    `repos/${repository}/actions/runs/${runId}/attempts/${attempt}/jobs?per_page=100`,
  ) as { jobs: Job[] };
  const unassigned: string[] = [];
  const failed: Job[] = [];
  for (const job of jobs) {
    if (ACCEPTED_CONCLUSIONS.has(job.conclusion ?? '')) continue;
    if (await neverGotRunner(repository, job, api)) unassigned.push(job.name);
    else if (job.name !== SUMMARY_JOB) failed.push(job);
  }
  if (!unassigned.length) return skip('no job was dropped for lack of a runner');
  const failedSteps = failed[0]?.steps?.filter(step => !ACCEPTED_CONCLUSIONS.has(step.conclusion ?? ''));
  const blockedSmoke = unassigned.includes('plan') && failed.length === 1
    && failed[0]?.name === 'macos-smoke' && failed[0].conclusion === 'failure'
    && failedSteps?.length === 1 && failedSteps[0]?.name === 'Require a successful plan'
    && failedSteps[0].conclusion === 'failure';
  if (failed.length && !blockedSmoke) {
    return skip(`other jobs failed or were cancelled: ${failed.map(job => job.name).join(', ')}`);
  }
  if (!await isCurrent(repository, run, api)) return skip(`${run.head_sha} is no longer current`);
  return { rerun: true, reason: `no runner was available for ${unassigned.join(', ')}` };
}

function rerunFailedJobs({ repository, runId }: RunAttempt): void {
  const endpoint = `repos/${repository}/actions/runs/${runId}/rerun-failed-jobs`;
  const result = Bun.spawnSync(['gh', 'api', '--method', 'POST', endpoint], { stdout: 'ignore', stderr: 'pipe' });
  if (result.exitCode !== 0) throw new Error(`Rerun failed for ${runId}: ${result.stderr.toString()}`);
}

if (import.meta.main) {
  const target: RunAttempt = {
    repository: process.env.GITHUB_REPOSITORY ?? '',
    runId: Number(process.env.RUN_ID),
    attempt: Number(process.env.RUN_ATTEMPT),
  };
  if (!target.repository || !(target.runId > 0) || !(target.attempt > 0)) {
    throw new Error('Expected GITHUB_REPOSITORY, RUN_ID and RUN_ATTEMPT');
  }
  const { rerun, reason } = await decideRerun(target);
  if (rerun) rerunFailedJobs(target);
  console.log(`${rerun ? 'Rerunning' : 'Not rerunning'} run ${target.runId} attempt ${target.attempt}: ${reason}`);
}

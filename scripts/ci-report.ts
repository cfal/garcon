import { parseArgs } from 'node:util';

export interface Run {
  id: number; head_sha: string; created_at: string; pull_requests: { number: number }[];
}
export interface Job {
  name: string; workflow_name: string; run_attempt: number; conclusion: string | null; runner_id: number | null;
  created_at: string; started_at: string; completed_at: string | null;
}

const time = Date.parse;
const revisionOf = (run: Run) => `${run.pull_requests[0]?.number} ${run.head_sha}`;
const ran = (job: Job) => Boolean(job.runner_id && job.completed_at);
const waited = (job: Job) => Math.max(0, time(job.started_at) - time(job.created_at));
const took = (job: Job) => Math.max(0, time(job.completed_at!) - time(job.started_at));
const minutes = (ms: number) => (ms / 60_000).toFixed(1);
const spread = (values: number[]) => {
  const sorted = values.toSorted((a, b) => a - b);
  return sorted.length ? [0.5, 0.9].map(q => minutes(sorted[Math.ceil(q * sorted.length) - 1])).join(' / ') : '-';
};

export function renderReport(runs: Run[], jobsByRun: Map<number, Job[]>, required: string[]): string {
  const jobsOf = (run: Run) => jobsByRun.get(run.id)!.filter(job => job.run_attempt === 1 || !job.completed_at || time(job.completed_at) >= time(job.created_at));
  const revisions = [...Map.groupBy(runs, revisionOf).values()];
  const last: string[] = [], first: number[] = [], all: number[] = [];
  for (const group of revisions) {
    const start = Math.min(...group.map(run => time(run.created_at)));
    const jobs = group.toSorted((a, b) => time(a.created_at) - time(b.created_at))
      .flatMap(run => jobsOf(run).toSorted((a, b) => a.run_attempt - b.run_attempt));
    const finish = (candidates: Job[]) => {
      const checks = required.map(name => candidates.findLast(job => job.name === name));
      if (!checks.every(job => job?.conclusion === 'success' || job?.conclusion === 'skipped')) return;
      return checks.filter(job => job!.conclusion !== 'skipped').sort((a, b) => time(a!.completed_at!) - time(b!.completed_at!)).at(-1);
    };
    const attempt = finish(jobs.filter(job => job.run_attempt === 1)), final = finish(jobs);
    if (attempt) first.push(time(attempt.completed_at!) - start);
    if (final) { all.push(time(final.completed_at!) - start); last.push(final.name); }
  }
  const jobs = runs.flatMap(jobsOf);
  const rows = [...Map.groupBy(jobs, job => `${job.workflow_name} | ${job.name}`)].map(([name, group]) => {
    const executed = group.filter(ran), total = executed.reduce((sum, job) => sum + took(job), 0);
    const count = (conclusion: string) => group.filter(job => job.conclusion === conclusion).length;
    return { total, row: [
      name, executed.length, group.filter(job => job.run_attempt > 1).length, count('failure') + count('timed_out'), count('cancelled'),
      spread(executed.map(waited)), spread(executed.map(took)), minutes(total), last.filter(job => job === group[0].name).length,
    ] };
  }).filter(({ total }) => total > 0).sort((a, b) => b.total - a.total);
  return [
    `# CI report: ${revisions.length} pull request revisions, ${runs.length} runs`, '',
    'Minutes from the first trigger until every required check passed (median / P90):',
    `- on the first attempt: ${spread(first)} (${first.length} revisions)`,
    `- including retries: ${spread(all)} (${all.length} revisions)`, '',
    `Runner minutes: ${minutes(rows.reduce((sum, { total }) => sum + total, 0))}, of which retries ${minutes(
      jobs.filter(job => ran(job) && job.run_attempt > 1).reduce((sum, job) => sum + took(job), 0))}`, '',
    '| Workflow | Job | Ran | Retries | Failed | Cancelled | Waiting for a runner | Running | Total | Finished last |', '|---|---|---|---|---|---|---|---|---|---|',
    ...rows.map(({ row }) => `| ${row.join(' | ')} |`), '',
  ].join('\n');
}

async function gh<T>(endpoint: string, jq: string, ...flags: string[]): Promise<T[]> {
  const proc = Bun.spawn(['gh', 'api', '--method', 'GET', ...flags, `repos/{owner}/{repo}/${endpoint}`, '--jq', jq], { stderr: 'inherit' });
  const text = await new Response(proc.stdout).text();
  if (await proc.exited) throw new Error(`gh api failed for ${endpoint}`);
  return text.split('\n').filter(Boolean).map(line => JSON.parse(line));
}

if (import.meta.main) {
  const { values } = parseArgs({ options: { count: { type: 'string', default: '50' } } });
  const required = (await gh<{ context: string }>('rules/branches/main', '.[] | select(.type == "required_status_checks").parameters.required_status_checks[] | {context}')).map(check => check.context);
  const runs: Run[] = [];
  const revisions = () => new Set(runs.map(revisionOf));
  for (let page = 1; page <= 25 && revisions().size <= Number(values.count); page++) {
    const batch = await gh<Run>(`actions/runs?event=pull_request&per_page=100&page=${page}`, '.workflow_runs[] | {id, head_sha, created_at, pull_requests}');
    if (!batch.length) break;
    runs.push(...batch);
  }
  const wanted = new Set([...revisions()].slice(0, Number(values.count)));
  const selected = runs.filter(run => wanted.has(revisionOf(run)));
  const jobs = new Map<number, Job[]>();
  const queue = [...selected];
  await Promise.all(Array.from({ length: 8 }, async () => {
    for (let run = queue.shift(); run; run = queue.shift()) {
      jobs.set(run.id, await gh<Job>(`actions/runs/${run.id}/jobs?filter=all&per_page=100`,
        '.jobs[] | {name, workflow_name, run_attempt, conclusion, runner_id, created_at, started_at, completed_at}', '--paginate'));
    }
  }));
  console.log(renderReport(selected, jobs, required));
}

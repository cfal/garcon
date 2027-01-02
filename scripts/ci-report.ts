interface Run {
  id: number;
  head_sha: string;
  created_at: string;
}

interface Job {
  name: string;
  conclusion: string | null;
  run_attempt: number;
  runner_name: string | null;
  created_at: string;
  started_at: string;
  completed_at: string | null;
}

interface JobTotals {
  waits: number[];
  times: number[];
  failed: number;
  reruns: number;
  last: number;
}

const minutes = (from: string, to: string) => Math.max(0, Date.parse(to) - Date.parse(from)) / 60_000;
const sum = (values: number[]) => values.reduce((total, value) => total + value, 0);

function quantile(values: number[], share: number): string {
  const sorted = [...values].sort((left, right) => left - right);
  return (sorted[Math.ceil(sorted.length * share) - 1] ?? 0).toFixed(1);
}

export function renderCiReport(revisions: { trigger: string; jobs: Job[] }[]): string {
  const totals = new Map<string, JobTotals>();
  const elapsed: number[] = [];
  const runner: number[] = [];
  for (const { trigger, jobs } of revisions) {
    const ran = jobs.filter(job => job.runner_name && job.completed_at && job.completed_at >= job.created_at)
      .sort((left, right) => left.completed_at!.localeCompare(right.completed_at!));
    if (!ran.length) continue;
    elapsed.push(minutes(trigger, ran.at(-1)!.completed_at!));
    runner.push(sum(ran.map(job => minutes(job.started_at, job.completed_at!))));
    for (const job of ran) {
      const entry = totals.get(job.name) ?? { waits: [], times: [], failed: 0, reruns: 0, last: 0 };
      totals.set(job.name, entry);
      entry.waits.push(minutes(job.created_at, job.started_at));
      entry.times.push(minutes(job.started_at, job.completed_at!));
      if (job.conclusion === 'failure') entry.failed++;
      if (job.run_attempt > 1) entry.reruns++;
      if (job === ran.at(-1)) entry.last++;
    }
  }
  return [
    `Revisions: ${elapsed.length}. All times in minutes.`,
    `Until the last job finished: median ${quantile(elapsed, 0.5)}, P90 ${quantile(elapsed, 0.9)}.`,
    `Runner time: median ${quantile(runner, 0.5)}, P90 ${quantile(runner, 0.9)}.`,
    '',
    '| Job | Jobs | Total | Median run | Median wait | P90 wait | Failed | Reruns | Finished last |',
    '| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |',
    ...[...totals].sort(([, left], [, right]) => sum(right.times) - sum(left.times)).map(([name, job]) =>
      `| ${[name, job.times.length, sum(job.times).toFixed(0), quantile(job.times, 0.5), quantile(job.waits, 0.5),
        quantile(job.waits, 0.9), job.failed, job.reruns, job.last].join(' | ')} |`),
  ].join('\n');
}

async function api(path: string) {
  return JSON.parse(await Bun.$`gh api --paginate --slurp ${`repos/{owner}/{repo}/actions/runs${path}`}`.text()).flat();
}

if (import.meta.main) {
  const count = Number(process.argv[2] ?? 50);
  const revisions = new Map<string, Run[]>();
  for (let page = 1; revisions.size <= count && page <= 25; page++) {
    const path = `repos/{owner}/{repo}/actions/runs?event=pull_request&per_page=100&page=${page}`;
    const { workflow_runs }: { workflow_runs: Run[] } = await Bun.$`gh api ${path}`.json();
    for (const run of workflow_runs) revisions.set(run.head_sha, [...revisions.get(run.head_sha) ?? [], run]);
  }
  const measured = [];
  for (const runs of [...revisions.values()].slice(0, count)) {
    const pages = await Promise.all(runs.map(run => api(`/${run.id}/jobs?filter=all&per_page=100`)));
    measured.push({
      trigger: runs.map(run => run.created_at).sort()[0]!,
      jobs: pages.flat().flatMap((page: { jobs: Job[] }) => page.jobs),
    });
  }
  console.log(renderCiReport(measured));
}

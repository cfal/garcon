export interface RawRun {
  id: number; name?: string | null; conclusion?: string | null;
  head_sha?: string | null; run_attempt?: number | null; created_at?: string | null;
  pull_requests?: { number?: number | null }[] | null;
}

export interface RawJob {
  id: number; name: string; workflow_name?: string | null; run_attempt?: number | null;
  status?: string | null; conclusion?: string | null; created_at?: string | null;
  started_at?: string | null; completed_at?: string | null; runner_id?: number | null;
  runner_name?: string | null; steps?: unknown[] | null;
}

interface Job {
  id: number; run: number; runCreated: number; workflow: string; name: string; attempt: number; status: string;
  conclusion: string | null; created: number | null; started: number | null; end: number | null; assigned: boolean;
}

interface TimingTriple { totalMs: number; waitMs: number; runMs: number }
export interface SampleStats { n: number; medianMs: number | null; p90Ms: number | null }

const FAILURE_CONCLUSIONS = new Set(['failure', 'timed_out', 'startup_failure', 'action_required']);
const ACCEPTED_CONCLUSIONS = new Set(['success', 'skipped', 'neutral']);
const compareText = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);
const defined = <T>(values: readonly (T | null | undefined)[]): T[] => values.filter((v): v is T => v != null);
const roundMinutes = (ms: number): number => Math.round((ms / 60_000) * 100) / 100;
const timeMs = (value: string | null | undefined): number | null => {
  if (!value) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
};

export function summarizeSamples(values: readonly (number | null | undefined)[]): SampleStats {
  const sorted = values.filter((v): v is number => typeof v === 'number' && Number.isFinite(v)).sort((a, b) => a - b);
  if (sorted.length === 0) return { n: 0, medianMs: null, p90Ms: null };
  const at = (q: number) => sorted[Math.min(sorted.length - 1, Math.max(0, Math.ceil(q * sorted.length) - 1))]!;
  return { n: sorted.length, medianMs: Math.round(at(0.5)), p90Ms: Math.round(at(0.9)) };
}

function metricsOf(job: Job, now: number): { runMs: number; queueMs: number } {
  if (!job.assigned || job.started === null) return { runMs: 0, queueMs: 0 };
  const end = job.end ?? (job.status === 'completed' ? job.started : now);
  return { runMs: Math.max(0, end - job.started), queueMs: job.created === null ? 0 : Math.max(0, job.started - job.created) };
}

function histogram(values: readonly string[], limit?: number): { name: string; count: number }[] {
  const counts = new Map<string, number>();
  for (const value of values) counts.set(value, (counts.get(value) ?? 0) + 1);
  const rows = [...counts].map(([name, count]) => ({ name, count })).sort((a, b) => b.count - a.count || compareText(a.name, b.name));
  return limit ? rows.slice(0, limit) : rows;
}

export function extractRequiredChecks(ruleset: unknown): string[] {
  const rules = ruleset && typeof ruleset === 'object' ? (ruleset as { rules?: unknown }).rules : undefined;
  if (!Array.isArray(rules)) return [];
  const contexts = new Set<string>();
  for (const rule of rules) {
    if (!rule || typeof rule !== 'object' || (rule as { type?: unknown }).type !== 'required_status_checks') continue;
    const checks = (rule as { parameters?: { required_status_checks?: unknown } }).parameters?.required_status_checks;
    for (const check of Array.isArray(checks) ? checks : []) {
      const context = check && typeof check === 'object' ? (check as { context?: unknown }).context : undefined;
      if (typeof context === 'string' && context.length > 0) contexts.add(context);
    }
  }
  return [...contexts].sort(compareText);
}

export function selectRuleset(list: unknown): { id: number; name: string } {
  if (!Array.isArray(list)) throw new Error('Expected a ruleset list from GitHub.');
  const active = list.filter((e): e is { id: number; name?: string } =>
    !!e && typeof e === 'object' && typeof (e as { id?: unknown }).id === 'number'
    && (e as { target?: unknown }).target === 'branch' && (e as { enforcement?: unknown }).enforcement !== 'disabled');
  const chosen = active.find(e => e.name === 'main') ?? active[0];
  if (!chosen) throw new Error('No active branch ruleset found on the repository.');
  return { id: chosen.id, name: chosen.name ?? `ruleset-${chosen.id}` };
}

function normalizeJobs(run: RawRun, rawJobs: readonly RawJob[]): Job[] {
  return rawJobs.map(raw => {
    const name = typeof raw.runner_name === 'string' ? raw.runner_name.trim() : '';
    return {
      id: raw.id, run: run.id, runCreated: timeMs(run.created_at) ?? 0, workflow: raw.workflow_name || run.name || 'unknown', name: raw.name,
      attempt: raw.run_attempt && raw.run_attempt > 0 ? raw.run_attempt : 1,
      status: raw.status ?? 'unknown', conclusion: raw.conclusion || null,
      created: timeMs(raw.created_at), started: timeMs(raw.started_at), end: timeMs(raw.completed_at),
      assigned: (typeof raw.runner_id === 'number' && raw.runner_id > 0) || name.length > 0 || (Array.isArray(raw.steps) && raw.steps.length > 0),
    };
  }).filter(job => !isCarriedOver(job));
}

function isCarriedOver(job: Job): boolean {
  return job.attempt > 1 && job.created !== null && job.end !== null && job.end < job.created;
}

function chainTiming(jobs: readonly Job[], last: Job, triggerMs: number, endMs: number, now: number): TimingTriple {
  const totalMs = Math.max(0, endMs - triggerMs);
  let current: Job | undefined = last, waitMs = 0, runMs = 0;
  const seen = new Set<number>();
  while (current && !seen.has(current.id)) {
    const cur: Job = current;
    seen.add(cur.id);
    const { runMs: duration } = metricsOf(cur, now);
    if (duration > 0 && cur.started !== null && cur.created !== null) {
      const start = Math.max(cur.started, triggerMs), end = Math.min(cur.started + duration, endMs);
      waitMs += Math.max(0, Math.min(cur.started, endMs) - Math.max(cur.created, triggerMs));
      runMs += Math.max(0, end - start);
    }
    const queuedAt: number = cur.created ?? triggerMs, stopAt: number = cur.end ?? endMs;
    const preds = jobs.filter(p => !seen.has(p.id) && p.run === cur.run
      && p.end !== null && p.end <= queuedAt && p.end < stopAt && p.end >= triggerMs);
    current = preds.sort((a: Job, b: Job) => (b.end! - a.end!) || (a.id - b.id))[0];
  }
  const boundedWait = Math.min(waitMs, totalMs);
  return { totalMs, waitMs: boundedWait, runMs: Math.min(runMs, totalMs - boundedWait) };
}

function viewSummary(jobs: readonly Job[], requiredNames: readonly string[], triggerMs: number | null, now: number) {
  const required = defined(requiredNames.map(context =>
    jobs.filter(j => j.name === context)
      .sort((a, b) => (b.runCreated - a.runCreated) || (b.run - a.run) || (b.attempt - a.attempt) || (b.id - a.id))[0]));
  const allPresent = required.length === requiredNames.length && requiredNames.length > 0;
  const succeeded = allPresent && required.every(j => j.conclusion !== null && ACCEPTED_CONCLUSIONS.has(j.conclusion));
  const completed = allPresent && required.every(j => j.status === 'completed' && j.end !== null);
  const lastRequired = required.filter(j => j.conclusion !== 'skipped').sort((a, b) => ((b.end ?? 0) - (a.end ?? 0)) || (b.id - a.id))[0];
  const timing = (ok: boolean): TimingTriple | null =>
    ok && lastRequired?.end != null && triggerMs !== null ? chainTiming(jobs, lastRequired, triggerMs, lastRequired.end, now) : null;
  const lastJob = jobs.filter(j => j.status === 'completed' && j.conclusion !== 'skipped' && j.end !== null)
    .sort((a, b) => (b.end! - a.end!) || (b.id - a.id))[0];
  const firstFailure = jobs.filter(j => j.conclusion && FAILURE_CONCLUSIONS.has(j.conclusion))
    .sort((a, b) => ((a.end ?? a.started ?? Infinity) - (b.end ?? b.started ?? Infinity)) || (a.id - b.id))[0];
  return {
    succeeded,
    completed,
    timingToSuccess: timing(succeeded),
    timingToComplete: timing(completed),
    lastJob: lastJob ? { job: lastJob.name, conclusion: lastJob.conclusion } : null,
    lastRequiredJob: lastRequired ? { job: lastRequired.name, conclusion: lastRequired.conclusion } : null,
    firstFailure: firstFailure?.conclusion ? {
      job: firstFailure.name, conclusion: firstFailure.conclusion, attempt: firstFailure.attempt,
      minutesAfterTrigger: triggerMs !== null ? roundMinutes(((firstFailure.end ?? firstFailure.started ?? triggerMs) - triggerMs)) : null,
    } : null,
  };
}

const pullRequestOf = (run: RawRun): number | null => run.pull_requests?.find(pull => typeof pull?.number === 'number')?.number ?? null;

function groupRuns(runs: readonly RawRun[]): Map<string, RawRun[]> {
  const groups = new Map<string, RawRun[]>();
  for (const run of runs) {
    if (!run || typeof run.id !== 'number') continue;
    const key = run.head_sha ? `${pullRequestOf(run)}:${run.head_sha}` : `run:${run.id}`;
    groups.set(key, [...(groups.get(key) ?? []), run]);
  }
  return groups;
}

function topGroups(runs: readonly RawRun[], count: number): RawRun[][] {
  const triggerOf = (list: readonly RawRun[]) => Math.min(...list.map(r => timeMs(r.created_at) ?? Infinity));
  return [...groupRuns(runs).values()].sort((a, b) => triggerOf(b) - triggerOf(a)).slice(0, count);
}

function cohort(triples: readonly (TimingTriple | null)[]) {
  const present = defined(triples);
  return {
    total: summarizeSamples(present.map(t => t.totalMs)),
    wait: summarizeSamples(present.map(t => t.waitMs)),
    run: summarizeSamples(present.map(t => t.runMs)),
  };
}

export function buildCiReport(input: {
  repository: string; ruleset: { id: number; name: string }; requiredChecks: readonly string[];
  runs: readonly RawRun[]; jobsByRun: Readonly<Record<number | string, readonly RawJob[] | undefined>>;
  count: number; nowMs: number; jobFetchErrors?: number;
}) {
  const groups = topGroups(input.runs, input.count);
  const allJobs: Job[] = [];
  let revisionsWithRetries = 0;
  const revisions = groups.map(group => {
    const kept = [...group].sort((a, b) => (timeMs(b.created_at) ?? 0) - (timeMs(a.created_at) ?? 0)).slice(0, 30);
    const jobs = kept.flatMap(run => normalizeJobs(run, input.jobsByRun[run.id] ?? []));
    allJobs.push(...jobs);
    if (jobs.some(j => j.attempt > 1) || kept.some(r => (r.run_attempt ?? 1) > 1)) revisionsWithRetries++;
    const t = Math.min(...kept.map(r => timeMs(r.created_at) ?? Infinity));
    const trigger = Number.isFinite(t) ? t : null;
    const pr = pullRequestOf(kept[0]!);
    return {
      pr, headSha: kept[0]?.head_sha ?? '', triggerAt: trigger !== null ? new Date(trigger).toISOString() : null, runs: kept.length,
      firstAttempt: viewSummary(jobs.filter(j => j.attempt === 1), input.requiredChecks, trigger, input.nowMs),
      allAttempts: viewSummary(jobs, input.requiredChecks, trigger, input.nowMs),
    };
  });
  const wfTotals = new Map<string, { first: number; all: number }>();
  const jobTotals = new Map<string, { workflow: string; job: string; first: number; all: number }>();
  const attemptTotals = new Map<number, { jobs: number; ms: number }>();
  let firstMs = 0, allMs = 0, retryMs = 0, retryJobs = 0, cancelledFirstJobs = 0, cancelledAllJobs = 0, cancelledBeforeRunner = 0, cancelledFirstMs = 0, cancelledAllMs = 0;
  for (const job of allJobs) {
    const ms = metricsOf(job, input.nowMs).runMs, first = job.attempt === 1;
    allMs += ms; if (first) firstMs += ms; else { retryMs += ms; retryJobs++; }
    const w = wfTotals.get(job.workflow) ?? { first: 0, all: 0 };
    w.all += ms; if (first) w.first += ms; wfTotals.set(job.workflow, w);
    const key = JSON.stringify([job.workflow, job.name]);
    const jt = jobTotals.get(key) ?? { workflow: job.workflow, job: job.name, first: 0, all: 0 };
    jt.all += ms; if (first) jt.first += ms; jobTotals.set(key, jt);
    const at = attemptTotals.get(job.attempt) ?? { jobs: 0, ms: 0 };
    at.jobs++; at.ms += ms; attemptTotals.set(job.attempt, at);
    if (job.conclusion === 'cancelled') {
      cancelledAllJobs++; cancelledAllMs += ms;
      if (first) { cancelledFirstJobs++; cancelledFirstMs += ms; }
      if (!job.assigned) cancelledBeforeRunner++;
    }
  }
  const minuteRows = (first: number, all: number) => ({
    firstAttemptMinutes: roundMinutes(first), allAttemptsMinutes: roundMinutes(all), retryMinutes: roundMinutes(all - first),
  });
  const byWorkflow = [...wfTotals].map(([workflow, v]) => ({ workflow, ...minuteRows(v.first, v.all) }))
    .sort((a, b) => b.allAttemptsMinutes - a.allAttemptsMinutes || compareText(a.workflow, b.workflow));
  const byJob = [...jobTotals.values()].map(v => ({ workflow: v.workflow, job: v.job, ...minuteRows(v.first, v.all) }))
    .sort((a, b) => b.allAttemptsMinutes - a.allAttemptsMinutes || compareText(a.job, b.job));
  const lastCounts = new Map<string, { first: number; all: number; firstReq: number; allReq: number }>();
  for (const rev of revisions) {
    for (const [name, field] of [
      [rev.firstAttempt.lastJob?.job, 'first'], [rev.allAttempts.lastJob?.job, 'all'],
      [rev.firstAttempt.lastRequiredJob?.job, 'firstReq'], [rev.allAttempts.lastRequiredJob?.job, 'allReq'],
    ] as const) {
      if (!name) continue;
      const entry = lastCounts.get(name) ?? { first: 0, all: 0, firstReq: 0, allReq: 0 };
      entry[field]++; lastCounts.set(name, entry);
    }
  }
  const uniqueRuns = [...new Map(groups.flat().map(r => [r.id, r])).values()];
  const attemptRows = [...attemptTotals].map(([attempt, v]) => ({ attempt, jobAttempts: v.jobs, runnerMinutes: roundMinutes(v.ms) }))
    .sort((a, b) => a.attempt - b.attempt);
  return {
    version: 1 as const,
    repository: input.repository,
    ruleset: input.ruleset,
    requiredChecks: [...input.requiredChecks],
    sample: {
      requested: input.count, revisions: revisions.length, workflowRuns: uniqueRuns.length,
      from: revisions.map(r => r.triggerAt).filter(Boolean).sort()[0] ?? null,
      to: [...revisions.map(r => r.triggerAt).filter(Boolean)].sort().at(-1) ?? null,
      jobFetchErrors: input.jobFetchErrors ?? 0,
    },
    timing: {
      successfulFirstAttempts: cohort(revisions.map(r => r.firstAttempt.timingToSuccess)),
      allAttemptsSuccess: cohort(revisions.map(r => r.allAttempts.timingToSuccess)),
      firstAttemptComplete: cohort(revisions.map(r => r.firstAttempt.timingToComplete)),
      allAttemptsComplete: cohort(revisions.map(r => r.allAttempts.timingToComplete)),
    },
    runnerMinutes: {
      firstAttemptTotal: roundMinutes(firstMs), allAttemptsTotal: roundMinutes(allMs), retryTotal: roundMinutes(allMs - firstMs), byWorkflow, byJob,
    },
    lastJobs: [...lastCounts].map(([job, v]) => ({
      job, firstAttempt: v.first, allAttempts: v.all, firstAttemptRequired: v.firstReq, allAttemptsRequired: v.allReq,
    })).sort((a, b) => b.allAttemptsRequired - a.allAttemptsRequired || b.allAttempts - a.allAttempts || compareText(a.job, b.job)),
    cancellations: {
      cancelledRuns: uniqueRuns.filter(r => r.conclusion === 'cancelled').length,
      cancelledJobAttemptsFirstAttempt: cancelledFirstJobs,
      cancelledJobAttemptsAllAttempts: cancelledAllJobs,
      cancelledBeforeRunnerJobs: cancelledBeforeRunner,
      cancelledRunnerMinutesFirstAttempt: roundMinutes(cancelledFirstMs),
      cancelledRunnerMinutesAllAttempts: roundMinutes(cancelledAllMs),
    },
    retries: {
      retriedRuns: uniqueRuns.filter(r => (r.run_attempt ?? 1) > 1).length,
      revisionsWithRetries,
      retriedJobAttempts: retryJobs,
      retryRunnerMinutes: roundMinutes(retryMs),
      byAttempt: attemptRows,
    },
    firstFailure: {
      firstAttemptRevisions: revisions.filter(r => r.firstAttempt.firstFailure).length,
      allAttemptsRevisions: revisions.filter(r => r.allAttempts.firstFailure).length,
      topJobs: histogram(defined(revisions.map(r => r.allAttempts.firstFailure?.job)), 10),
    },
    revisions,
  };
}

export type CiReport = ReturnType<typeof buildCiReport>;

const fmtDuration = (ms: number | null): string => {
  if (ms === null) return 'n/a';
  const s = Math.max(0, Math.round(ms / 1000)), h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60);
  return h > 0 ? `${h}h ${String(m).padStart(2, '0')}m ${String(s % 60).padStart(2, '0')}s` : `${m}m ${String(s % 60).padStart(2, '0')}s`;
};
const fmtStats = (s: SampleStats): string => `${fmtDuration(s.medianMs)} / ${fmtDuration(s.p90Ms)} (n=${s.n})`;
const cell = (value: unknown): string => String(value ?? 'n/a').replaceAll('|', '\\|').replaceAll('\n', ' ');

export function renderMarkdown(report: CiReport): string {
  const out: string[] = [];
  const push = (...items: string[]) => { out.push(...items); };
  const table = (head: readonly string[], rows: readonly (readonly unknown[])[]) =>
    push(`| ${head.join(' | ')} |`, `|${head.map(() => '---').join('|')}|`, ...rows.map(r => `| ${r.map(cell).join(' | ')} |`), '');
  const s = report.sample;
  push(
    `# CI report for ${report.repository}`, '',
    `Filters: event=pull_request, last ${s.requested} requested (analyzed ${s.revisions} revisions across ${s.workflowRuns} workflow runs, ${s.jobFetchErrors} job-fetch failures). Window: ${s.from ?? 'n/a'} to ${s.to ?? 'n/a'}.`,
    `Required checks from ruleset ${report.ruleset.name} (${report.ruleset.id}): ${report.requiredChecks.map(c => `\`${c}\``).join(', ')}.`, '',
    '## Time from trigger to required checks', '',
    'Along each revision\'s critical chain to its last required check inside that workflow (one binding predecessor per step, so parallel jobs are not counted twice), waiting is runner queue time (`started_at - created_at`) and running is execution on a runner; total also includes small dependency/retry gaps. Each median and P90 is computed over per-revision values, never summed.', '',
  );
  const rows: [string, keyof CiReport['timing']][] = [
    ['Successful first attempts', 'successfulFirstAttempts'], ['All attempts, all succeeded', 'allAttemptsSuccess'],
    ['First attempt, all completed', 'firstAttemptComplete'], ['All attempts, all completed', 'allAttemptsComplete'],
  ];
  table(['Cohort', 'Total median / P90 (n)', 'Waiting for runner median / P90 (n)', 'Running median / P90 (n)'],
    rows.map(([label, key]) => [label, fmtStats(report.timing[key].total), fmtStats(report.timing[key].wait), fmtStats(report.timing[key].run)]));

  const r = report.runnerMinutes;
  push('## Runner minutes', '', `Totals: first attempt ${r.firstAttemptTotal} min, all attempts ${r.allAttemptsTotal} min, attempts after 1 ${r.retryTotal} min (runner execution only; jobs cancelled before a runner cost 0).`, '');
  table(['Workflow', 'First-attempt min', 'All-attempts min', 'Retry min'],
    r.byWorkflow.map(row => [row.workflow, row.firstAttemptMinutes, row.allAttemptsMinutes, row.retryMinutes]));
  push('<details><summary>Runner minutes by job</summary>', '');
  table(['Workflow', 'Job', 'First-attempt min', 'All-attempts min', 'Retry min'],
    r.byJob.filter(row => row.allAttemptsMinutes > 0).map(row => [row.workflow, row.job, row.firstAttemptMinutes, row.allAttemptsMinutes, row.retryMinutes]));
  push('</details>', '');

  push('## Job that finished last', '');
  table(['Job', 'Last (1st attempt)', 'Last (all attempts)', 'Last required (1st attempt)', 'Last required (all attempts)'],
    report.lastJobs.map(j => [j.job, j.firstAttempt, j.allAttempts, j.firstAttemptRequired, j.allAttemptsRequired]));

  const c = report.cancellations, rt = report.retries;
  push(
    '## Cancellations and retries', '',
    `- Cancelled workflow runs: ${c.cancelledRuns}; cancelled job attempts: ${c.cancelledJobAttemptsFirstAttempt} on attempt 1, ${c.cancelledJobAttemptsAllAttempts} across all attempts.`,
    `- Jobs cancelled before getting a runner: ${c.cancelledBeforeRunnerJobs} (0 runner minutes); runner minutes on cancelled jobs: ${c.cancelledRunnerMinutesAllAttempts} min.`,
    `- Retried runs: ${rt.retriedRuns}; revisions with retried jobs: ${rt.revisionsWithRetries}; attempts after 1: ${rt.retriedJobAttempts} (${rt.retryRunnerMinutes} runner-min).`, '',
  );
  table(['Attempt', 'Job attempts', 'Runner minutes'], rt.byAttempt.map(a => [a.attempt, a.jobAttempts, a.runnerMinutes]));

  push('## First failure', '', `Revisions with a failing job: ${report.firstFailure.firstAttemptRevisions} on attempt 1, ${report.firstFailure.allAttemptsRevisions} across all attempts.`);
  push(`Most frequent first failures (all attempts): ${report.firstFailure.topJobs.map(j => `${j.name} (${j.count})`).join(', ') || 'none'}.`, '');
  table(['PR', 'Head', 'Total to last required success (1st / all)', 'First failure (all attempts)'],
    report.revisions.map(rev => [
      rev.pr ?? rev.headSha.slice(0, 8), rev.headSha.slice(0, 8),
      `${fmtDuration(rev.firstAttempt.timingToSuccess?.totalMs ?? null)} / ${fmtDuration(rev.allAttempts.timingToSuccess?.totalMs ?? null)}`,
      rev.allAttempts.firstFailure ? `${rev.allAttempts.firstFailure.job} (${rev.allAttempts.firstFailure.conclusion}, attempt ${rev.allAttempts.firstFailure.attempt})` : 'none',
    ]));
  return out.join('\n');
}

interface CliOptions { count: number; repository: string | null; json: boolean; help: boolean }

export function parseReportArgs(args: readonly string[]): CliOptions {
  const options: CliOptions = { count: 50, repository: process.env.GITHUB_REPOSITORY ?? null, json: false, help: false };
  for (let i = 0; i < args.length; i++) {
    const arg = args[i]!;
    const value = (inline?: string): string => {
      if (inline !== undefined) return inline;
      const next = args[++i];
      if (next === undefined) throw new Error(`Missing value for ${arg}`);
      return next;
    };
    if (arg === '--help' || arg === '-h') options.help = true;
    else if (arg === '--json') options.json = true;
    else if (arg === '--count' || arg.startsWith('--count=')) {
      const raw = value(arg.startsWith('--count=') ? arg.slice(8) : undefined);
      if (!/^[1-9]\d*$/.test(raw) || Number(raw) > 500) throw new Error('--count must be between 1 and 500.');
      options.count = Number(raw);
    } else if (arg === '--repo' || arg.startsWith('--repo=')) {
      options.repository = value(arg.startsWith('--repo=') ? arg.slice(7) : undefined);
      if (!/^[^/\s]+\/[^/\s]+$/.test(options.repository)) throw new Error(`Invalid repository: ${options.repository}`);
    } else throw new Error(`Unknown argument: ${arg}`);
  }
  return options;
}

async function ghApi(endpoint: string): Promise<unknown> {
  const proc = Bun.spawn(['gh', 'api', '--method', 'GET', endpoint], { stdout: 'pipe', stderr: 'pipe' });
  const timer = setTimeout(() => proc.kill('SIGKILL'), 45_000);
  try {
    const [stdout, stderr, code] = await Promise.all([new Response(proc.stdout).text(), new Response(proc.stderr).text(), proc.exited]);
    if (code !== 0) throw new Error(`gh api failed for ${endpoint}: ${stderr.slice(0, 200)}`);
    return JSON.parse(stdout);
  } finally {
    clearTimeout(timer);
  }
}

function defaultRepository(explicit: string | null): string {
  if (explicit) return explicit;
  const url = Bun.spawnSync(['git', 'config', '--get', 'remote.origin.url'], { stdout: 'pipe', stderr: 'ignore' }).stdout.toString().trim();
  const match = /github\.com[:/]([^/]+\/[^/]+?)(?:\.git)?$/.exec(url);
  if (!match) throw new Error('Pass --repo owner/repo when no GitHub origin remote is configured.');
  return match[1]!;
}

async function fetchJobsForRun(repo: string, runId: number): Promise<RawJob[]> {
  const jobs: RawJob[] = [];
  for (let page = 1; page <= 10; page++) {
    const data = await ghApi(`repos/${repo}/actions/runs/${runId}/jobs?filter=all&per_page=100&page=${page}`) as { jobs?: RawJob[] };
    const batch = data.jobs ?? [];
    jobs.push(...batch);
    if (batch.length < 100) break;
  }
  return jobs;
}

if (import.meta.main) {
  const options = parseReportArgs(process.argv.slice(2));
  if (options.help) {
    console.log('Usage: bun run ci:report [--count N] [--json] [--repo owner/repo]\nReads ruleset required checks, pull_request runs and all job attempts via read-only gh api GET calls; never downloads logs or artifacts.');
    process.exit(0);
  }
  const repo = defaultRepository(options.repository);
  const ruleset = selectRuleset(await ghApi(`repos/${repo}/rulesets?per_page=100`));
  const requiredChecks = extractRequiredChecks(await ghApi(`repos/${repo}/rulesets/${ruleset.id}`));
  if (requiredChecks.length === 0) throw new Error(`Ruleset ${ruleset.id} has no required status checks.`);

  const runs: RawRun[] = [];
  const maxPages = Math.min(25, Math.ceil((options.count * 16) / 100) + 2);
  for (let page = 1; page <= maxPages; page++) {
    const batch = (await ghApi(`repos/${repo}/actions/runs?event=pull_request&per_page=100&page=${page}`) as { workflow_runs?: RawRun[] }).workflow_runs ?? [];
    runs.push(...batch);
    if (batch.length < 100) break;
    const groups = topGroups(runs, options.count);
    if (groupRuns(runs).size <= options.count) continue;
    const minTrigger = Math.min(...groups.map(g => Math.min(...g.map(r => timeMs(r.created_at) ?? Infinity))));
    if (Math.min(...batch.map(r => timeMs(r.created_at) ?? Infinity)) < minTrigger - 10_000) break;
  }
  const selectedRuns = topGroups(runs, options.count).flat();
  const jobsByRun: Record<number, RawJob[]> = {};
  const queue = [...selectedRuns];
  let jobFetchErrors = 0;
  await Promise.all(Array.from({ length: 8 }, async () => {
    for (let run = queue.shift(); run; run = queue.shift()) {
      try { jobsByRun[run.id] = await fetchJobsForRun(repo, run.id); }
      catch { jobsByRun[run.id] = []; jobFetchErrors++; }
    }
  }));
  const report = buildCiReport({
    repository: repo, ruleset, requiredChecks, runs: selectedRuns, jobsByRun, count: options.count, nowMs: Date.now(), jobFetchErrors,
  });
  process.stdout.write(options.json ? `${JSON.stringify(report, null, 2)}\n` : renderMarkdown(report));
}

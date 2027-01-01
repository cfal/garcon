import { writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { median, type SuiteDurationSnapshot } from './suite-shards.js';

export const SNAPSHOT_LANES = ['local', 'remote-controller-dials', 'remote-executor-dials', 'chromium'] as const;
export type SnapshotLane = (typeof SNAPSHOT_LANES)[number];

export interface DurationJobInput {
  id: number;
  name: string;
  status?: string | null;
  conclusion?: string | null;
  run_attempt?: number | null;
}

export interface DurationJobTarget {
  id: number;
  name: string;
  lane: SnapshotLane;
}

const MAX_JOB_PAGES = 10;

function compareStrings(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

function jobLane(name: string): SnapshotLane | undefined {
  const parts = name.split(' / ');
  if (parts.length === 3 && parts[0] === 'Server protocol integration' && parts[2] !== 'sacs') {
    const lane = parts[1] as SnapshotLane;
    if ((SNAPSHOT_LANES as readonly string[]).includes(lane) && lane !== 'chromium') return lane;
  }
  if (/^Chromium E2E \/ \d+ of \d+$/.test(name)) return 'chromium';
  return undefined;
}

export function selectDurationJobs(jobs: readonly DurationJobInput[]): DurationJobTarget[] {
  const chosen = new Map<string, DurationJobInput & { lane: SnapshotLane }>();
  for (const job of jobs) {
    if (job.status !== 'completed' || job.conclusion !== 'success') continue;
    const lane = jobLane(job.name);
    if (!lane) continue;
    const current = chosen.get(job.name);
    const attempt = job.run_attempt ?? 1;
    if (!current || attempt > (current.run_attempt ?? 1) || (attempt === (current.run_attempt ?? 1) && job.id > current.id)) {
      chosen.set(job.name, { ...job, lane });
    }
  }
  return [...chosen.values()]
    .map(({ id, name, lane }) => ({ id, name, lane }))
    .sort((left, right) => compareStrings(left.lane, right.lane) || compareStrings(left.name, right.name));
}

function lineParts(line: string): { time: number; message: string } | undefined {
  const match = /^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d+)Z (.*)$/.exec(line);
  if (!match) return undefined;
  const time = Date.parse(`${match[1]}Z`);
  return Number.isFinite(time) ? { time, message: match[2]! } : undefined;
}

export function parseJobLogDurations(log: string): Record<string, number> {
  const clean = log.replace(/\x1b\[[0-9;?]*[a-zA-Z]/g, '').replace(/\r/g, '');
  const durations: Record<string, number> = {};
  let open: { file: string; start: number; last: number } | undefined;
  const close = (end: number) => {
    if (!open) return;
    durations[open.file] = Math.max(1, Math.round(Math.max(end, open.start) - open.start));
    open = undefined;
  };
  for (const rawLine of clean.split('\n')) {
    const parsed = lineParts(rawLine);
    if (!parsed) continue;
    const { time, message } = parsed;
    const group = /^(?:##\[group\])?(tests\/[^\s:]+\.test\.[jt]s):\s*$/.exec(message);
    if (group) {
      if (open) close(open.last);
      open = { file: group[1]!, start: time, last: time };
      continue;
    }
    if (!open) continue;
    if (time > open.last) open.last = time;
    if (message === '##[endgroup]') close(time);
  }
  if (open) close(open.last);
  return durations;
}

function medianDurations(samples: readonly Record<string, number>[]): Record<string, number> {
  const files = new Set(samples.flatMap(sample => Object.keys(sample)));
  const result: Record<string, number> = {};
  for (const file of [...files].sort(compareStrings)) {
    const values = samples.map(sample => sample[file]).filter((value): value is number => typeof value === 'number' && value > 0);
    if (values.length > 0) result[file] = Math.round(median(values));
  }
  return result;
}

export function buildDurationSnapshot(input: {
  repository: string;
  runIds: readonly number[];
  jobsByRun: Readonly<Record<number, readonly DurationJobInput[]>>;
  logsByJobId: Readonly<Record<number, string>>;
}): SuiteDurationSnapshot {
  const lanes: Record<SnapshotLane, Record<string, number>[]> = {
    local: [],
    'remote-controller-dials': [],
    'remote-executor-dials': [],
    chromium: [],
  };
  const runIds = [...new Set(input.runIds)].sort((left, right) => left - right);
  for (const runId of runIds) {
    const targets = selectDurationJobs(input.jobsByRun[runId] ?? []);
    for (const lane of SNAPSHOT_LANES) {
      const merged: Record<string, number>[] = [];
      const prefix = lane === 'chromium' ? 'tests/chromium/' : 'tests/server/';
      for (const target of targets.filter(item => item.lane === lane)) {
        const log = input.logsByJobId[target.id];
        if (typeof log !== 'string') continue;
        const parsed = parseJobLogDurations(log);
        const scoped: Record<string, number> = {};
        for (const [file, duration] of Object.entries(parsed)) {
          if (file.startsWith(prefix)) scoped[file] = duration;
        }
        if (Object.keys(scoped).length > 0) merged.push(scoped);
      }
      if (merged.length > 0) lanes[lane].push(medianDurations(merged));
    }
  }
  const resultLanes: Record<string, Record<string, number>> = {};
  for (const lane of [...SNAPSHOT_LANES].sort(compareStrings)) {
    const perRun = lanes[lane];
    if (perRun.length === 0) throw new Error(`No successful job durations found for lane ${lane}.`);
    resultLanes[lane] = medianDurations(perRun);
  }
  return {
    version: 1,
    generatedFrom: { repository: input.repository, runIds },
    lanes: resultLanes,
  };
}

async function fetchRunJobs(repository: string, runId: number): Promise<DurationJobInput[]> {
  const jobs: DurationJobInput[] = [];
  for (let page = 1; page <= MAX_JOB_PAGES; page++) {
    const response = await ghApiAsync(`repos/${repository}/actions/runs/${runId}/jobs?filter=all&per_page=100&page=${page}`) as { jobs: DurationJobInput[] };
    const batch = Array.isArray(response.jobs) ? response.jobs : [];
    jobs.push(...batch);
    if (batch.length < 100) break;
  }
  return jobs;
}

async function ghApiAsync(endpoint: string): Promise<unknown> {
  const proc = Bun.spawn(['gh', 'api', '--method', 'GET', endpoint], { stdout: 'pipe', stderr: 'pipe' });
  const [stdout, stderr, exitCode] = await Promise.all([new Response(proc.stdout).text(), new Response(proc.stderr).text(), proc.exited]);
  if (exitCode !== 0) throw new Error(`gh api failed for ${endpoint}: ${stderr}`);
  return JSON.parse(stdout);
}

async function ghLogAsync(endpoint: string): Promise<string> {
  const proc = Bun.spawn(['gh', 'api', '--method', 'GET', '--allow-escape-sequences', endpoint], { stdout: 'pipe', stderr: 'pipe' });
  const [stdout, stderr, exitCode] = await Promise.all([new Response(proc.stdout).text(), new Response(proc.stderr).text(), proc.exited]);
  if (exitCode !== 0) throw new Error(`gh api failed for ${endpoint}: ${stderr}`);
  return stdout;
}

interface RefreshOptions {
  runs: number[];
  repository: string;
  output: string;
  help: boolean;
}

export function parseRefreshArguments(args: readonly string[]): RefreshOptions {
  const runs: number[] = [];
  let repository = process.env.GITHUB_REPOSITORY || 'cfal/garcon';
  let output = resolve(import.meta.dir, 'suite-durations.json');
  let help = false;
  for (let index = 0; index < args.length; index++) {
    const arg = args[index]!;
    const next = (): string => {
      const value = args[index + 1];
      if (value === undefined) throw new Error(`Missing value for ${arg}`);
      index++;
      return value;
    };
    if (arg === '--help' || arg === '-h') help = true;
    else if (arg === '--run') runs.push(...parseRunIds(next()));
    else if (arg.startsWith('--run=')) runs.push(...parseRunIds(arg.slice('--run='.length)));
    else if (arg === '--repo') repository = next();
    else if (arg.startsWith('--repo=')) repository = arg.slice('--repo='.length);
    else if (arg === '--output') output = next();
    else if (arg.startsWith('--output=')) output = arg.slice('--output='.length);
    else throw new Error(`Unknown argument: ${arg}`);
  }
  if (!help && runs.length === 0) throw new Error('At least one --run <run-id> is required.');
  if (new Set(runs).size !== runs.length) throw new Error('Duplicate run id.');
  return { runs, repository, output, help };
}

function parseRunIds(value: string): number[] {
  const parts = value.split(',');
  return parts.map(part => {
    if (!/^[1-9]\d*$/.test(part) || !Number.isSafeInteger(Number(part))) throw new Error(`Invalid run id: ${part}`);
    return Number(part);
  });
}

if (import.meta.main) {
  const options = parseRefreshArguments(process.argv.slice(2));
  if (options.help) {
    console.log('Usage: bun scripts/refresh-suite-durations.ts --run <run-id> [--run <run-id>...] [--repo owner/repo] [--output path]');
    process.exit(0);
  }
  const jobsByRun: Record<number, DurationJobInput[]> = {};
  const targets: DurationJobTarget[] = [];
  for (const runId of options.runs) {
    const run = await ghApiAsync(`repos/${options.repository}/actions/runs/${runId}`) as { status?: string; conclusion?: string | null };
    if (run.status !== 'completed') throw new Error(`Run ${runId} is ${run.status}; pass completed runs.`);
    if (run.conclusion !== 'success') console.error(`Warning: run ${runId} concluded ${run.conclusion}; only successful jobs contribute.`);
    jobsByRun[runId] = await fetchRunJobs(options.repository, runId);
    targets.push(...selectDurationJobs(jobsByRun[runId]));
  }
  const logsByJobId: Record<number, string> = {};
  const queue = [...targets];
  const workers = Array.from({ length: 4 }, async () => {
    for (;;) {
      const target = queue.shift();
      if (!target) return;
      logsByJobId[target.id] = await ghLogAsync(`repos/${options.repository}/actions/jobs/${target.id}/logs`);
    }
  });
  await Promise.all(workers);
  const snapshot = buildDurationSnapshot({ repository: options.repository, runIds: options.runs, jobsByRun, logsByJobId });
  writeFileSync(options.output, `${JSON.stringify(snapshot, null, 2)}\n`);
  for (const lane of SNAPSHOT_LANES) {
    console.error(`${lane}: ${Object.keys(snapshot.lanes[lane]!).length} files`);
  }
  console.error(`Wrote ${options.output} from runs ${options.runs.join(', ')}`);
}

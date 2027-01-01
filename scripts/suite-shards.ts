import { readFileSync } from 'node:fs';

export interface ShardSelection {
  index: number;
  total: number;
}

export interface SuiteDurationSnapshot {
  version: 1;
  generatedFrom: { repository: string; runIds: number[] };
  lanes: Record<string, Record<string, number>>;
}

const SHARD_PATTERN = /^--shard=([1-9]\d*)\/([1-9]\d*)$/;

function compareNames(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

export function median(values: readonly number[]): number {
  if (values.length === 0) throw new Error('Cannot take the median of an empty list.');
  const sorted = [...values].sort((left, right) => left - right);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1 ? sorted[middle]! : (sorted[middle - 1]! + sorted[middle]!) / 2;
}

export function parseTestArguments(args: readonly string[]): {
  shard: ShardSelection | undefined;
  testArgs: string[];
} {
  let shard: ShardSelection | undefined;
  const testArgs: string[] = [];
  for (const arg of args) {
    if (arg !== '--shard' && !arg.startsWith('--shard=')) {
      testArgs.push(arg);
      continue;
    }
    if (shard) throw new Error('Only one --shard argument is allowed.');
    const match = SHARD_PATTERN.exec(arg);
    if (!match) throw new Error('Expected --shard=INDEX/TOTAL with positive integers.');
    const index = Number(match[1]);
    const total = Number(match[2]);
    if (!Number.isSafeInteger(index) || !Number.isSafeInteger(total) || index > total) {
      throw new Error('Shard index must be within the total number of shards.');
    }
    shard = { index, total };
  }
  return { shard, testArgs };
}

export function partitionByWeight(
  files: readonly string[],
  total: number,
  durations?: Readonly<Record<string, number>>,
): string[][] {
  if (!Number.isSafeInteger(total) || total < 1) throw new Error('Shard total must be a positive integer.');
  const unique = [...new Set(files)];
  const lookup = (file: string): unknown => durations?.[file] ?? durations?.[file.replace(/^\.\//, '')];
  const valid = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value) && value > 0;
  const forCandidates = durations ? unique.map(lookup).filter(valid) : [];
  const measured = forCandidates.length > 0
    ? forCandidates
    : durations ? Object.values(durations).filter(valid) : [];
  const fallback = measured.length > 0 ? median(measured) : 1;
  const weightOf = (file: string): number => {
    const value = lookup(file);
    return valid(value) ? value : fallback;
  };
  const weighted = unique
    .map(file => ({ file, weight: weightOf(file) }))
    .sort((left, right) => right.weight - left.weight || compareNames(left.file, right.file));
  const loads = new Array<number>(total).fill(0);
  const buckets: string[][] = Array.from({ length: total }, () => []);
  for (const item of weighted) {
    let lightest = 0;
    for (let index = 1; index < total; index++) {
      if (loads[index]! < loads[lightest]!) lightest = index;
    }
    buckets[lightest]!.push(item.file);
    loads[lightest]! += item.weight;
  }
  for (const bucket of buckets) bucket.sort(compareNames);
  return buckets;
}

export function selectTestFiles(
  files: readonly string[],
  shard?: ShardSelection,
  durations?: Readonly<Record<string, number>>,
): string[] {
  if (!shard) {
    const sorted = [...new Set(files)].sort(compareNames);
    if (sorted.length === 0) throw new Error('No test files selected.');
    return sorted;
  }
  if (shard.index < 1 || shard.total < 1 || shard.index > shard.total) {
    throw new Error('Shard index must be within the total number of shards.');
  }
  const selected = partitionByWeight(files, shard.total, durations)[shard.index - 1]!;
  if (selected.length === 0) throw new Error('No test files selected.');
  return selected;
}

export function laneDurations(
  snapshot: SuiteDurationSnapshot,
  lane: string,
): Readonly<Record<string, number>> | undefined {
  const durations = snapshot.lanes[lane];
  return durations && Object.keys(durations).length > 0 ? durations : undefined;
}

export function readSuiteDurations(url: URL = new URL('./suite-durations.json', import.meta.url)): SuiteDurationSnapshot {
  const parsed = JSON.parse(readFileSync(url, 'utf8')) as SuiteDurationSnapshot;
  if (parsed?.version !== 1 || typeof parsed.lanes !== 'object' || parsed.lanes === null) {
    throw new Error('Invalid suite duration snapshot.');
  }
  return parsed;
}

export function laneForTestPattern(pattern: string): string | undefined {
  const match = /(?:^|\/)tests\/([a-z0-9-]+)\//.exec(pattern);
  return match?.[1];
}

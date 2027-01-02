import { readFileSync } from 'node:fs';

export interface Shard {
  index: number;
  total: number;
}

const measured: Record<string, number> = JSON.parse(readFileSync(new URL('./suite-durations.json', import.meta.url), 'utf8'));
const unmeasuredSeconds = 2;

export function parseTestArguments(args: readonly string[]): { shard: Shard | undefined; testArgs: string[] } {
  let shard: Shard | undefined;
  const testArgs: string[] = [];
  for (const arg of args) {
    if (arg !== '--shard' && !arg.startsWith('--shard=')) {
      testArgs.push(arg);
      continue;
    }
    if (shard) throw new Error('Only one --shard argument is allowed.');
    const match = /^--shard=([1-9]\d*)\/([1-9]\d*)$/.exec(arg);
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

export function suiteSeconds(file: string): number {
  return measured[file.replace(/^\.\//, '')] ?? unmeasuredSeconds;
}

export function selectTestFiles(files: readonly string[], shard: Shard = { index: 1, total: 1 }, seconds = suiteSeconds): string[] {
  const shards = Array.from({ length: shard.total }, () => ({ load: 0, files: [] as string[] }));
  for (const file of [...files].sort().sort((left, right) => seconds(right) - seconds(left))) {
    const lightest = shards.reduce((least, next) => next.load < least.load ? next : least);
    lightest.files.push(file);
    lightest.load += seconds(file);
  }
  const selected = shards[shard.index - 1]!.files.sort();
  if (selected.length === 0) throw new Error('No test files selected.');
  return selected;
}

#!/usr/bin/env bun

import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';

const timings = new URL('../integration-tests/suite-durations.json', import.meta.url);

export function parseTestArguments(args) {
  let shard;
  const testArgs = [];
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

export function selectTestFiles(files, shard = { index: 1, total: 1 }, durations = JSON.parse(readFileSync(timings, 'utf8')).files) {
  const duration = file => durations[file] ?? 5_000;
  const shards = Array.from({ length: shard.total }, () => ({ load: 0, files: [] }));
  for (const file of [...files].sort().sort((left, right) => duration(right) - duration(left))) {
    const lightest = shards.reduce((least, next) => next.load < least.load ? next : least);
    lightest.files.push(file);
    lightest.load += duration(file);
  }
  const selected = shards[shard.index - 1].files.sort();
  if (selected.length === 0) throw new Error('No test files selected.');
  return selected;
}

if (import.meta.main) {
  const pattern = Bun.argv[2];
  if (!pattern) throw new Error('A test glob is required.');
  const { shard, testArgs } = parseTestArguments(Bun.argv.slice(3));
  const files = [...new Bun.Glob(pattern).scanSync({ cwd: process.cwd(), onlyFiles: true })];
  const selected = selectTestFiles(files, shard);
  if (shard) console.log(`Test shard ${shard.index}/${shard.total}: ${selected.length} of ${files.length} files`);

  for (const file of selected) {
    const child = Bun.spawn(['bun', 'test', ...testArgs, resolve(file)], {
      cwd: process.cwd(),
      stdin: 'inherit',
      stdout: 'inherit',
      stderr: 'inherit',
    });
    const exitCode = await child.exited;
    if (exitCode !== 0) process.exit(exitCode);
  }
}

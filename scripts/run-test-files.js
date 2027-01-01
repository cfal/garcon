#!/usr/bin/env bun

import { resolve } from 'node:path';
import { laneDurations, laneForTestPattern, parseTestArguments, readSuiteDurations, selectTestFiles } from './suite-shards.ts';

export { parseTestArguments, selectTestFiles };

if (import.meta.main) {
  const pattern = Bun.argv[2];
  if (!pattern) throw new Error('A test glob is required.');
  const { shard, testArgs } = parseTestArguments(Bun.argv.slice(3));
  const files = [...new Bun.Glob(pattern).scanSync({ cwd: process.cwd(), onlyFiles: true })];
  const lane = laneForTestPattern(pattern);
  const durations = lane ? laneDurations(readSuiteDurations(), lane) : undefined;
  const selected = selectTestFiles(files, shard, durations);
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

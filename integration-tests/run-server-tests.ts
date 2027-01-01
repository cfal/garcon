import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { laneDurations, parseTestArguments, readSuiteDurations, selectTestFiles } from '../scripts/suite-shards.js';
import { executionBackend } from './support/execution-backend.js';
import { scanServerSuiteFiles, selectServerSuites } from './support/server-suite-inventory.js';
import { SERVER_SUITE_TIMEOUT_MS, withServerSuiteLane } from './support/server-suite-lane.js';

const cwd = fileURLToPath(new URL('.', import.meta.url));
const backend = executionBackend();
const selected = selectServerSuites(scanServerSuiteFiles(cwd), backend);
const { shard, testArgs } = parseTestArguments(process.argv.slice(2));
const shardFiles = shard
  ? selectTestFiles(selected, shard, laneDurations(readSuiteDurations(), backend))
  : selected;
if (process.argv.includes('--list')) {
  console.log(shardFiles.join('\n'));
} else {
  const label = shard ? `${backend} shard ${shard.index}/${shard.total}` : backend;
  console.log(`Server integration: ${label}, ${shardFiles.length} of ${selected.length} suites`);
  const run = (env: NodeJS.ProcessEnv) => Bun.spawn(
    [process.execPath, 'test', '--max-concurrency=1', `--timeout=${SERVER_SUITE_TIMEOUT_MS}`, ...testArgs, ...shardFiles.map(file => resolve(cwd, file))],
    { cwd, env, stdin: 'inherit', stdout: 'inherit', stderr: 'inherit' },
  ).exited;
  process.exit(await withServerSuiteLane(shardFiles, process.env, run));
}

import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { executionBackend } from './support/execution-backend.js';
import { selectServerSuites } from './support/server-suite-inventory.js';
import { SERVER_SUITE_TIMEOUT_MS, withServerSuiteLane } from './support/server-suite-lane.js';

const cwd = fileURLToPath(new URL('.', import.meta.url));
const backend = executionBackend();
const files = [...new Bun.Glob('tests/server/*.test.{ts,js}').scanSync({ cwd })];
const selected = selectServerSuites(files, backend);
const args = process.argv.slice(2);
if (args.includes('--list')) {
  console.log(selected.join('\n'));
} else {
  console.log(`Server integration: ${backend}, ${selected.length} suites`);
  const run = (env: NodeJS.ProcessEnv) => Bun.spawn(
    [process.execPath, 'test', '--max-concurrency=1', `--timeout=${SERVER_SUITE_TIMEOUT_MS}`, ...args, ...selected.map(file => resolve(cwd, file))],
    { cwd, env, stdin: 'inherit', stdout: 'inherit', stderr: 'inherit' },
  ).exited;
  process.exit(await withServerSuiteLane(selected, process.env, run));
}

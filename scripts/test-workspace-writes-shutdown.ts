import { copyFileSync } from 'node:fs';

const directory = process.argv[2];
if (!directory) throw new Error('Usage: bun scripts/test-workspace-writes-shutdown.ts <cargo profile directory>');

const suffix = process.platform === 'win32' ? '.exe' : '';
const runtime = (name: string) => `${directory}/${name}${suffix}`;
copyFileSync(runtime('garcon-monty-worker'), runtime('examples/garcon-monty-worker'));
const result = Bun.spawnSync([process.execPath, 'test', '--max-concurrency=1',
  'integration-tests/tests/server/workspace-writes-shutdown.test.ts'], {
  env: {
    ...process.env,
    GARCON_TEST_WORKSPACE_SHUTDOWN: '1',
    GARCON_TEST_CONTROLLER: 'rust',
    GARCON_TEST_WORKER: 'rust',
    GARCON_TEST_RUST_CONTROLLER_BINARY: runtime('examples/workspace-shutdown-process'),
    GARCON_TEST_RUST_EXECUTOR_BINARY: runtime('garcon-executor'),
    GARCON_EXECUTOR_BINARY: runtime('garcon-executor'),
    GARCON_TEST_RUST_CLI_BINARY: runtime('garcon-cli'),
    GARCON_TEST_RUST_CLI_PROBE: runtime('examples/ipc-restart-probe'),
  },
  stdout: 'pipe', stderr: 'pipe',
});
process.stdout.write(result.stdout);
process.stderr.write(result.stderr);
if (!result.success) process.exit(result.exitCode ?? 1);
const report = Buffer.concat([result.stdout, result.stderr]).toString();
if (!/^\s*3 pass\s*$/m.test(report) || !/^\s*0 fail\s*$/m.test(report) || /^\s*[1-9]\d* skip\s*$/m.test(report)) {
  throw new Error('Expected all three workspace-write shutdown topologies to pass without a skip');
}

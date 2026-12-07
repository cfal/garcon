import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { cliRuntimeFile, type RuntimeKind } from '../../contract/cli-runtime-paths.js';
import { parseCliRuntimeDescriptor } from '../../contract/server-runtime.js';
import { cliEnvironment } from './cli-environment.js';
import { withIntegrationFixture, type IntegrationFixture, type IntegrationFixtureOptions } from './integration-fixture.js';
import { recordSuiteLaunchSync } from './suite-launch-evidence.js';
import { requireRustTestBinary } from './rust-test-binary.js';

export type { IntegrationFixture, IntegrationFixtureOptions } from './integration-fixture.js';

const REPO_ROOT = fileURLToPath(new URL('../..', import.meta.url));

export function cliImplementation(runtime?: RuntimeKind): 'original' | 'rust' {
  if (runtime === undefined) {
    const { GARCON_TEST_CLI, GARCON_TEST_CONTROLLER, GARCON_TEST_WORKER, GARCON_TEST_RUST_CLI_BINARY } = process.env;
    if (GARCON_TEST_CLI !== undefined && GARCON_TEST_CLI !== 'original' && GARCON_TEST_CLI !== 'rust') {
      throw new Error(`Unknown cli implementation: ${GARCON_TEST_CLI}`);
    }
    return GARCON_TEST_CLI === 'original'
      || (GARCON_TEST_CONTROLLER === 'original' && GARCON_TEST_WORKER === 'original' && !GARCON_TEST_RUST_CLI_BINARY)
      ? 'original' : 'rust';
  }
  const implementation = (runtime === 'controller' ? process.env.GARCON_TEST_CONTROLLER : process.env.GARCON_TEST_WORKER) ?? 'rust';
  if (implementation !== 'original' && implementation !== 'rust') throw new Error(`Unknown ${runtime} implementation: ${implementation}`);
  return implementation;
}

export function cliCommand(runtime?: RuntimeKind): string[] {
  if (cliImplementation(runtime) === 'original') {
    return [process.execPath, fileURLToPath(new URL('../../legacy/cli/main.ts', import.meta.url))];
  }
  return [requireRustTestBinary(REPO_ROOT, process.env.GARCON_TEST_RUST_CLI_BINARY, 'garcon-cli')];
}

// Every suite spawn of the CLI goes through here, so each launch is suite evidence.
export function spawnCli<
  const In extends Bun.SpawnOptions.Writable = 'ignore',
  const Out extends Bun.SpawnOptions.Readable = 'pipe',
  const Err extends Bun.SpawnOptions.Readable = 'inherit',
>(arguments_: readonly string[], options: Bun.SpawnOptions.SpawnOptions<In, Out, Err>, runtime?: RuntimeKind) {
  const child = Bun.spawn([...cliCommand(runtime), ...arguments_], options);
  try {
    // Synchronously, because a test may end as soon as the child exits.
    recordSuiteLaunchSync('cli', cliImplementation(runtime));
  } catch (error) {
    child.kill();
    throw error;
  }
  return child;
}

export function cliRuntime(fixture: IntegrationFixture): RuntimeKind {
  return fixture.client.executorId === 'local' ? 'controller' : 'executor';
}

// Remote lanes keep the controller's runtime under the fixture's own directories and the
// executor gateway's under the worker's, even though both are the same in-process.
function cliDirectories(fixture: IntegrationFixture, runtime: RuntimeKind) {
  return runtime === 'controller' ? fixture.dirs : fixture.executionDirs;
}

export function cliConfigDir(fixture: IntegrationFixture, runtime = cliRuntime(fixture)): string {
  return cliDirectories(fixture, runtime).config;
}

export function cliConnectionArguments(fixture: IntegrationFixture, runtime = cliRuntime(fixture)): string[] {
  const configDir = cliConfigDir(fixture, runtime);
  const args = ['--config-dir', configDir, '--runtime', runtime];
  if (cliImplementation(runtime) === 'rust') return args;
  const descriptor = parseCliRuntimeDescriptor(JSON.parse(readFileSync(cliRuntimeFile(configDir, runtime), 'utf8')));
  return [...args, '--server', descriptor.baseUrl];
}

export function spawnFixtureCli<
  const In extends Bun.SpawnOptions.Writable = 'ignore',
  const Out extends Bun.SpawnOptions.Readable = 'pipe',
  const Err extends Bun.SpawnOptions.Readable = 'inherit',
>(fixture: IntegrationFixture, arguments_: readonly string[], options: Bun.SpawnOptions.SpawnOptions<In, Out, Err>, runtime = cliRuntime(fixture)) {
  return spawnCli([...cliConnectionArguments(fixture, runtime), ...arguments_], options, runtime);
}

export async function runCli(
  fixture: IntegrationFixture,
  arguments_: readonly string[],
  runtime = cliRuntime(fixture),
  environment: Record<string, string> = {},
): Promise<{ exitCode: number; stdout: string; stderr: string }> {
  const child = spawnFixtureCli(fixture, arguments_, {
    cwd: REPO_ROOT,
    env: cliEnvironment({ HOME: cliDirectories(fixture, runtime).home, ...environment }),
    stdin: 'ignore',
    stdout: 'pipe',
    stderr: 'pipe',
  }, runtime);
  const [exitCode, stdout, stderr] = await Promise.all([
    child.exited,
    new Response(child.stdout).text(),
    new Response(child.stderr).text(),
  ]);
  return { exitCode, stdout, stderr };
}

export function withCliFixture<T>(
  testName: string,
  run: (fixture: IntegrationFixture) => Promise<T>,
  options: IntegrationFixtureOptions = {},
): Promise<T> {
  return withIntegrationFixture(testName, async fixture => {
    if (fixture.client.executorId !== 'local') {
      await fixture.client.patch(`/api/v1/executors/${fixture.client.executorId}`, { allowControllerCli: true });
    }
    return run(fixture);
  }, { projectRoots: 'separate', ...options });
}

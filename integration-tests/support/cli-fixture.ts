import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { cliRuntimeFile, type RuntimeKind } from '../../common/cli-runtime-paths.js';
import { parseCliRuntimeDescriptor } from '../../common/server-runtime.js';
import { cliEnvironment } from './cli-environment.js';
import { withIntegrationFixture, type IntegrationFixture, type IntegrationFixtureOptions } from './integration-fixture.js';
import { recordSuiteLaunchSync } from './suite-launch-evidence.js';

export type { IntegrationFixture, IntegrationFixtureOptions } from './integration-fixture.js';

const REPO_ROOT = fileURLToPath(new URL('../..', import.meta.url));

export function cliCommand(): string[] {
  const binary = process.env.GARCON_TEST_RUST_CLI_BINARY;
  return binary ? [binary] : [process.execPath, fileURLToPath(new URL('../../server/legacy/cli/main.ts', import.meta.url))];
}

// Every suite spawn of the CLI goes through here, so each launch is suite evidence.
export function spawnCli<
  const In extends Bun.SpawnOptions.Writable = 'ignore',
  const Out extends Bun.SpawnOptions.Readable = 'pipe',
  const Err extends Bun.SpawnOptions.Readable = 'inherit',
>(arguments_: readonly string[], options: Bun.SpawnOptions.SpawnOptions<In, Out, Err>) {
  const implementation = process.env.GARCON_TEST_RUST_CLI_BINARY ? 'rust' : 'original';
  const child = Bun.spawn([...cliCommand(), ...arguments_], options);
  try {
    // Synchronously, because a test may end as soon as the child exits.
    recordSuiteLaunchSync('cli', implementation);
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

export function cliConnectionArguments(fixture: IntegrationFixture, runtime = cliRuntime(fixture)): string[] {
  const configDir = cliDirectories(fixture, runtime).config;
  const descriptor = parseCliRuntimeDescriptor(JSON.parse(readFileSync(cliRuntimeFile(configDir, runtime), 'utf8')));
  return ['--config-dir', configDir, '--runtime', runtime, '--server', descriptor.baseUrl];
}

export async function runCli(
  fixture: IntegrationFixture,
  arguments_: readonly string[],
  runtime = cliRuntime(fixture),
  environment: Record<string, string> = {},
): Promise<{ exitCode: number; stdout: string; stderr: string }> {
  const child = spawnCli([...cliConnectionArguments(fixture, runtime), ...arguments_], {
    cwd: REPO_ROOT,
    env: cliEnvironment({ HOME: cliDirectories(fixture, runtime).home, ...environment }),
    stdin: 'ignore',
    stdout: 'pipe',
    stderr: 'pipe',
  });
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

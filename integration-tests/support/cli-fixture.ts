import { fileURLToPath } from 'node:url';
import type { RuntimeKind } from '../../contract/cli-runtime-paths.js';
import {
  CLI_PERMISSION_KEYS, type CliPermissions, type ExecutorScriptPolicySnapshot, type WorkspaceScriptPolicySnapshot,
} from '../../contract/script-permissions.js';
import { cliEnvironment } from './cli-environment.js';
import { withIntegrationFixture, type IntegrationFixture, type IntegrationFixtureOptions } from './integration-fixture.js';
import { recordSuiteLaunchSync } from './suite-launch-evidence.js';
import { requireRustTestBinary } from './rust-test-binary.js';
import type { GarconTestClient } from './garcon-client.js';

export type { IntegrationFixture, IntegrationFixtureOptions } from './integration-fixture.js';

const REPO_ROOT = fileURLToPath(new URL('../..', import.meta.url));

export function cliImplementation(runtime?: RuntimeKind): 'rust' {
  const { GARCON_TEST_CLI, GARCON_TEST_CONTROLLER, GARCON_TEST_WORKER } = process.env;
  if (GARCON_TEST_CLI !== undefined && GARCON_TEST_CLI !== 'rust') {
    throw new Error(`Unknown cli implementation: ${GARCON_TEST_CLI}`);
  }
  if (runtime !== 'executor' && GARCON_TEST_CONTROLLER !== undefined && GARCON_TEST_CONTROLLER !== 'rust') {
    throw new Error(`Unknown controller implementation: ${GARCON_TEST_CONTROLLER}`);
  }
  if (runtime !== 'controller' && GARCON_TEST_WORKER !== undefined && GARCON_TEST_WORKER !== 'rust') {
    throw new Error(`Unknown executor implementation: ${GARCON_TEST_WORKER}`);
  }
  return 'rust';
}

export function cliCommand(runtime?: RuntimeKind): string[] {
  cliImplementation(runtime);
  return [requireRustTestBinary(REPO_ROOT, process.env.GARCON_TEST_RUST_CLI_BINARY, 'garcon-cli')];
}

export function spawnCli<
  const In extends Bun.SpawnOptions.Writable = 'ignore',
  const Out extends Bun.SpawnOptions.Readable = 'pipe',
  const Err extends Bun.SpawnOptions.Readable = 'inherit',
>(arguments_: readonly string[], options: Bun.SpawnOptions.SpawnOptions<In, Out, Err>, runtime?: RuntimeKind) {
  const child = Bun.spawn([...cliCommand(runtime), ...arguments_], options);
  try {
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

function cliDirectories(fixture: IntegrationFixture, runtime: RuntimeKind) {
  return runtime === 'controller' ? fixture.dirs : fixture.executionDirs;
}

export function cliConfigDir(fixture: IntegrationFixture, runtime = cliRuntime(fixture)): string {
  return cliDirectories(fixture, runtime).config;
}

export function cliConnectionArguments(fixture: IntegrationFixture, runtime = cliRuntime(fixture)): string[] {
  const configDir = cliConfigDir(fixture, runtime);
  return ['--config-dir', configDir, '--runtime', runtime];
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

export async function setExecutorCliPolicy(
  client: Pick<GarconTestClient, 'get' | 'put'>,
  executorId: string,
  cliPermissions: CliPermissions,
  allowExecutorManagement?: boolean,
): Promise<ExecutorScriptPolicySnapshot> {
  const route = `/api/v1/script-permissions/executors/${encodeURIComponent(executorId)}`;
  const previous = await client.get<ExecutorScriptPolicySnapshot>(route);
  const inherits = (policy: CliPermissions) => policy.mode === 'global' || (policy.mode === 'custom'
    && CLI_PERMISSION_KEYS.some(key => (policy.rules?.[key] ?? 'global') === 'global'));
  const reviewedCliDefaults = cliPermissions.mode !== 'off' && (inherits(previous.cliPermissions) || inherits(cliPermissions))
    ? (await client.get<WorkspaceScriptPolicySnapshot>('/api/v1/script-permissions/workspace')).cliDefaults
    : undefined;
  return client.put<ExecutorScriptPolicySnapshot>(route, {
    reviewedCliDefaults,
    policyRevision: previous.policyRevision,
    scriptLimits: previous.scriptLimits,
    cliPermissions,
    allowExecutorManagement: allowExecutorManagement ?? previous.allowExecutorManagement,
  });
}

export function withCliFixture<T>(
  testName: string,
  run: (fixture: IntegrationFixture) => Promise<T>,
  options: IntegrationFixtureOptions = {},
): Promise<T> {
  return withIntegrationFixture(testName, async fixture => {
    if (fixture.client.executorId !== 'local') {
      await setExecutorCliPolicy(fixture.client, fixture.client.executorId, { mode: 'full' });
    }
    return run(fixture);
  }, { projectRoots: 'separate', ...options });
}

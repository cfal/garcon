import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, readdir, realpath, rm, writeFile } from 'node:fs/promises';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { ChatListResponse } from '../../../contract/chat-list.js';
import { CHAT_REGISTRY_VERSION, type ChatRegistryEntry } from '../../support/persisted-chat.js';
import { CURRENT_WORKSPACE_VERSION } from '../../support/current-workspace.js';
import { cliEnvironment } from '../../support/cli-environment.js';
import { spawnCli } from '../../support/cli-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { ExecutionBackendFixture } from '../../support/execution-backend.js';
import { GarconProcess, isolatedEnvironment, type GarconProcessOptions } from '../../support/garcon-process.js';
import { requireRustTestBinary } from '../../support/rust-test-binary.js';

const repoRoot = fileURLToPath(new URL('../../..', import.meta.url));
const enabled = process.env.GARCON_TEST_WORKSPACE_SHUTDOWN === '1';
const child = '1787000000000001';
const parent = '1787000000000002';
const ticketTitle = 'Synthetic shutdown reopen check';
const project = 'Shutdown order';

async function eventually<T>(description: string, read: () => Promise<T | undefined>): Promise<T> {
  const deadline = performance.now() + 10_000;
  do {
    const value = await read();
    if (value !== undefined) return value;
    await Bun.sleep(10);
  } while (performance.now() < deadline);
  throw new Error(description);
}

function request(controller: GarconProcess, path: string, method = 'GET', body?: object) {
  return fetch(`${controller.baseUrl}${path}`, {
    method,
    headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${controller.authToken}` },
    body: body === undefined ? undefined : JSON.stringify(body),
    signal: AbortSignal.timeout(5_000),
  });
}

async function cli(dirs: { config: string; home: string }, runtime: 'controller' | 'executor', args: string[]) {
  const command = spawnCli(['--config-dir', dirs.config, '--runtime', runtime, ...args], {
    cwd: repoRoot, env: cliEnvironment({ HOME: dirs.home }), stdout: 'pipe', stderr: 'pipe',
  }, runtime);
  const [code, stdout, stderr] = await Promise.all([
    command.exited, new Response(command.stdout).text(), new Response(command.stderr).text(),
  ]);
  return { code, stdout, stderr };
}

async function refuseClaimant(binary: string, options: GarconProcessOptions, otherConfig: string) {
  const claimant = Bun.spawn([binary, '--port', '0', '--bind-address', '127.0.0.1',
    '--config-dir', otherConfig, '--workspace-dir', options.workspaceDir, '--project-base-dir', options.projectDir], {
    cwd: repoRoot, env: isolatedEnvironment(options.homeDir, {
      ...options.environment, GARCON_TEST_SHUTDOWN_CLAIMANT: '1',
    }), stdin: 'ignore', stdout: 'pipe', stderr: 'pipe',
  });
  try {
    const [code, stdout, stderr] = await withTimeout(Promise.all([
      claimant.exited, new Response(claimant.stdout).text(), new Response(claimant.stderr).text(),
    ]), 5_000, () => 'the second controller never reached the workspace lease');
    expect(code, `${stdout}\n${stderr}`).toBe(0);
    expect(stdout).toContain('second controller refused by workspace lease');
    expect(stdout).not.toContain('Started at ');
  } finally {
    if (claimant.exitCode === null && claimant.signalCode === null) claimant.kill();
    await claimant.exited;
  }
}

/** Resolves once the workspace lease is released, with the listed processes that still existed then. */
async function survivorsAtLeaseRelease(workspace: string, pids: readonly number[]): Promise<number[]> {
  const lock = join(workspace, '.garcon-workspace.lock');
  while (await readdir(lock).then(() => true, () => false)) await Bun.sleep(1);
  return pids.filter(pid => {
    try {
      process.kill(pid, 0);
      return true;
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === 'ESRCH') return false;
      throw error;
    }
  });
}

for (const topology of ['local', 'remote-controller-dials', 'remote-executor-dials'] as const) {
  test.skipIf(!enabled)(`shutdown keeps an admitted CLI parent write and refuses a second controller (${topology})`, async () => {
    const binary = process.env.GARCON_TEST_RUST_CONTROLLER_BINARY;
    if (!binary || process.env.GARCON_TEST_CONTROLLER !== 'rust' || process.env.GARCON_TEST_WORKER !== 'rust') {
      throw new Error('Use the native workspace-shutdown-process fixture, CLI, and executor');
    }
    // The example finds no worker beside itself, so the managed Local worker is named explicitly.
    const executorBinary = requireRustTestBinary(repoRoot, process.env.GARCON_EXECUTOR_BINARY, 'garcon-executor');
    const root = await realpath(await mkdtemp(join(homedir(), 'garcon-shut-')));
    const dirs = { root, config: join(root, 'c'), workspace: join(root, 'w'), project: join(root, 'p'), home: join(root, 'h') };
    const worker = { ...dirs, config: join(root, 'e'), home: join(root, 'eh'), workspace: join(root, 'e', 'executor') };
    const control = join(root, 'control');
    const successorControl = join(root, 'successor');
    const otherConfig = join(root, 'other');
    await Promise.all([...Object.values(dirs), ...Object.values(worker), control, successorControl, otherConfig]
      .map(path => mkdir(path, { recursive: true })));
    const signal = (name: string) => writeFile(join(control, name), '');
    const waitFor = (name: string) => eventually(`controller did not reach ${name}`,
      async () => await Bun.file(join(control, name)).exists() ? true : undefined);
    const options: GarconProcessOptions = {
      repoRoot, configDir: dirs.config, workspaceDir: dirs.workspace, projectDir: dirs.project, homeDir: dirs.home,
      environment: {
        GARCON_TEST_SHUTDOWN_CONTROL: control, GARCON_TEST_SHUTDOWN_HOLD: '1', GARCON_EXECUTOR_BINARY: executorBinary,
      },
      requestShutdown: () => signal('shutdown'),
    };
    const backend = new ExecutionBackendFixture(topology, worker, {});
    let controller: GarconProcess | undefined;
    let successor: GarconProcess | undefined;
    let shutdown: Promise<void> | undefined;
    let pending: ReturnType<typeof cli> | undefined;
    try {
      const entry = (): ChatRegistryEntry => ({
        executorId: 'local', agentId: 'codex', projectPath: dirs.project, model: '',
        nativeSession: null, agentSessionId: null, agentOwnershipEpoch: crypto.randomUUID(), agentSettingsById: {}, tags: [],
        permissionMode: 'default', thinkingMode: 'none', carryOverSegments: [], nativeSeedReceipt: null,
        carryOverMigrationQuarantine: null, pendingPreambleBoundary: null,
        preambleSelection: { revision: 0, orderedPreambleIds: [] }, parentChatId: null, lineage: null,
      });
      const registry = join(dirs.workspace, 'chats.json');
      await writeFile(registry, JSON.stringify({ version: CHAT_REGISTRY_VERSION, sessions: { [child]: entry(), [parent]: entry() } }));
      await writeFile(join(dirs.workspace, 'workspace-version.json'), JSON.stringify({ version: CURRENT_WORKSPACE_VERSION }));
      await writeFile(join(dirs.workspace, 'api-provider-assignments.json'), JSON.stringify({ version: 1, revision: 0, assignments: {} }));
      const serving = controller = await backend.start(options, 'primary-and-bulk');
      // Every topology's controller runs Local as its managed worker.
      const localWorkers = process.platform === 'linux' ? serving.localWorkerPids : [];
      if (process.platform === 'linux') expect(localWorkers).toHaveLength(1);
      if (topology !== 'local') {
        const grant = await request(serving, `/api/v1/executors/${backend.executorId}`, 'PATCH', { allowControllerCli: true });
        expect(grant.status, await grant.text()).toBe(200);
      }
      const before = await cli(dirs, 'controller', ['ticket', 'create', '--title', ticketTitle, '--project', project, '--json']);
      expect(before.code, before.stderr).toBe(0);
      const beforeTicket = JSON.parse(before.stdout).ticket;
      await signal('arm');
      await waitFor('armed');
      const runtime = topology === 'local' ? 'controller' : 'executor';
      pending = cli(runtime === 'controller' ? dirs : worker, runtime, ['set-parent', child, parent, '--json']);
      void pending.catch(() => {});
      await Promise.race([waitFor('held'), pending.then(result => {
        throw new Error(`CLI settled before the admitted write reached rename: ${JSON.stringify(result)}`);
      })]);
      const candidates = (await readdir(dirs.workspace)).filter(name => name.startsWith(`.chats.json.${serving.pid}.`) && name.endsWith('.tmp'));
      expect(candidates).toHaveLength(1);
      expect((await Bun.file(join(dirs.workspace, candidates[0])).json()).sessions[child].parentChatId).toBe(parent);
      expect((await Bun.file(registry).json()).sessions[child].parentChatId).toBeNull();
      console.log(`${topology}: ${runtime} CLI reached the durable parent rename`);

      shutdown = serving.stop();
      void shutdown.catch(() => {});
      await eventually('controller did not start cleaning up after shutdown', async () =>
        serving.logs.find(line => line.includes('server: shutting down...')));
      const sealed = await request(serving, '/api/v1/chats/parent', 'PUT', { chatId: parent, parentChatId: child });
      expect(sealed.status).toBe(503);
      expect(await sealed.json()).toMatchObject({ errorCode: 'SERVER_SHUTTING_DOWN' });
      await refuseClaimant(binary, options, otherConfig);
      expect(serving.isRunning).toBe(true);
      expect((await Bun.file(registry).json()).sessions[child].parentChatId).toBeNull();
      const released = survivorsAtLeaseRelease(dirs.workspace, localWorkers);
      await signal('release');
      await shutdown;
      // Shutdown confirms the managed Local worker's exit before it releases the lease.
      expect(await withTimeout(released, 5_000, () => 'the workspace lease was not released')).toEqual([]);
      const reply = await pending;
      if (reply.code === 0) expect(JSON.parse(reply.stdout)).toMatchObject({ chatId: child, parentChatId: parent, changed: true });
      else expect(reply.stdout).toBe(''); // Shutdown may drain a connection before its reply is sent.

      successor = await GarconProcess.start({ ...options,
        environment: { GARCON_TEST_SHUTDOWN_CONTROL: successorControl, GARCON_EXECUTOR_BINARY: executorBinary },
        requestShutdown: () => writeFile(join(successorControl, 'shutdown'), ''),
      });
      const reopened = await request(successor, '/api/v1/chats');
      expect(reopened.status).toBe(200);
      const { sessions } = await reopened.json() as ChatListResponse;
      expect(sessions.filter(chat => chat.id === child)).toMatchObject([{ id: child, parentChatId: parent }]);
      expect(sessions.find(chat => chat.id === parent)?.parentChatId).toBeNull();
      const after = await cli(dirs, 'controller', ['ticket', 'list', '--project', project, '--json']);
      expect(after.code, after.stderr).toBe(0);
      expect(JSON.parse(after.stdout).items).toMatchObject([{ id: beforeTicket.id, title: ticketTitle }]);
      const again = await cli(dirs, 'controller', ['set-parent', child, parent, '--json']);
      expect(again.code, again.stderr).toBe(0);
      expect(JSON.parse(again.stdout)).toMatchObject({ changed: false, parentChatId: parent });
      await successor.stop();
      console.log(`${topology}: seal refused new work, claimant refused under hold, successor reopened the saved parent and ticket store`);
    } finally {
      await Promise.all([signal('arm'), signal('release')]);
      await Promise.allSettled([shutdown ?? controller?.stop(), successor?.stop(), pending]);
      try {
        await backend.stop(process.platform === 'win32' ? 'windows-ipc-forced' : undefined);
      } finally {
        await rm(root, { recursive: true, force: true });
      }
    }
  }, 60_000);
}

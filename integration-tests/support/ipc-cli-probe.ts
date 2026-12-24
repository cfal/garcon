import { cliConfigDir, type IntegrationFixture } from './cli-fixture.js';
import { withTimeout } from './deferred.js';
import { pumpLines } from './garcon-process.js';

export const probeBinary = process.env.GARCON_TEST_RUST_CLI_PROBE;
type Role = 'controller' | 'executor';
type Operation = 'context' | 'read' | 'create' | 'create-executor';
type Pinned = { event: 'pinned'; endpointGeneration: string; controllerInstance: string; target: string; workspaceName: string | null; storeId: string | null; requestId: string };
type Outcome = { kind: 'success' } | { kind: 'beforeDispatch'; generationMismatch: boolean; message: string }
  | { kind: 'http'; status: number; errorCode: string | null; message: string } | { kind: 'other'; message: string };
type ProbeEvent = Pinned | { event: 'result'; outcome: Outcome };

type SharedOperation = 'handoff' | 'export' | 'receipt' | 'steer' | 'stop' | 'fork' | 'ticket-bootstrap' | 'ticket-mutate'
  | 'browser-list'
  | 'stale-schedule-delete' | 'malformed-ticket' | 'invalid-executor-create' | 'unlisted-password-change'
  | 'unlisted-effective-generation' | 'raw-run' | 'raw-fork' | 'raw-fork-run' | 'retired-chat-list' | 'retired-chat-messages';

export async function invokeCliProbe<T>(configDir: string, role: Role, operation: SharedOperation, input: unknown, timeoutMs = 60_000): Promise<T> {
  if (!probeBinary) throw new Error('Build ipc-restart-probe and set GARCON_TEST_RUST_CLI_PROBE');
  const probe = Bun.spawn([probeBinary, configDir, role, `invoke:${operation}`, JSON.stringify(input)], {
    stdin: 'ignore', stdout: 'pipe', stderr: 'pipe',
  });
  try {
    const [code, stdout, stderr] = await withTimeout(Promise.all([
      probe.exited, new Response(probe.stdout).text(), new Response(probe.stderr).text(),
    ]), timeoutMs, () => `IPC probe timed out: ${operation}`);
    if (code !== 0) throw new Error(`IPC probe failed (${operation}, ${code}): ${stderr}`);
    return JSON.parse(stdout) as T;
  } finally {
    if (probe.exitCode === null && probe.signalCode === null) probe.kill();
    await probe.exited;
  }
}

export async function holdOperation(fixture: IntegrationFixture, role: Role, operation: Operation, project: string) {
  return holdOperationAt(cliConfigDir(fixture, role), role, operation, project);
}

async function holdOperationAt(config: string, role: Role, operation: Operation, project: string) {
  if (!probeBinary) throw new Error('Build ipc-restart-probe and set GARCON_TEST_RUST_CLI_PROBE');
  const probe = Bun.spawn([probeBinary, config, role, operation, project], { stdin: 'pipe', stdout: 'pipe', stderr: 'pipe' });
  const stderr = new Response(probe.stderr).text();
  const pinned = Promise.withResolvers<Pinned>();
  let outcome: Outcome | undefined;
  const read = pumpLines(probe.stdout, 'stdout', () => {}, line => {
    const event: ProbeEvent = JSON.parse(line.slice('[stdout] '.length));
    if (event.event === 'pinned') pinned.resolve(event);
    else outcome = event.outcome;
  });
  const completed = Promise.all([probe.exited, stderr, read]).then(([code, diagnostic]) => {
    if (code !== 0) throw new Error(`IPC restart probe exited (${code}): ${diagnostic}`);
    return outcome;
  });
  void completed.catch(() => undefined);
  let released = false;
  const close = async () => {
    if (!released) probe.stdin.end();
    try {
      await withTimeout(completed, 20_000, () => 'IPC restart probe did not finish');
    } finally {
      if (probe.exitCode === null && probe.signalCode === null) probe.kill();
      await probe.exited;
    }
  };
  try {
    const snapshot = await withTimeout(Promise.race([pinned.promise, completed.then(() => {
      throw new Error('IPC restart probe exited before pinning a context');
    })]), 30_000, () => 'IPC restart probe did not pin a context');
    return { snapshot, close, release: async () => {
      probe.stdin.write('continue\n');
      probe.stdin.end();
      released = true;
      const result = await withTimeout(completed, 30_000, () => 'IPC restart probe did not report an operation result');
      if (!result) throw new Error('IPC restart probe returned without an operation result');
      return result;
    } };
  } catch (error) {
    await close().catch(() => undefined);
    throw error;
  }
}

export async function inspectCliContext(fixture: IntegrationFixture, role: Role) {
  return inspectCliContextAt(cliConfigDir(fixture, role), role);
}

export async function inspectCliContextAt(config: string, role: Role) {
  const probe = await holdOperationAt(config, role, 'context', '');
  await probe.close();
  return probe.snapshot;
}

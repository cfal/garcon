import type { IntegrationFixture } from './cli-fixture.js';
import { withTimeout } from './deferred.js';
import { pumpLines } from './garcon-process.js';

export const probeBinary = process.env.GARCON_TEST_RUST_CLI_PROBE;
type Role = 'controller' | 'executor';
type Operation = 'context' | 'read' | 'create';
type Pinned = { event: 'pinned'; endpointGeneration: string; controllerInstance: string; target: string; workspaceName: string | null; storeId: string | null; requestId: string };
type Outcome = { kind: 'success' } | { kind: 'beforeDispatch'; generationMismatch: boolean; message: string }
  | { kind: 'http'; status: number; errorCode: string | null } | { kind: 'other'; message: string };
type ProbeEvent = Pinned | { event: 'result'; outcome: Outcome };

export async function holdOperation(fixture: IntegrationFixture, role: Role, operation: Operation, project: string) {
  if (!probeBinary) throw new Error('Build ipc-restart-probe and set GARCON_TEST_RUST_CLI_PROBE');
  const config = (role === 'controller' ? fixture.dirs : fixture.executionDirs).config;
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
  const probe = await holdOperation(fixture, role, 'context', '');
  await probe.close();
  return probe.snapshot;
}

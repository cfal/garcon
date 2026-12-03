import { expect, test } from 'bun:test';
import { parseTicketWriteResult } from '../../../common/ticket-records.js';
import { runCli, type IntegrationFixture } from '../../support/cli-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { pumpLines } from '../../support/garcon-process.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

// The held GarconClient proves where an old operation is refused across an actual process
// replacement. Fresh CLI commands and ticket readback prove the replacement works and the
// stale mutations did not commit. Neither count is a stream-byte witness: the garcon-ipc
// pinned-generation replacement test separately proves that the new stream sends zero HTTP bytes.
const probeBinary = process.env.GARCON_TEST_RUST_CLI_PROBE;
const project = 'Synthetic independent replacement';
type Role = 'controller' | 'executor';
type Operation = 'read' | 'create';
type Pinned = { event: 'pinned'; endpointGeneration: string; controllerInstance: string; target: string; storeId: string; requestId: string };
type Outcome = { kind: 'success' } | { kind: 'beforeDispatch'; generationMismatch: boolean; message: string }
  | { kind: 'http'; status: number; errorCode: string | null } | { kind: 'other'; message: string };
type ProbeEvent = Pinned | { event: 'result'; outcome: Outcome };

async function holdOperation(fixture: IntegrationFixture, role: Role, operation: Operation) {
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

for (const executionBackend of backendsForTrace(['remote-controller-dials', 'remote-executor-dials'])) {
  for (const replacement of ['controller', 'executor'] as const) {
    test.skipIf(!probeBinary || process.env.GARCON_TEST_CONTROLLER !== 'rust' || process.env.GARCON_TEST_WORKER !== 'rust')(
      `A pinned CLI cannot retarget across ${replacement}-only replacement (${executionBackend})`, async () => {
        await withIntegrationFixture('cli-ipc-replacement', async fixture => {
          const executorId = fixture.client.executorId;
          const controllerPid = fixture.garcon.pid;
          await fixture.client.patch(`/api/v1/executors/${executorId}`, { allowControllerCli: true });
          const probes: Awaited<ReturnType<typeof holdOperation>>[] = [];
          const hold = async (role: Role, operation: Operation) => {
            const probe = await holdOperation(fixture, role, operation);
            probes.push(probe);
            return probe;
          };
          try {
            const direct = await hold('controller', replacement === 'controller' ? 'create' : 'read');
            const workerRead = await hold('executor', 'read');
            const workerCreate = await hold('executor', 'create');
            expect(workerRead.snapshot).toMatchObject({ controllerInstance: direct.snapshot.controllerInstance, target: executorId, storeId: direct.snapshot.storeId });
            expect(workerCreate.snapshot).toMatchObject({ controllerInstance: direct.snapshot.controllerInstance, target: executorId,
              endpointGeneration: workerRead.snapshot.endpointGeneration, storeId: direct.snapshot.storeId });

            if (replacement === 'controller') {
              await fixture.crashAndRestartGarcon({ reusePort: true, preserveExecutorWorker: true });
              expect(fixture.garcon.pid).not.toBe(controllerPid);
            } else {
              await fixture.crashAndRestartExecutorWorker();
              expect(fixture.garcon.pid).toBe(controllerPid);
            }
            const [freshDirect, freshWorker] = [await hold('controller', 'read'), await hold('executor', 'read')];
            expect(freshWorker.snapshot).toMatchObject({ controllerInstance: freshDirect.snapshot.controllerInstance, target: executorId, storeId: direct.snapshot.storeId });
            const endpointRefusal = { kind: 'beforeDispatch', generationMismatch: true };
            const controllerRefusal = { kind: 'http', status: 409, errorCode: 'CLI_CONTROLLER_CHANGED' };
            const outcomes = [await direct.release(), await workerRead.release(), await workerCreate.release()];
            if (replacement === 'controller') {
              expect(freshDirect.snapshot.controllerInstance).not.toBe(direct.snapshot.controllerInstance);
              expect(freshDirect.snapshot.endpointGeneration).not.toBe(direct.snapshot.endpointGeneration);
              expect(freshWorker.snapshot.endpointGeneration).toBe(workerRead.snapshot.endpointGeneration);
              expect(outcomes).toMatchObject([endpointRefusal, controllerRefusal, controllerRefusal]);
            } else {
              expect(freshDirect.snapshot.controllerInstance).toBe(direct.snapshot.controllerInstance);
              expect(freshDirect.snapshot.endpointGeneration).toBe(direct.snapshot.endpointGeneration);
              expect(freshWorker.snapshot.endpointGeneration).not.toBe(workerRead.snapshot.endpointGeneration);
              expect(outcomes).toMatchObject([{ kind: 'success' }, endpointRefusal, endpointRefusal]);
            }

            const readTickets = async () => {
              const result = await runCli(fixture, ['ticket', 'list', '--project', project, '--json'], 'controller');
              expect(result, result.stderr).toMatchObject({ exitCode: 0, stderr: '' });
              return JSON.parse(result.stdout).items;
            };
            expect(await readTickets()).toEqual([]);
            const admitted = await runCli(fixture, ['ticket', 'create', '--project', project, '--title', 'Fresh invocation', '--json'], 'executor');
            expect(admitted, admitted.stderr).toMatchObject({ exitCode: 0 });
            const ticket = parseTicketWriteResult(JSON.parse(admitted.stdout)).ticket;
            const records = await readTickets();
            expect(records).toHaveLength(1);
            expect(records[0]).toMatchObject({ id: ticket.id, createdBy: { kind: 'executor', executorId } });
            console.log(`CLI ${replacement} replacement ${executionBackend}: ${JSON.stringify({
              old: [direct.snapshot, workerRead.snapshot, workerCreate.snapshot], next: [freshDirect.snapshot, freshWorker.snapshot], outcomes,
              oldControllerRefusals: outcomes.filter(result => result.kind === 'http').length,
              endpointGenerationRefusals: outcomes.filter(result => result.kind === 'beforeDispatch').length,
              staleTickets: 0, freshTickets: records.length,
            })}`);
          } finally {
            await Promise.all(probes.map(probe => probe.close()));
          }
        }, { executionBackend, projectRoots: 'separate', windowsFinalTeardown: 'windows-ipc-forced' });
      }, 120_000,
    );
  }
}

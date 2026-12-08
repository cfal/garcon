import { expect, test } from 'bun:test';
import { parseTicketWriteResult } from '../../../contract/ticket-records.js';
import { runCli } from '../../support/cli-fixture.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { holdOperation, probeBinary } from '../../support/ipc-cli-probe.js';

// The held CLI probes fence stale operations across process replacement.
// Fresh CLI commands and ticket readback verify that no stale mutation committed.
const project = 'Synthetic independent replacement';
type Role = 'controller' | 'executor';
type Operation = 'read' | 'create';
type RestartProbe = Awaited<ReturnType<typeof holdOperation>>;

for (const executionBackend of backendsForTrace(['remote-controller-dials', 'remote-executor-dials'])) {
  for (const replacement of ['controller', 'executor'] as const) {
    test(
      `A pinned CLI cannot retarget across ${replacement}-only replacement (${executionBackend})`, async () => {
        if (!probeBinary) throw new Error('Build ipc-restart-probe and set GARCON_TEST_RUST_CLI_PROBE');
        await withIntegrationFixture('cli-ipc-replacement', async fixture => {
          const executorId = fixture.client.executorId;
          const controllerPid = fixture.garcon.pid;
          await fixture.client.patch(`/api/v1/executors/${executorId}`, { allowControllerCli: true });
          const probes: RestartProbe[] = [];
          const hold = async (role: Role, operation: Operation) => {
            const held = await holdOperation(fixture, role, operation, project);
            probes.push(held);
            return held;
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
            const outcomes = replacement === 'controller'
              ? [await direct.release(), await workerRead.release(), await workerCreate.release()]
              : [await direct.release(), await workerRead.release(), await workerCreate.release()];
            const [directOutcome, workerReadOutcome, workerWriteOutcome] = outcomes;
            if (replacement === 'controller') {
              // The surviving worker rejects the stale controller fence.
              expect(freshDirect.snapshot.controllerInstance).not.toBe(direct.snapshot.controllerInstance);
              expect(freshDirect.snapshot.endpointGeneration).not.toBe(direct.snapshot.endpointGeneration);
              expect(freshWorker.snapshot.endpointGeneration).toBe(workerRead.snapshot.endpointGeneration);
              expect(directOutcome).toMatchObject(endpointRefusal);
              expect(workerReadOutcome).toMatchObject(controllerRefusal);
              expect(workerWriteOutcome).toMatchObject(controllerRefusal);
            } else {
              // The unchanged direct client still works after the worker is replaced.
              expect(freshDirect.snapshot.controllerInstance).toBe(direct.snapshot.controllerInstance);
              expect(freshDirect.snapshot.endpointGeneration).toBe(direct.snapshot.endpointGeneration);
              expect(freshWorker.snapshot.endpointGeneration).not.toBe(workerRead.snapshot.endpointGeneration);
              expect(directOutcome).toMatchObject({ kind: 'success' });
              expect(workerReadOutcome).toMatchObject(endpointRefusal);
              expect(workerWriteOutcome).toMatchObject(endpointRefusal);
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
        }, { executionBackend, projectRoots: 'separate',
          windowsFinalTeardown: 'windows-ipc-forced' });
      }, 120_000,
    );
  }
}

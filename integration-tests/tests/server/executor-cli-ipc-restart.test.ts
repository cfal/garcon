import { expect, test } from 'bun:test';
import { parseTicketWriteResult } from '../../../common/ticket-records.js';
import { runCli, type IntegrationFixture } from '../../support/cli-fixture.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { holdOperation, probeBinary } from '../../support/ipc-cli-probe.js';

// The held GarconClient proves where an old operation is refused across an actual process
// replacement. Fresh CLI commands and ticket readback prove the replacement works and the
// stale mutations did not commit. Neither count is a stream-byte witness: the garcon-ipc
// pinned-generation replacement test separately proves that the new stream sends zero HTTP bytes.
const project = 'Synthetic independent replacement';
type Role = 'controller' | 'executor';
type Operation = 'read' | 'create';

for (const executionBackend of backendsForTrace(['remote-controller-dials', 'remote-executor-dials'])) {
  for (const replacement of ['controller', 'executor'] as const) {
    test.skipIf(process.env.GARCON_TEST_CONTROLLER !== 'rust' || process.env.GARCON_TEST_WORKER !== 'rust')(
      `A pinned CLI cannot retarget across ${replacement}-only replacement (${executionBackend})`, async () => {
        if (!probeBinary) throw new Error('Build ipc-restart-probe and set GARCON_TEST_RUST_CLI_PROBE');
        await withIntegrationFixture('cli-ipc-replacement', async fixture => {
          const executorId = fixture.client.executorId;
          const controllerPid = fixture.garcon.pid;
          await fixture.client.patch(`/api/v1/executors/${executorId}`, { allowControllerCli: true });
          const probes: Awaited<ReturnType<typeof holdOperation>>[] = [];
          const hold = async (role: Role, operation: Operation) => {
            const probe = await holdOperation(fixture, role, operation, project);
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

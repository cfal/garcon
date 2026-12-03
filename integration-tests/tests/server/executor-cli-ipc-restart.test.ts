import { expect, test } from 'bun:test';
import { parseTicketWriteResult } from '../../../common/ticket-records.js';
import { discoverRuntime } from '../../../legacy/cli/discovery.js';
import { CliError } from '../../../legacy/cli/errors.js';
import { GarconClient, GarconHttpError } from '../../../legacy/cli/garcon-client.js';
import { cliConfigDir, cliImplementation, runCli, type IntegrationFixture } from '../../support/cli-fixture.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { holdOperation, probeBinary } from '../../support/ipc-cli-probe.js';

// The held GarconClient proves where an old operation is refused across an actual process
// replacement. Fresh CLI commands and ticket readback prove the replacement works and the
// stale mutations did not commit. Neither count is a stream-byte witness: only the native
// garcon-ipc pinned-generation test proves that a successor sees zero HTTP bytes.
const project = 'Synthetic independent replacement';
type Role = 'controller' | 'executor';
type Operation = 'read' | 'create';
type NativeProbe = Awaited<ReturnType<typeof holdOperation>>;
type Outcome = Awaited<ReturnType<NativeProbe['release']>>
  | { kind: 'referenceRefusal'; reason: 'identity-mismatch' | 'old-address-unreachable' };
type RestartProbe = {
  snapshot: {
    endpointIdentity: string;
    controllerInstance: string;
    target: string;
    storeId: string | null;
    requestId: string;
  };
  close?: () => Promise<void>;
  release: (replacement?: RestartProbe) => Promise<Outcome>;
  referenceAddress?: string;
};

async function holdReferenceOperation(fixture: IntegrationFixture, role: Role, operation: Operation): Promise<RestartProbe> {
  const connection = await discoverRuntime({ configDir: cliConfigDir(fixture, role), runtime: role });
  const client = new GarconClient(connection);
  const { storeId } = await client.getTicketBootstrap();
  const requestId = crypto.randomUUID();
  return {
    snapshot: { endpointIdentity: connection.endpointInstanceId, controllerInstance: client.serverInstanceId,
      target: client.defaultExecutorId, storeId, requestId },
    referenceAddress: connection.baseUrl,
    async release(replacement) {
      if (replacement) {
        try {
          if (!await client.verifyRuntime()) return { kind: 'referenceRefusal', reason: 'identity-mismatch' };
        } catch (error) {
          if (replacement.referenceAddress && replacement.referenceAddress !== connection.baseUrl
            && error instanceof CliError && error.phase === 'runtime verification'
            && error.message === 'runtime probe could not reach the server') {
            return { kind: 'referenceRefusal', reason: 'old-address-unreachable' };
          }
          throw error;
        }
      }
      try {
        if (operation === 'read') await client.getTicketBootstrap();
        else await client.mutateTicket({ requestId, expectedStoreId: storeId, payload: {
          action: 'create', input: { title: 'Stale invocation must not create this ticket', project: { project } },
        } });
        return { kind: 'success' };
      } catch (error) {
        if (!(error instanceof GarconHttpError)) throw error;
        return { kind: 'http', status: error.status, errorCode: error.errorCode, message: error.message };
      }
    },
  };
}

for (const executionBackend of backendsForTrace(['remote-controller-dials', 'remote-executor-dials'])) {
  for (const replacement of ['controller', 'executor'] as const) {
    test(
      `A pinned CLI cannot retarget across ${replacement}-only replacement (${executionBackend})`, async () => {
        const native = { controller: cliImplementation('controller') === 'rust', executor: cliImplementation('executor') === 'rust' };
        if ((native.controller || native.executor) && !probeBinary) throw new Error('Build ipc-restart-probe and set GARCON_TEST_RUST_CLI_PROBE');
        await withIntegrationFixture('cli-ipc-replacement', async fixture => {
          const executorId = fixture.client.executorId;
          const controllerPid = fixture.garcon.pid;
          await fixture.client.patch(`/api/v1/executors/${executorId}`, { allowControllerCli: true });
          const probes: RestartProbe[] = [];
          const hold = async (role: Role, operation: Operation) => {
            if (!native[role]) return holdReferenceOperation(fixture, role, operation);
            const held = await holdOperation(fixture, role, operation, project);
            const probe = { ...held, snapshot: { ...held.snapshot, endpointIdentity: held.snapshot.endpointGeneration } };
            probes.push(probe);
            return probe;
          };
          try {
            const direct = await hold('controller', replacement === 'controller' ? 'create' : 'read');
            const workerRead = await hold('executor', 'read');
            const workerCreate = await hold('executor', 'create');
            expect(workerRead.snapshot).toMatchObject({ controllerInstance: direct.snapshot.controllerInstance, target: executorId, storeId: direct.snapshot.storeId });
            expect(workerCreate.snapshot).toMatchObject({ controllerInstance: direct.snapshot.controllerInstance, target: executorId,
              endpointIdentity: workerRead.snapshot.endpointIdentity, storeId: direct.snapshot.storeId });

            if (replacement === 'controller') {
              await fixture.crashAndRestartGarcon({ reusePort: true, preserveExecutorWorker: true });
              expect(fixture.garcon.pid).not.toBe(controllerPid);
            } else {
              await fixture.crashAndRestartExecutorWorker();
              expect(fixture.garcon.pid).toBe(controllerPid);
            }
            const [freshDirect, freshWorker] = [await hold('controller', 'read'), await hold('executor', 'read')];
            expect(freshWorker.snapshot).toMatchObject({ controllerInstance: freshDirect.snapshot.controllerInstance, target: executorId, storeId: direct.snapshot.storeId });
            const endpointRefusal = native[replacement] ? { kind: 'beforeDispatch', generationMismatch: true }
              : replacement === 'controller' ? { kind: 'referenceRefusal', reason: 'identity-mismatch' }
              : { kind: 'referenceRefusal' };
            const controllerRefusal = { kind: 'http', status: 409, errorCode: 'CLI_CONTROLLER_CHANGED' };
            const outcomes = replacement === 'controller'
              ? [await direct.release(freshDirect), await workerRead.release(), await workerCreate.release()]
              : [await direct.release(), await workerRead.release(freshWorker), await workerCreate.release(freshWorker)];
            const [directOutcome, workerReadOutcome, workerWriteOutcome] = outcomes;
            if (replacement === 'controller') {
              // The reference rejects the old controller proof; the surviving worker rejects the stale controller fence.
              expect(freshDirect.snapshot.controllerInstance).not.toBe(direct.snapshot.controllerInstance);
              expect(freshDirect.snapshot.endpointIdentity).not.toBe(direct.snapshot.endpointIdentity);
              expect(freshWorker.snapshot.endpointIdentity).toBe(workerRead.snapshot.endpointIdentity);
              expect(directOutcome).toMatchObject(endpointRefusal);
              expect(workerReadOutcome).toMatchObject(controllerRefusal);
              expect(workerWriteOutcome).toMatchObject(controllerRefusal);
            } else {
              // The reference refuses the old worker's proof or retired address; the unchanged direct client still works.
              expect(freshDirect.snapshot.controllerInstance).toBe(direct.snapshot.controllerInstance);
              expect(freshDirect.snapshot.endpointIdentity).toBe(direct.snapshot.endpointIdentity);
              expect(freshWorker.snapshot.endpointIdentity).not.toBe(workerRead.snapshot.endpointIdentity);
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
              referenceIdentityRefusals: outcomes.filter(result => result.kind === 'referenceRefusal').length,
              staleTickets: 0, freshTickets: records.length,
            })}`);
          } finally {
            await Promise.all(probes.map(probe => probe.close?.()));
          }
        }, { executionBackend, projectRoots: 'separate',
          windowsFinalTeardown: native.controller && native.executor ? 'windows-ipc-forced' : undefined });
      }, 120_000,
    );
  }
}

import { describe, expect, spyOn, test } from 'bun:test';
import { ExecutorProcess, remoteLaneBackends, reusableListenPort } from '../../support/execution-backend.js';
import { GarconProcess } from '../../support/garcon-process.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';

describe('execution backend fixture', () => {
  test('skips reserved listen ports even when nothing is listening', async () => {
    const random = spyOn(Math, 'random');
    try {
      const reservedPort = await reusableListenPort();
      const reservedDraw = random.mock.results.at(-1);
      if (reservedDraw?.type !== 'return') throw new Error('Expected a completed random draw');
      random.mockClear();
      random.mockReturnValueOnce(reservedDraw.value);

      expect(await reusableListenPort([reservedPort])).not.toBe(reservedPort);
      expect(random.mock.calls.length).toBeGreaterThanOrEqual(2);
    } finally {
      random.mockRestore();
    }
  });

  test('fails bounded allocation rather than returning a reserved port', async () => {
    const random = spyOn(Math, 'random');
    try {
      const reservedPort = await reusableListenPort();
      const reservedDraw = random.mock.results.at(-1);
      if (reservedDraw?.type !== 'return') throw new Error('Expected a completed random draw');
      random.mockReturnValue(reservedDraw.value);
      random.mockClear();

      expect(await throwingRejectionOf(reusableListenPort([reservedPort]))).toThrow('No free');
      expect(random).toHaveBeenCalledTimes(20);
    } finally {
      random.mockRestore();
    }
  });

  test.each(['restartGarcon', 'crashAndRestartGarcon'] as const)(
    '%s does not reuse the stopped worker port for the replacement controller',
    async (restart) => {
      const controllerStarts = spyOn(GarconProcess, 'start');
      const workerStarts = spyOn(ExecutorProcess, 'start');
      try {
        await withIntegrationFixture(`worker-port-${restart}`, async (fixture) => {
          const connection = workerStarts.mock.calls[0]![0].connection;
          if (connection.kind !== 'listen') throw new Error('Expected a listening worker');
          expect(connection.port).toBe(0);
          expect(controllerStarts.mock.calls[0]![0].port).toBe(0);
          const workerStart = workerStarts.mock.results[0];
          if (workerStart?.type !== 'return') throw new Error('Expected worker startup');
          const worker = await workerStart.value;
          const workerPort = Number(new URL(await worker.listening()).port);

          await fixture[restart]();

          expect(Number(new URL(fixture.garcon.baseUrl).port)).not.toBe(workerPort);
          expect(workerStarts).toHaveBeenCalledTimes(2);
          expect(workerStarts.mock.calls[1]![0]).toEqual({
            ...workerStarts.mock.calls[0]![0],
            connection: { ...connection, port: workerPort },
          });
          await fixture.client.ping();
        }, { executionBackend: 'remote-controller-dials' });
      } finally {
        controllerStarts.mockRestore();
        workerStarts.mockRestore();
      }
    },
    120_000,
  );

  test.each(['restartGarcon', 'crashAndRestartExecutorWorker'] as const)(
    '%s retries a worker address collision on an OS-assigned port',
    async (restart) => {
      await withIntegrationFixture(`worker-address-collision-${restart}`, async (fixture) => {
        const workerStarts = spyOn(ExecutorProcess, 'start');
        const listening = spyOn(ExecutorProcess.prototype, 'listening');
        try {
          listening.mockRejectedValueOnce(new Error('Execution worker exited (1)\nAddress already in use (os error 98)'));
          await fixture[restart]();

          expect(workerStarts).toHaveBeenCalledTimes(2);
          expect(workerStarts.mock.calls[1]![0].connection).toMatchObject({ kind: 'listen', port: 0 });
          await fixture.client.ping();
        } finally {
          listening.mockRestore();
          workerStarts.mockRestore();
        }
      }, { executionBackend: 'remote-controller-dials' });
    },
    120_000,
  );

  test.each(['listener', 'controller'] as const)(
    'starts the paired listener first and cleans up on %s failure',
    async (failure) => {
      await withIntegrationFixture(`restart-${failure}-failure`, async (fixture) => {
        const controllerStarts = spyOn(GarconProcess, 'start');
        const workerStarts = spyOn(ExecutorProcess, 'start');
        const listening = spyOn(ExecutorProcess.prototype, 'listening');
        try {
          const error = new Error(`Synthetic ${failure} failure`);
          if (failure === 'listener') listening.mockRejectedValueOnce(error);
          else controllerStarts.mockRejectedValueOnce(error);

          expect(await throwingRejectionOf(fixture.restartGarcon())).toThrow(error.message);
          expect(controllerStarts).toHaveBeenCalledTimes(failure === 'listener' ? 0 : 1);
          expect(listening).toHaveBeenCalledTimes(1);
          const start = workerStarts.mock.results[0];
          if (start?.type !== 'return') throw new Error('Expected worker startup');
          const { child } = await start.value;
          expect(child.exitCode != null || child.signalCode != null).toBe(true);
        } finally {
          listening.mockRestore();
          workerStarts.mockRestore();
          controllerStarts.mockRestore();
        }
      }, { executionBackend: 'remote-controller-dials' });
    },
    120_000,
  );

  test('retains replacement controller diagnostics when an intercepted worker cannot start', async () => {
    const controllerStarts = spyOn(GarconProcess, 'start');
    const workerStarts = spyOn(ExecutorProcess, 'start');
    try {
      await withIntegrationFixture('worker-startup-diagnostics', async (fixture) => {
        workerStarts.mockRejectedValueOnce(new Error('Synthetic worker startup failure'));
        const failure = await fixture.restartGarcon().catch((error: unknown) => error);
        expect(failure).toBeInstanceOf(Error);
        if (!(failure instanceof Error)) throw new Error('Expected worker startup failure');

        const controllerStart = controllerStarts.mock.results[1];
        if (controllerStart?.type !== 'return') throw new Error('Expected controller startup');
        const replacement = await controllerStart.value;
        expect(failure.message).toContain('Synthetic worker startup failure');
        expect(failure.message).toContain(`Controller logs (${replacement.baseUrl}):`);
        expect(failure.message).toContain(replacement.describeLogs());
        expect(failure.message).toContain('Worker logs:');
      }, {
        executionBackend: 'remote-controller-dials',
        interceptExecutorConnection: async url => url.href,
      });
    } finally {
      workerStarts.mockRestore();
      controllerStarts.mockRestore();
    }
  }, 120_000);
});

test('worker-only tests run once on their own remote lane and never on the Local lane', () => {
  expect(remoteLaneBackends({})).toEqual([]);
  expect(remoteLaneBackends({ GARCON_TEST_EXECUTION_BACKEND: 'local' })).toEqual([]);
  expect(remoteLaneBackends({ GARCON_TEST_EXECUTION_BACKEND: 'remote-controller-dials' })).toEqual(['remote-controller-dials']);
  expect(remoteLaneBackends({ GARCON_TEST_EXECUTION_BACKEND: 'remote-executor-dials' })).toEqual(['remote-executor-dials']);
});

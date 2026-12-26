import { describe, expect, spyOn, test } from 'bun:test';
import { createServer, type Socket } from 'node:net';
import { ExecutorProcess, remoteLaneBackends } from '../../support/execution-backend.js';
import { GarconProcess } from '../../support/garcon-process.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';

describe('execution backend fixture', () => {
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
        const bindFailure = spyOn(ExecutorProcess.prototype, 'addressInUse').mockReturnValueOnce(true);
        try {
          listening.mockRejectedValueOnce(new Error('Execution worker exited (1)\nAddress already in use (os error 98)'));
          await fixture[restart]();

          expect(workerStarts).toHaveBeenCalledTimes(2);
          expect(bindFailure).toHaveBeenCalledTimes(1);
          expect(workerStarts.mock.calls[1]![0].connection).toMatchObject({ kind: 'listen', port: 0 });
          await fixture.client.ping();
        } finally {
          bindFailure.mockRestore();
          listening.mockRestore();
          workerStarts.mockRestore();
        }
      }, { executionBackend: 'remote-controller-dials' });
    },
    120_000,
  );

  test('updates an intercepted worker connection after a collision', async () => {
    const intercepted: URL[] = [];
    await withIntegrationFixture('intercepted-worker-address-collision', async (fixture) => {
      const listening = spyOn(ExecutorProcess.prototype, 'listening');
      const bindFailure = spyOn(ExecutorProcess.prototype, 'addressInUse').mockReturnValueOnce(true);
      try {
        listening.mockRejectedValueOnce(new Error('Execution worker exited (1)\nAddress already in use (os error 98)'));
        await fixture.restartGarcon();

        expect(intercepted).toHaveLength(2);
        expect(Number(intercepted[1]!.port)).not.toBe(Number(intercepted[0]!.port));
        await fixture.client.ping();
      } finally {
        bindFailure.mockRestore();
        listening.mockRestore();
      }
    }, {
      executionBackend: 'remote-controller-dials',
      interceptExecutorConnection: async (url) => {
        intercepted.push(url);
        return url.href;
      },
    });
  }, 120_000);

  test('retries a real occupied worker port on an OS-assigned port', async () => {
    const blocker = createServer();
    const connections = new Set<Socket>();
    blocker.on('connection', (socket) => {
      connections.add(socket);
      socket.on('close', () => connections.delete(socket));
    });
    const workerStarts = spyOn(ExecutorProcess, 'start');
    try {
      await withIntegrationFixture('worker-real-address-collision', async (fixture) => {
        const first = workerStarts.mock.results[0];
        if (first?.type !== 'return') throw new Error('Expected initial worker startup');
        const worker = await first.value;
        const workerPort = Number(new URL(await worker.listening()).port);

        await fixture.restartGarcon({
          beforeStart: async () => {
            await new Promise<void>((resolve, reject) => {
              blocker.once('error', reject);
              blocker.listen(workerPort, '127.0.0.1', () => resolve());
            });
          },
        });

        expect(workerStarts).toHaveBeenCalledTimes(3);
        expect(workerStarts.mock.calls[2]![0].connection).toMatchObject({ kind: 'listen', port: 0 });
        await fixture.client.ping();
      }, { executionBackend: 'remote-controller-dials' });
    } finally {
      workerStarts.mockRestore();
      for (const socket of connections) socket.destroy();
      await new Promise<void>((resolve, reject) => {
        blocker.close(error => error ? reject(error) : resolve());
      });
    }
  }, 120_000);

  test('crashAndRestartExecutorWorker retries the old port and falls back only on collision', async () => {
    const collision = spyOn(ExecutorProcess.prototype, 'addressInUse');
    const workerStarts = spyOn(ExecutorProcess, 'start');
    try {
      await withIntegrationFixture('worker-preserves-old-port', async (fixture) => {
        const first = workerStarts.mock.results[0];
        if (first?.type !== 'return') throw new Error('Expected initial worker startup');
        const worker = await first.value;
        const workerPort = Number(new URL(await worker.listening()).port);

        await fixture.crashAndRestartExecutorWorker();

        expect(workerStarts.mock.calls[1]![0].connection).toMatchObject({ kind: 'listen', port: workerPort });
        if (workerStarts.mock.calls.length === 3) {
          expect(collision.mock.results).toEqual([{ type: 'return', value: true }]);
          expect(workerStarts.mock.calls[2]![0].connection).toMatchObject({ kind: 'listen', port: 0 });
        } else {
          expect(workerStarts).toHaveBeenCalledTimes(2);
        }
        await fixture.client.ping();
      }, { executionBackend: 'remote-controller-dials' });
    } finally {
      collision.mockRestore();
      workerStarts.mockRestore();
    }
  }, 120_000);

  test('does not retry port 0 after a confirmed bind failure', async () => {
    await withIntegrationFixture('worker-no-port-zero-retry', async (fixture) => {
      const workerStarts = spyOn(ExecutorProcess, 'start');
      const listening = spyOn(ExecutorProcess.prototype, 'listening');
      const bindFailure = spyOn(ExecutorProcess.prototype, 'addressInUse').mockReturnValue(true);
      try {
        const error = new Error('Execution worker exited (1)\nAddress already in use (os error 98)');
        listening.mockRejectedValue(error);

        expect(await throwingRejectionOf(fixture.restartGarcon())).toThrow('Address already in use');

        expect(workerStarts).toHaveBeenCalledTimes(2);
        expect(workerStarts.mock.calls[1]![0].connection).toMatchObject({ kind: 'listen', port: 0 });
        expect(bindFailure).toHaveBeenCalledTimes(1);
      } finally {
        bindFailure.mockRestore();
        listening.mockRestore();
        workerStarts.mockRestore();
      }
    }, { executionBackend: 'remote-controller-dials' });
  }, 120_000);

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

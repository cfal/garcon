import { once } from 'node:events';
import { chmod, copyFile } from 'node:fs/promises';
import { createServer, type AddressInfo, type Socket } from 'node:net';
import { join } from 'node:path';
import { tcpLinkProxy } from '../../legacy/server/remote/__tests__/tcp-link-proxy.js';
import { executionBackend } from './execution-backend.js';
import type { ScriptedPiTestEnvironment } from './scripted-pi.js';

export async function startPiScheduleSettlementHold(environment: ScriptedPiTestEnvironment) {
  const backend = executionBackend();
  if (backend === 'in-process') throw new Error('A notice-first hold needs a remote executor link');
  const held = Promise.withResolvers<Buffer>();
  void held.promise.catch(() => undefined);
  let peer: Socket | undefined;
  const server = createServer(socket => {
    if (peer) {
      socket.destroy();
      return;
    }
    peer = socket;
    let bytes = Buffer.alloc(0);
    socket.on('error', error => held.reject(error));
    socket.on('data', chunk => {
      bytes = Buffer.concat([bytes, typeof chunk === 'string' ? Buffer.from(chunk) : chunk]);
      if (bytes.includes(10)) held.resolve(bytes);
    });
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  let proxy: Awaited<ReturnType<typeof tcpLinkProxy>> | undefined;
  const { serverEnvironment } = environment;
  return {
    entered: held.promise,
    fixtureOptions: {
      ...environment,
      async prepareWorkspace(directories: Parameters<typeof environment.prepareWorkspace>[0]) {
        await environment.prepareWorkspace(directories);
        const launcher = join(directories.home, 'pi-schedule-settlement-relay');
        await copyFile(new URL('./pi-schedule-settlement-relay.cjs', import.meta.url), launcher);
        await chmod(launcher, 0o700);
        Object.assign(serverEnvironment, {
          GARCON_TEST_REAL_PI: serverEnvironment.GARCON_PI_BINARY,
          GARCON_PI_BINARY: launcher,
          GARCON_TEST_PI_SETTLE_PORT: String((server.address() as AddressInfo).port),
        });
      },
      async interceptExecutorConnection(url: URL) {
        proxy = await tcpLinkProxy(url);
        return proxy.url;
      },
    },
    holdControllerTraffic() {
      if (!proxy || proxy.activeConnectionIds.length !== 2) throw new Error('Missing ready executor link');
      proxy.capture(1).hold(backend === 'remote-executor-dials' ? 'fromTarget' : 'toTarget');
    },
    releaseSettlement() {
      peer?.end();
    },
    restoreControllerTraffic() {
      proxy?.restore();
    },
    async close() {
      peer?.destroy();
      await proxy?.close();
      await new Promise<void>(resolve => server.close(() => resolve()));
    },
  };
}

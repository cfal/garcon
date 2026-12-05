import { once } from 'node:events';
import { createServer, type Socket } from 'node:net';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { withTimeout } from './deferred.js';
import { controllerLaunch } from './garcon-process.js';
import type { IntegrationFixtureOptions } from './integration-fixture.js';

export function scheduledPromptRenameHold() {
  const entered = Promise.withResolvers<{ pid: number; source: string; target: string }>();
  const released = Promise.withResolvers<void>();
  void entered.promise.catch(() => undefined);
  void released.promise.catch(() => undefined);
  let peer: Socket | undefined;
  let releaseSent = false;
  let socketPath: string;
  const server = createServer(socket => {
    if (peer) {
      socket.destroy();
      return;
    }
    peer = socket;
    let candidate = Buffer.alloc(0);
    socket.on('data', bytes => {
      if (releaseSent) {
        if (bytes.toString() === 'A') released.resolve();
        else released.reject(new Error('Invalid schedule rename release acknowledgement'));
      } else {
        candidate = Buffer.concat([candidate, typeof bytes === 'string' ? Buffer.from(bytes) : bytes]);
        if (candidate.at(-1) === 0) {
          const [pid, source, target, extra] = candidate.subarray(0, -1).toString('utf8').split('\n');
          if (!pid || !source || !target || extra !== undefined) {
            entered.reject(new Error('Invalid schedule rename hold rendezvous'));
          } else entered.resolve({ pid: Number(pid), source, target });
        }
      }
    });
    socket.on('error', error => { entered.reject(error); released.reject(error); });
    socket.on('close', () => {
      released.reject(new Error('Schedule rename hold closed before release (controller deadline: 25s)'));
    });
  });
  const controllerEnvironment: Record<string, string> = {};
  const fixtureOptions = {
    controllerEnvironment,
    async prepareControllerWorkspace(directories) {
      const compiler = Bun.which('cc');
      if (!compiler) throw new Error('The Pi schedule rename hold requires a C compiler (cc)');
      const readelf = Bun.which('readelf');
      if (readelf) {
        const { command: [binary] } = controllerLaunch(fileURLToPath(new URL('../..', import.meta.url)));
        const inspect = Bun.spawn([readelf, '-l', binary!], { stderr: 'ignore' });
        const headers = await new Response(inspect.stdout).text();
        if (await inspect.exited === 0 && !/\bINTERP\b/.test(headers)) {
          throw new Error('The Pi schedule rename hold requires a dynamically linked Linux controller; this controller is static');
        }
      }
      const library = join(directories.root, 'schedule-rename-hold.so');
      const source = fileURLToPath(new URL('./scheduled-prompt-rename-hold.c', import.meta.url));
      const build = Bun.spawn([compiler, '-std=gnu11', '-O2', '-Wall', '-Wextra', '-Werror',
        '-shared', '-fPIC', source, '-o', library, '-ldl'], { stderr: 'pipe' });
      const diagnostic = await new Response(build.stderr).text();
      if (await build.exited !== 0) throw new Error(`Could not compile the Pi schedule rename hold: ${diagnostic}`);
      socketPath = join(directories.root, 'schedule-rename.sock');
      if (Buffer.byteLength(socketPath) >= 108) throw new Error('The Pi schedule rename hold needs a shorter fixture scratch path');
      Object.assign(controllerEnvironment, {
        LD_PRELOAD: library,
        GARCON_TEST_SCHEDULE_RENAME_TARGET: join(directories.workspace, 'scheduled-prompts.json'),
        GARCON_TEST_SCHEDULE_RENAME_SOCKET: socketPath,
      });
    },
  } satisfies IntegrationFixtureOptions;
  async function release() {
    if (!peer || releaseSent) return;
    releaseSent = true;
    peer.write('R');
    await withTimeout(released.promise, 2_000, () => 'Controller did not acknowledge release of the schedule rename hold');
  }
  return {
    fixtureOptions,
    async arm() {
      server.listen(socketPath);
      await once(server, 'listening');
    },
    pendingCandidate: () => withTimeout(entered.promise, 15_000,
      () => 'Schedule rename hold was never entered: controller preload is inactive or no scheduled-prompts.json rename reached it'),
    release,
    async close() {
      try { await release(); }
      finally {
        peer?.destroy();
        if (server.listening) await new Promise<void>((resolve, reject) =>
          server.close(error => error ? reject(error) : resolve()));
      }
    },
  };
}

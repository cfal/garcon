import { dlopen, FFIType } from 'bun:ffi';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const preloadVariable = 'GARCON_TEST_WEBSOCKET_BACKPRESSURE_PRELOAD';

async function tcpAutotuningCanAbsorbBurst(): Promise<boolean> {
  if (process.platform !== 'linux') return false;
  const maxima = await Promise.all(['tcp_rmem', 'tcp_wmem'].map(async name => {
    try {
      return Number((await readFile(`/proc/sys/net/ipv4/${name}`, 'utf8')).trim().split(/\s+/)[2]);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') return 0;
      throw error;
    }
  }));
  // Large loopback queues can absorb the 16 MiB ping burst before the paused browser forces application backpressure.
  return maxima[0]! + maxima[1]! >= 16 * 1024 * 1024;
}

export async function withWebSocketBackpressureLane(run: (env: NodeJS.ProcessEnv) => Promise<number>): Promise<number> {
  if (!await tcpAutotuningCanAbsorbBurst()) return run(process.env);
  const directory = await mkdtemp(join(tmpdir(), 'garcon-ws-backpressure-'));
  try {
    const library = join(directory, 'socket-buffers.so');
    const source = fileURLToPath(new URL('./websocket-backpressure-socket.c', import.meta.url));
    const compiler = Bun.spawn(['cc', '-std=gnu11', '-O2', '-Wall', '-Wextra', '-Werror', '-shared', '-fPIC', source, '-o', library, '-ldl'], {
      stdout: 'inherit', stderr: 'inherit',
    });
    if (await compiler.exited !== 0) throw new Error('Failed to build the WebSocket backpressure lane socket preload');
    return await run({
      ...process.env,
      [preloadVariable]: library,
      LD_PRELOAD: [library, process.env.LD_PRELOAD].filter(Boolean).join(' '),
    });
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}

export function limitNextBackpressureConnection(port: number): () => void {
  const library = process.env[preloadVariable];
  if (!library) return () => {};
  const handle = dlopen(library, {
    garcon_test_limit_next_loopback: { args: [FFIType.u16], returns: FFIType.void },
  });
  handle.symbols.garcon_test_limit_next_loopback(port);
  return () => {
    handle.symbols.garcon_test_limit_next_loopback(0);
    handle.close();
  };
}

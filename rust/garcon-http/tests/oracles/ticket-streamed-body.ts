import { mkdir, mkdtemp, readdir, rm } from 'node:fs/promises';
import { createConnection } from 'node:net';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { originalBuild, type ServerBuild } from '../../../parity/src/environment.js';

// Run from the repository root with the pinned Bun, strace, and a garcon-server binary.
const binary = process.argv[2];
if (!binary) throw new Error('Pass the path to garcon-server');

const repo = process.cwd();
const parent = join(homedir(), 'tmp');
await mkdir(parent, { recursive: true });
const limit = 64 * 1024;
const chunkSize = 16 * 1024;
const payloadLimit = 2 * 1024 * 1024;
const chunk = Buffer.concat([
  Buffer.from(`${chunkSize.toString(16)}\r\n`), Buffer.alloc(chunkSize, 'x'), Buffer.from('\r\n'),
]);

async function start(build: ServerBuild, root: string, httpBodyLimit: number) {
  const home = join(root, 'home');
  const project = join(root, 'project');
  await mkdir(home);
  await mkdir(project);
  const child = Bun.spawn({
    cmd: ['strace', '-D', '-ff', '-ttt', '-yy', '-s', '0',
      '-e', 'trace=read,readv,recvfrom,recvmsg,recvmmsg',
      '-o', join(root, 'trace'), ...build.command,
      '--port', '0', '--bind-address', '0.0.0.0', '--disable-auth',
      '--config-dir', join(root, 'config'), '--workspace-dir', join(root, 'workspace'),
      '--project-base-dir', project],
    cwd: repo,
    env: {
      HOME: home, PATH: process.env.PATH ?? '', LANG: 'C.UTF-8', TZ: 'UTC',
      GARCON_WEB_BUILD_DIR: join(repo, 'rust/parity/fixtures/web-build'),
      GARCON_RS_CONTROLLER: 'native',
      GARCON_HTTP_IDLE_TIMEOUT_SECONDS: '2',
      GARCON_MAX_REQUEST_BODY_SIZE: String(httpBodyLimit),
    },
    stdin: 'ignore', stdout: 'pipe', stderr: 'pipe',
  });
  const ready = Promise.withResolvers<number>();
  let output = '';
  const drain = async (stream: ReadableStream<Uint8Array>) => {
    for await (const text of stream.pipeThrough(new TextDecoderStream())) {
      output += text;
      const origin = /Started at (https?:\/\/[^\s]+)[\s]/.exec(output)?.[1];
      if (origin) ready.resolve(Number(new URL(origin).port));
    }
  };
  const streams = Promise.all([drain(child.stdout), drain(child.stderr)]);
  const stop = async () => {
    if (child.exitCode === null) child.kill('SIGTERM');
    const stopped = await Promise.race([child.exited.then(() => true), Bun.sleep(5000).then(() => false)]);
    if (!stopped) child.kill('SIGKILL');
    await child.exited;
    await streams;
  };
  const port = await Promise.race([
    ready.promise, child.exited.then(() => 0), Bun.sleep(20000).then(() => 0),
  ]);
  if (!port) {
    await stop();
    throw new Error(`${build.label} startup failed: ${output.replaceAll(root, '<fixture>')}`);
  }
  return { port, stop };
}

async function upload(port: number, finish: boolean) {
  const socket = createConnection({ host: '127.0.0.1', port, allowHalfOpen: true });
  const ready = Promise.withResolvers<void>();
  const done = Promise.withResolvers<void>();
  const started = Date.now();
  const peerClose: { seen?: { at: number; event: string } } = {};
  let bodyRead = 0;
  let offered = 0;
  let localPort = 0;
  let responseAt: number | undefined;
  let responseOffered: number | undefined;
  let wire = '';
  let status: number | undefined;
  socket.on('connect', () => {
    localPort = socket.localPort ?? 0;
    ready.resolve();
  });
  const close = (event: string) => {
    peerClose.seen ??= { at: Date.now(), event };
    done.resolve();
  };
  socket.on('end', () => close('peer FIN'));
  socket.on('error', (error: NodeJS.ErrnoException) => {
    if (!localPort) ready.reject(error);
    close(error.code ?? error.message);
  });
  socket.on('close', () => close('socket closed'));
  socket.on('data', (part: Buffer) => {
    wire += part.toString('utf8');
    const end = wire.indexOf('\r\n\r\n');
    if (end >= 0 && status === undefined) {
      status = Number(wire.split(' ')[1]);
      responseAt = Date.now();
      responseOffered = offered;
      bodyRead = end + 4;
    }
  });
  try {
    await ready.promise;
    socket.setNoDelay(true);
    socket.write('POST /api/v1/tickets/mutate HTTP/1.1\r\nHost: localhost\r\n' +
      'Connection: keep-alive\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n');
    let backpressure = false;
    while (!peerClose.seen && offered < payloadLimit) {
      offered += chunkSize;
      if (!socket.write(chunk)) {
        backpressure = await Promise.race([
          new Promise<boolean>((resolve) => socket.once('drain', () => resolve(false))),
          done.promise.then(() => true), Bun.sleep(1000).then(() => true),
        ]);
        if (backpressure) break;
      }
      await Bun.sleep(20);
    }
    const terminatedRequest = finish && !peerClose.seen && offered === payloadLimit && !backpressure;
    if (terminatedRequest) socket.write('0\r\n\r\n');
    await Promise.race([done.promise, Bun.sleep(6000)]);
    return {
      localPort, status: status ?? null, responseAt: responseAt ?? null,
      payloadAtResponse: responseOffered ?? null, payloadOffered: offered, bodyAfterLimit: offered - limit,
      responseMs: responseAt === undefined ? null : responseAt - started,
      typed413: wire.slice(bodyRead).includes('TICKET_REQUEST_TOO_LARGE'),
      close: peerClose.seen ? { event: peerClose.seen.event, ms: peerClose.seen.at - started } : null,
      terminatedRequest,
    };
  } finally {
    socket.destroy();
  }
}

async function tracedReads(root: string, serverPort: number, clientPort: number, responseAt: number | null) {
  const peer = `127.0.0.1:${serverPort}->127.0.0.1:${clientPort}`;
  let received = 0;
  let afterResponse = 0;
  for (const name of (await readdir(root)).filter((name) => name.startsWith('trace.'))) {
    for (const line of (await Bun.file(join(root, name)).text()).split('\n')) {
      if (!line.includes(peer)) continue;
      const size = / = (\d+)$/.exec(line)?.[1];
      if (!size) continue;
      received += Number(size);
      if (responseAt !== null && Number(line.split(' ', 1)[0]) * 1000 > responseAt) {
        afterResponse += Number(size);
      }
    }
  }
  if (!received) throw new Error(`No server-side read syscalls for ${peer}`);
  return { wireBytesRead: received, wireBytesReadAfter413: afterResponse };
}

for (const httpBodyLimit of [50 * 1024 * 1024, 1024 * 1024]) {
  for (const build of [originalBuild(), { label: 'native', command: [resolve(binary)] }]) {
    const root = await mkdtemp(join(parent, 'ticket-stream-'));
    let server: Awaited<ReturnType<typeof start>> | undefined;
    try {
      server = await start(build, root, httpBodyLimit);
      const observed = [];
      for (const finish of [true, false]) observed.push({ finish, ...await upload(server.port, finish) });
      await server.stop();
      for (const { localPort, responseAt, ...result } of observed) {
        console.log(JSON.stringify({
          build: build.label, httpBodyLimit, ticketBodyLimit: limit, ...result,
          ...await tracedReads(root, server.port, localPort, responseAt),
        }));
      }
    } finally {
      if (server) await server.stop();
      await rm(root, { recursive: true, force: true });
    }
  }
}

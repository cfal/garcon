import { once } from 'node:events';
import { createConnection } from 'node:net';

const [socketPath, mode, ...args] = process.argv.slice(2);

async function connect(tag: string) {
  const socket = createConnection(socketPath!);
  await once(socket, 'connect');
  socket.write(tag);
  socket.on('end', () => process.exit(0));
  return socket;
}

if (mode === 'member' || mode === 'detached') {
  const peer = await connect(mode === 'member' ? 'G' : 'D');
  process.on('SIGTERM', () => peer.write('T'));
  peer.on('data', bytes => peer.write(bytes));
  console.log('connected');
} else {
  if (args.join(' ') !== 'serve --hostname=127.0.0.1 --port=0') process.exit(78);
  for (const role of mode === 'ready-detached' ? ['member', 'detached'] : ['member']) {
    const member = Bun.spawn([process.execPath, import.meta.path, socketPath!, role], {
      stdin: 'ignore',
      stdout: 'pipe',
      stderr: 'inherit',
      detached: role === 'detached',
    });
    const stdout = member.stdout.getReader();
    if ((await stdout.read()).done) throw new Error(`Synthetic ${role} did not connect`);
    stdout.releaseLock();
  }
  const leader = await connect('L');
  process.on('SIGTERM', () => {
    if (mode === 'term-held') leader.write('T');
    else process.exit(8);
  });
  leader.on('data', bytes => {
    switch (bytes.toString()) {
      case 'R': console.log('opencode server listening invalid'); break;
      case 'X': process.exit(9); break;
      case 'K': process.kill(process.pid, 'SIGKILL'); break;
    }
  });
  if (mode.startsWith('ready') || mode === 'term-held') {
    console.log('opencode server listening on http://127.0.0.1:12345');
  }
}

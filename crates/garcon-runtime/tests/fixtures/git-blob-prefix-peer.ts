import { once } from 'node:events';
import { writeSync } from 'node:fs';
import { connect } from 'node:net';

const [path, mode] = process.argv.slice(2) as [string, string];
const socket = connect(path);
const connected = once(socket, 'connect');
const exited = once(socket, 'close');
socket.on('end', () => socket.end());
process.on('SIGTERM', () => {
  if (mode === 'cooperative') process.exit(143);
  socket.write('T');
});
await connected;
if (mode !== 'descendant') writeSync(1, Buffer.from([0x61, 0]));
await new Promise<void>((resolve, reject) => {
  socket.write(`${process.pid}\n`, error => error ? reject(error) : resolve());
});
if (mode === 'group' || mode === 'escaped') {
  Bun.spawn([process.execPath, import.meta.path, path, 'descendant'], {
    detached: mode === 'escaped',
    stdin: 'ignore',
    stdout: 'inherit',
    stderr: 'inherit',
  });
  process.exit(0);
}
await exited;

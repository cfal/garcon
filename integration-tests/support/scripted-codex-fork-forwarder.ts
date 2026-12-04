import { createInterface } from 'node:readline';

const [socket, binary, ...args] = process.argv.slice(2);
if (!socket || !binary) throw new Error('Expected the test socket and pinned Codex binary.');
const child = Bun.spawn([binary, ...args], { stdin: 'pipe', stdout: 'pipe', stderr: 'inherit' });
const input = createInterface({ input: process.stdin, crlfDelay: Infinity });
const output = (async () => {
  for await (const chunk of child.stdout) process.stdout.write(chunk);
})();

const forward = async () => {
  for await (const line of input) {
    const frame = JSON.parse(line) as { method?: string };
    if (frame.method !== 'thread/fork') {
      child.stdin.write(line + '\n');
      await child.stdin.flush();
      continue;
    }
    // Forwards the real fork request to the two warmed Codex readers in the test.
    const response = await fetch('http://localhost/fork', { unix: socket, method: 'POST', body: line });
    if (!response.ok) throw new Error(`Codex fork test relay failed: ${await response.text()}`);
    process.stdout.write(await response.text() + '\n');
  }
  child.stdin.end();
  return child.exited;
};

process.on('SIGTERM', () => child.kill('SIGTERM'));
try {
  process.exitCode = await Promise.race([forward(), child.exited]);
} finally {
  input.close();
  child.stdin.end();
  await output;
}

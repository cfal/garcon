import { appendFileSync } from 'node:fs';
import { basename } from 'node:path';

const [binary, ...args] = process.argv.slice(1);
const tool = basename(binary!);
const capture = process.env.ENV_CAPTURE!;
const command = args.includes('-x') ? 'query' : args.join(' ');
appendFileSync(capture, JSON.stringify({
  tool,
  command: tool === 'codex' && args[0] === 'exec' ? 'query' : command,
  credential: process.env.GARCON_CONTROLLER_URL ?? null,
  sentinel: process.env.ENV_SENTINEL,
  cli: Bun.spawnSync(['garcon-cli']).exitCode,
  git: Bun.spawnSync(['git']).exitCode,
  runtime: process.env.GARCON_RUNTIME,
  configDir: process.env.GARCON_CONFIG_DIR,
}) + '\n');

if (tool === 'amp' && args[0] === 'usage') {
  console.log('Signed in as synthetic@example.test');
} else if (tool === 'amp' && args.includes('-x')) {
  await Bun.stdin.text();
  console.log(JSON.stringify({ type: 'assistant', message: { content: [{ type: 'text', text: 'synthetic' }] } }));
} else if (tool === 'claude' && args[0] === 'auth') {
  console.log(JSON.stringify({ loggedIn: true }));
} else if (tool === 'claude' && args.includes('--version')) {
  console.log('2.1.237');
} else if (tool === 'cursor-agent' && args[0] === 'status') {
  console.log(JSON.stringify({ authenticated: true }));
} else if (tool === 'codex' && args[0] === 'login' && args[1] === 'status') {
  console.log('Logged in using ChatGPT');
} else if (tool === 'codex' && args[0] === 'exec') {
  await Bun.stdin.text();
  console.log('synthetic');
} else if (tool === 'codex' && args.includes('--device-auth')) {
  console.log('https://login.example.test/activate\n  AAAA-BBBB\n');
  setInterval(() => {}, 1_000);
} else if (tool === 'gh' && args[0] === 'auth') {
  console.log(JSON.stringify({ hosts: { 'github.com': [{ active: true, state: 'success', login: 'synthetic' }] } }));
} else {
  process.exitCode = 2;
}

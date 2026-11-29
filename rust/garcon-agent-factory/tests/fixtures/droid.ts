#!/usr/bin/env bun
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

const args = Bun.argv.slice(2);
const option = (name: string) => args.includes(name) ? args[args.indexOf(name) + 1] : undefined;
if (args[0] === 'exec' && args[1] === '--help') {
  process.stdout.write([
    'Available Models:',
    '  claude-opus-4-6              Claude Opus 4.6 (default)',
    '',
    'Custom Models:',
    '  custom:Symbolic-0            Symbolic',
    '',
    'Model details:',
    '  - Claude Opus 4.6: supports reasoning: Yes; supported: [off, low, medium, high]; default: high',
  ].join('\n'));
  process.exit(0);
}
const cwd = option('--cwd');
if (cwd) {
  await writeFile(join(cwd, 'droid-invocation.json'), JSON.stringify({
    args,
    env: {
      FACTORY_AIRGAP_ENABLED: Bun.env.FACTORY_AIRGAP_ENABLED,
      FACTORY_DROID_AUTO_UPDATE_ENABLED: Bun.env.FACTORY_DROID_AUTO_UPDATE_ENABLED,
      FACTORYD_DISABLE_AUTO_UPDATE: Bun.env.FACTORYD_DISABLE_AUTO_UPDATE,
      DROID_DISABLE_AUTO_UPDATE: Bun.env.DROID_DISABLE_AUTO_UPDATE,
    },
  }));
}
const prompt = await Bun.stdin.text();
if (prompt === 'exit before init') process.exit(7);
if (option('--output-format') === 'json') {
  if (prompt === 'invalid reply') process.stdout.write('Synthetic invalid reply');
  else process.stdout.write(JSON.stringify({ result: `hidden</think>${prompt}` }));
  process.exit(0);
}

const id = option('--session-id') ?? (prompt === 'missing native file' ? 'missing' : 'synthetic');
const timestamp = '2000-01-01T00:00:00.000Z';
const output = `Reply: ${prompt}`;
if (id !== 'missing') {
  const directory = join(cwd!, '.factory', 'sessions');
  await mkdir(directory, { recursive: true });
  const frame = { type: 'message', timestamp, message: { role: 'assistant', content: [{ type: 'text', text: output }] } };
  await writeFile(join(directory, `${id}.jsonl`), JSON.stringify(frame) + '\n');
}
const send = (frame: object) => process.stdout.write(JSON.stringify(frame) + '\n');
if (id === 'missing') {
  process.once('SIGTERM', async () => {
    await writeFile(join(cwd!, 'unverified-child-terminated'), '');
    process.exit(0);
  });
}
send({ type: 'system', subtype: 'init', session_id: id });
if (prompt === 'hold' || id === 'missing') await Bun.sleep(30_000);
if (prompt === 'first') {
  // Ends its turn and then trails output while its replacement may already run.
  send({ type: 'completion' });
  await Bun.sleep(500);
  send({ type: 'message', role: 'assistant', text: 'rejected stale output', timestamp });
} else if (prompt === 'second') {
  send({ type: 'message', role: 'assistant', text: 'accepted current output', timestamp });
  send({ type: 'completion' });
} else if (prompt === 'factory resume') {
  send({ type: 'message', role: 'assistant', text: 'hidden reasoning</think>factory reply', timestamp });
  send({ type: 'completion', finalText: 'hidden reasoning</think>Final A.\n\nFinal B.' });
} else {
  send({ type: 'tool_call', toolName: 'LS', id: 'tool', parameters: { path: '.' } });
  send({ type: 'tool_result', id: 'tool', value: { files: ['fixture'] }, isError: false });
  send({ type: 'message', role: 'assistant', text: output, timestamp });
  send({ type: 'completion', finalText: `hidden</think> ${output}` });
}

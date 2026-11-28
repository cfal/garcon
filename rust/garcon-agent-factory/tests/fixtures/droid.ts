#!/usr/bin/env bun
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

const args = Bun.argv.slice(2);
const option = (name: string) => args.includes(name) ? args[args.indexOf(name) + 1] : undefined;
const prompt = await Bun.stdin.text();
if (prompt === 'exit before init') process.exit(7);
if (option('--output-format') === 'json') {
  if (prompt === 'invalid reply') process.stdout.write('Synthetic invalid reply');
  else process.stdout.write(JSON.stringify({ result: `hidden</think>${prompt}` }));
  process.exit(0);
}

const id = option('--session-id') ?? (prompt === 'missing native file' ? 'missing' : 'synthetic');
const cwd = option('--cwd');
const timestamp = '2000-01-01T00:00:00.000Z';
const output = `Reply: ${prompt}`;
if (id !== 'missing') {
  const directory = join(cwd!, '.factory', 'sessions');
  await mkdir(directory, { recursive: true });
  const frame = { type: 'message', timestamp, message: { role: 'assistant', content: [{ type: 'text', text: output }] } };
  await writeFile(join(directory, `${id}.jsonl`), JSON.stringify(frame) + '\n');
}
const send = (frame: object) => process.stdout.write(JSON.stringify(frame) + '\n');
send({ type: 'system', subtype: 'init', session_id: id });
if (prompt === 'hold') await new Promise(resolve => setTimeout(resolve, 30_000));
send({ type: 'tool_call', toolName: 'LS', id: 'tool', parameters: { path: '.' } });
send({ type: 'tool_result', id: 'tool', value: { files: ['fixture'] }, isError: false });
send({ type: 'message', role: 'assistant', text: output, timestamp });
send({ type: 'completion', finalText: `hidden</think> ${output}` });

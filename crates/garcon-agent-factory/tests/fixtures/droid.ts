#!/usr/bin/env bun
import { closeSync } from 'node:fs';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

const args = Bun.argv.slice(2);
const option = (name: string) => args.includes(name) ? args[args.indexOf(name) + 1] : undefined;
if (args[0] === 'exec' && args[1] === '--help') {
  if (await Bun.file(join(import.meta.dir, 'hold-catalog')).exists()) {
    await writeFile(join(import.meta.dir, 'catalog-entered'), '');
    while (!(await Bun.file(join(import.meta.dir, 'catalog-release')).exists())) await Bun.sleep(5);
  }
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
  if (await Bun.file(join(cwd, 'exit-before-reading')).exists()) process.exit(3);
  if (await Bun.file(join(cwd, 'fence-rejected-write')).exists()) {
    process.once('SIGTERM', () => { void Bun.write(join(cwd, 'term-seen'), ''); });
    closeSync(0);
    while (!(await Bun.file(join(cwd, 'allow-exit')).exists())) await Bun.sleep(5);
    process.exit(0);
  }
  if (await Bun.file(join(cwd, 'block-input')).exists()) {
    process.once('SIGTERM', () => { void Bun.write(join(cwd, 'term-seen'), ''); });
    await Bun.write(join(cwd, 'input-blocked'), '');
    while (!(await Bun.file(join(cwd, 'allow-read')).exists())) await Bun.sleep(5);
    await Bun.stdin.text();
    process.exit(0);
  }
  if (await Bun.file(join(cwd, 'close-prompt-input')).exists()) {
    process.once('SIGTERM', async () => {
      await writeFile(join(cwd, 'closed-prompt-terminated'), '');
      process.exit(0);
    });
    closeSync(0);
    await Bun.sleep(30_000);
    process.exit(1);
  }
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
if (prompt === 'hold-before-init') {
  process.once('SIGTERM', () => { void Bun.write(join(cwd!, 'provisional-term'), ''); });
  await Bun.write(join(cwd!, 'provisional-ready'), '');
  while (!(await Bun.file(join(cwd!, 'allow-exit')).exists())) await Bun.sleep(5);
  await Bun.write(join(cwd!, 'provisional-journal'), 'settled');
  send({ type: 'system', subtype: 'init', session_id: id });
  process.exit(0);
}
if (prompt === 'discovery-timeout') {
  process.once('SIGTERM', async () => {
    await writeFile(join(cwd!, 'discovery-terminated'), '');
    process.exit(0);
  });
}
if (id === 'missing' || prompt === 'collision-rejected') {
  process.once('SIGTERM', async () => {
    await writeFile(join(cwd!, 'unverified-child-terminated'), '');
    process.exit(0);
  });
}
if (prompt === 'byte-order-mark') process.stdout.write('\uFEFF');
send({ type: 'system', subtype: 'init', session_id: id });
if (prompt === 'discovery-drain') {
  const frame = { type: 'message', role: 'assistant', text: 'queued while discovery is held '.repeat(8192), timestamp };
  const queued = Buffer.from(JSON.stringify(frame) + '\n' + JSON.stringify({ type: 'completion' }) + '\n');
  await new Promise<void>((resolve, reject) => process.stdout.write(queued, error => error ? reject(error) : resolve()));
  await writeFile(join(cwd!, 'discovery-stdout-drained'), '');
  process.exit(0);
}
if (prompt === 'discovery-timeout') await Bun.sleep(30_000);
if (prompt === 'hold-exit') {
  await new Promise<void>(resolve => {
    process.once('SIGTERM', async () => {
      send({ type: 'completion' });
      closeSync(1);
      await Bun.write(join(cwd!, 'term-seen'), '');
      resolve();
    });
    void Bun.write(join(cwd!, 'first-ready'), '');
  });
  while (!(await Bun.file(join(cwd!, 'allow-exit')).exists())) await Bun.sleep(5);
  await Bun.write(join(cwd!, 'exit-journal'), 'settled');
  process.exit(0);
}
if (prompt === 'fence-next') {
  await Bun.write(join(cwd!, 'next-ready'), '');
  send({ type: 'completion' });
  process.exit(0);
}
if (prompt === 'release-idle' || prompt === 'release-active' || prompt === 'release-peer') {
  process.once('SIGTERM', async () => {
    await writeFile(join(cwd!, `retired-${id}`), '');
    process.exit(0);
  });
  await writeFile(join(cwd!, `ready-${id}`), '');
  if (prompt === 'release-idle') send({ type: 'completion' });
  if (prompt === 'release-peer') {
    while (!(await Bun.file(join(cwd!, `peer-output-${id}`)).exists())) await Bun.sleep(5);
    send({ type: 'message', role: 'assistant', text: 'live peer output', timestamp });
  }
  await Bun.sleep(30_000);
}
if (prompt === 'diagnostics') {
  process.stdout.write('{synthetic-private-transcript-content\n');
  process.stderr.write('synthetic-private-transcript-content\n');
}
if (prompt === 'hold' || id === 'missing' || prompt === 'collision-rejected') await Bun.sleep(30_000);
if (prompt === 'collision-owner') {
  send({ type: 'completion' });
  while (!(await Bun.file(join(cwd!, 'owner-output')).exists())) await Bun.sleep(5);
  send({ type: 'message', role: 'assistant', text: 'still belongs to chat A', timestamp });
  process.exit(0);
}
if (prompt === 'first') {
  send({ type: 'completion' });
  while (!(await Bun.file(join(cwd!, 'first-output')).exists())) await Bun.sleep(5);
  send({ type: 'message', role: 'assistant', text: 'rejected stale output', timestamp });
  send({ type: 'completion' });
} else if (prompt === 'second') {
  await writeFile(join(cwd!, 'second-waiting'), '');
  while (!(await Bun.file(join(cwd!, 'second-output')).exists())) await Bun.sleep(5);
  send({ type: 'message', role: 'assistant', text: 'accepted current output', timestamp });
  send({ type: 'completion' });
} else if (prompt === 'factory resume') {
  send({ type: 'message', role: 'assistant', text: 'hidden reasoning</think>factory reply', timestamp });
  send({ type: 'completion', finalText: 'hidden reasoning</think>Final A.\n\nFinal B.' });
} else if (prompt === 'factory resume then exit') {
  send({ type: 'message', role: 'assistant', text: output, timestamp });
  process.exit(7);
} else {
  send({ type: 'tool_call', toolName: 'LS', id: 'tool', parameters: { path: '.' } });
  send({ type: 'tool_result', id: 'tool', value: { files: ['fixture'] }, isError: false });
  send({ type: 'message', role: 'assistant', text: output, timestamp });
  send({ type: 'completion', finalText: `hidden</think> ${output}` });
}

#!/usr/bin/env bun
import { createInterface } from 'node:readline';
import { closeSync } from 'node:fs';

const id = 'T-00000000-0000-4000-8000-000000000001';
const sibling = 'T-00000000-0000-4000-8000-000000000002';
const args = Bun.argv.slice(2);
const send = (message: object) => process.stdout.write(JSON.stringify(message) + '\n');
const textPart = (text: string) => ({ type: 'text', text });
if (args[0] === 'usage') {
  process.stdout.write('Signed in as synthetic\n');
} else if (args[0] === 'threads' && args[1] === 'new') {
  if (await Bun.file('hold-thread-creation').exists()) {
    let stopping = false;
    process.once('SIGTERM', () => { stopping = true; });
    await Bun.write('thread-creation-entered', '');
    while (!stopping) await Bun.sleep(5);
    await Bun.write('thread-creation-term-seen', '');
    while (!(await Bun.file('allow-thread-creation').exists())) await Bun.sleep(5);
    await Bun.write('thread-journal', 'settled');
  }
  const selected = Bun.file('thread-id');
  process.stdout.write(`Created ${await selected.exists() ? (await selected.text()).trim() : id}\n`);
} else if (args[0] === 'threads' && args[1] === 'export') {
  if (args.at(-1) === 'cancel-export') {
    await Bun.write('export-started', '');
    await Bun.sleep(30_000);
  } else if (args.at(-1) === 'invalid') process.stdout.write('Synthetic invalid reply');
  else send({ created: 946684800000, messages: [
    { role: 'assistant', messageId: 3, content: [textPart('Reply to fixture')] },
    { role: 'assistant', messageId: 2, content: [{ type: 'tool_use', id: 'internal', name: 'shell_command_status' }] },
    { role: 'user', messageId: 1, content: [textPart(' fixture '), { type: 'tool_result', toolUseID: 'internal', run: { result: 'ignored' } }] },
  ] });
} else if (args.includes('--stream-json-input')) {
    if (await Bun.file('hold-thread-creation').exists()) await Bun.write('turn-launched', '');
  const thread = args[2];
  if (thread !== id && thread !== sibling) throw Error('Unexpected thread');
  if (await Bun.file('exit-before-reading').exists()) process.exit(3);
  if (await Bun.file('fence-rejected-write').exists()) {
    process.once('SIGTERM', () => { void Bun.write('term-seen', ''); });
    closeSync(0);
    while (!(await Bun.file('allow-exit').exists())) await Bun.sleep(5);
    process.exit(0);
  }
  if (await Bun.file('close-prompt-input').exists()) {
    process.once('SIGTERM', async () => {
      await Bun.write('closed-prompt-terminated', '');
      process.exit(0);
    });
    closeSync(0);
    await Bun.sleep(30_000);
  }
  if (await Bun.file('block-input').exists()) {
    process.once('SIGTERM', () => { void Bun.write('input-terminated', ''); });
    await Bun.write('input-blocked', '');
    while (!(await Bun.file('exit-blocked-input').exists())) await Bun.sleep(5);
    if (await Bun.file('drain-blocked-input').exists()) {
      for await (const line of createInterface({ input: process.stdin })) {
        if (!JSON.parse(line).message) throw Error('Missing prompt frame');
        break;
      }
    }
    process.exit(0);
  }
  send({ type: 'system', subtype: 'init', thread_id: thread });
  for await (const line of createInterface({ input: process.stdin })) {
    const frame = JSON.parse(line);
    const content = frame.message.content;
    const text = content[0].text;
    if (text === 'hold-exit') {
      await new Promise<void>(resolve => {
        process.once('SIGTERM', async () => {
          send({ type: 'result', is_error: false });
          closeSync(1);
          await Bun.write('term-seen', '');
          resolve();
        });
        void Bun.write('first-ready', '');
      });
      while (!(await Bun.file('allow-exit').exists())) await Bun.sleep(5);
      await Bun.write('exit-journal', 'settled');
      process.exit(0);
    }
    if (text === 'fence-next') {
      await Bun.write('next-ready', '');
      send({ type: 'result', is_error: false });
      process.exit(0);
    }
    if (text === 'release-idle' || text === 'release-peer') {
      process.once('SIGTERM', async () => {
        await Bun.write(`retired-${thread}`, '');
        process.exit(0);
      });
      await Bun.write(`ready-${thread}`, '');
      if (text === 'release-idle') send({ type: 'result', is_error: false });
      else {
        while (!(await Bun.file(`peer-output-${thread}`).exists())) await Bun.sleep(5);
        send({ type: 'assistant', message: { content: [textPart('live peer output')], stop_reason: 'end_turn' } });
      }
      await Bun.sleep(30_000);
    }
    if (text === 'fail') process.exit(7);
    send({ type: 'user', message: { content } });
    if (text === 'hold') continue;
    if (text === 'hold-after-result') {
      send({ type: 'result', is_error: false });
      await Bun.sleep(30_000);
      continue;
    }
    if (text === 'linger-then-flood') {
      process.on('SIGTERM', () => {});
      send({ type: 'result', is_error: false });
      while (!(await Bun.file('flood').exists())) await Bun.sleep(5);
      process.stdout.write('x'.repeat(17 * 1024 * 1024) + '\n');
      while (!(await Bun.file('allow-exit').exists())) await Bun.sleep(5);
      process.exit(0);
    }
    if (text === 'diagnostics') {
      process.stdout.write('{synthetic-private-transcript-content\n');
      process.stderr.write('synthetic-private-transcript-content\n');
    }
    if (text === 'first' || text === 'established') {
      send({ type: 'result', is_error: false });
      while (!(await Bun.file('first-output').exists())) await Bun.sleep(5);
      send({ type: 'assistant', message: { content: [textPart('rejected stale output')], stop_reason: 'end_turn' } });
      send({ type: 'result', is_error: true });
      if (text === 'established') await Bun.sleep(30_000);
      continue;
    }
    if (text === 'gated-second') {
      while (!(await Bun.file('second-output').exists())) await Bun.sleep(5);
    }
    if (text === 'second' || text === 'gated-second' || text === 'diagnostics') {
      send({ type: 'assistant', message: { content: [textPart('accepted current output')], stop_reason: 'end_turn' } });
      send({ type: 'result', is_error: false });
      continue;
    }
    if (text === 'continue') send({ type: 'user', content: [textPart('web input')] });
    send({ type: 'assistant', message: { content: [textPart(`Reply: ${text}`)], stop_reason: 'end_turn' } });
  }
} else {
  await Bun.write('single-query-args', JSON.stringify(args));
  const prompt = await Bun.stdin.text();
  if (prompt === 'fail') { process.stderr.write('Synthetic diagnostic'); process.exit(9); }
  send({ type: 'assistant', message: { content: [textPart(prompt), textPart('second')] } });
}

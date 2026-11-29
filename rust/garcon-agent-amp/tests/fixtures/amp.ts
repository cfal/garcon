#!/usr/bin/env bun
import { createInterface } from 'node:readline';

const id = 'T-00000000-0000-4000-8000-000000000001';
const args = Bun.argv.slice(2);
const send = (message: object) => process.stdout.write(JSON.stringify(message) + '\n');
const textPart = (text: string) => ({ type: 'text', text });
if (args[0] === 'usage') {
  process.stdout.write('Signed in as synthetic\n');
} else if (args[0] === 'threads' && args[1] === 'new') {
  process.stdout.write(`Created ${id}\n`);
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
  if (args[2] !== id) throw Error('Unexpected thread');
  send({ type: 'system', subtype: 'init', thread_id: id });
  for await (const line of createInterface({ input: process.stdin })) {
    const frame = JSON.parse(line);
    const content = frame.message.content;
    const text = content[0].text;
    if (text === 'fail') process.exit(7);
    send({ type: 'user', message: { content } });
    if (text === 'hold') continue;
    if (text === 'continue') send({ type: 'user', content: [textPart('web input')] });
    send({ type: 'assistant', message: { content: [textPart(`Reply: ${text}`)], stop_reason: 'end_turn' } });
  }
} else {
  const prompt = await Bun.stdin.text();
  if (prompt === 'fail') { process.stderr.write('Synthetic diagnostic'); process.exit(9); }
  send({ type: 'assistant', message: { content: [textPart(prompt), textPart('second')] } });
}

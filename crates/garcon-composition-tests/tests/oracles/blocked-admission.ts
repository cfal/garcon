#!/usr/bin/env bun
import { createInterface } from 'node:readline';

const args = Bun.argv.slice(2);
if (args[0] === 'threads' && args[1] === 'new') {
  process.stdout.write('T-00000000-0000-4000-8000-000000000001\n');
} else {
  process.once('SIGTERM', () => { void Bun.write('input-terminated', ''); });
  await Bun.write('input-blocked', '');
  while (!(await Bun.file('read-input').exists())) await Bun.sleep(5);
  if (args.includes('--stream-json-input')) {
    for await (const line of createInterface({ input: process.stdin })) {
      if (!JSON.parse(line).message) throw new Error('Expected an Amp prompt');
      break;
    }
  } else {
    await Bun.stdin.text();
  }
  process.exit(0);
}

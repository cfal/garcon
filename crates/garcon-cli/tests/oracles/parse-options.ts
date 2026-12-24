import { parseArgs } from 'node:util';

export function parseOptions(args: string[]) {
  return parseArgs({ args, allowPositionals: true, strict: true, tokens: true, options: {
    cwd: { type: 'string' }, label: { type: 'string', multiple: true }, json: { type: 'boolean' },
    'before-context': { type: 'string', short: 'B' }, 'after-context': { type: 'string', short: 'A' },
  } });
}

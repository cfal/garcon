import { expect, test } from 'bun:test';
import { join } from 'node:path';
import { readCaseBytes } from '../../scripts/read-case-corpus.js';
import { parseGarconCommandRejection } from '../garcon-command-rejection.js';
import { parseGarconTicketResult } from '../garcon-ticket-result.js';

function expandMarkup(value) {
  if (typeof value === 'string') return value;
  if (value.$ !== 'repeat') throw new Error('Unknown markup fixture encoding');
  return value.value.map((part) => typeof part === 'string' ? part : part[0].repeat(part[1])).join('');
}

for (const [corpus, parse, ids] of [
  ['garcon-ticket-result', parseGarconTicketResult, ['parseGarconTicketResult#199', 'parseGarconTicketResult#200']],
  ['garcon-command-rejection', parseGarconCommandRejection, ['parseGarconCommandRejection#485', 'parseGarconCommandRejection#486']],
]) {
  const directory = join(import.meta.dir, '../../crates/garcon-contract/tests/cases/common', corpus);
  const cases = readCaseBytes(directory).toString('utf8').trimEnd().split('\n').map((line) => JSON.parse(line));
  for (const id of ids) {
    test(`matches Rust markup fixture ${id}`, () => {
      const { args: [markup], result } = cases.find((entry) => entry.id === id);
      expect(parse(expandMarkup(markup))).toEqual(result);
    });
  }
}

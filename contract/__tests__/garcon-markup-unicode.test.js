import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { parseGarconCommandRejection } from '../garcon-command-rejection.js';
import { parseGarconTicketCommand } from '../garcon-ticket-command.js';
import { parseGarconTicketResult } from '../garcon-ticket-result.js';

for (const [corpus, parse, ids] of [
  ['garcon-ticket-command', parseGarconTicketCommand, ['parseGarconTicketCommand#142', 'parseGarconTicketCommand#143']],
  ['garcon-ticket-result', parseGarconTicketResult, ['parseGarconTicketResult#199', 'parseGarconTicketResult#200']],
  ['garcon-command-rejection', parseGarconCommandRejection, ['parseGarconCommandRejection#485', 'parseGarconCommandRejection#486']],
]) {
  const url = new URL(`../../crates/garcon-contract/tests/cases/common/${corpus}/cases.jsonl`, import.meta.url);
  const cases = readFileSync(url, 'utf8').trimEnd().split('\n').map((line) => JSON.parse(line));
  for (const id of ids) {
    test(`matches Rust markup fixture ${id}`, () => {
      const { args: [markup], result } = cases.find((entry) => entry.id === id);
      expect(parse(markup)).toEqual(result);
    });
  }
}

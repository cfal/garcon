import { expect, test } from 'bun:test';
import { createHash } from 'node:crypto';
import { relative, resolve } from 'node:path';
import { parseKnownDifferences } from '../known-differences.js';
import type { Json } from '../wildcard.js';

const parity = resolve(import.meta.dir, '../..');
const crates = resolve(parity, '../crates');

function digest(text: string): string {
  return createHash('sha256').update(text).digest('hex').slice(0, 16);
}

test('the lift inventory has exactly one row for each recorded exception', async () => {
  const inventory = await Bun.file(resolve(parity, 'known-differences.md')).text();
  const expected: string[] = [];
  for await (const path of new Bun.Glob('**/known-differences.jsonl').scan({ cwd: crates })) {
    const entries = (await Bun.file(resolve(crates, path)).text()).split(/\r?\n/);
    for (const [index, line] of entries.entries()) {
      if (!line.trim()) continue;
      expected.push(`${relative(parity, resolve(crates, path))}#L${index + 1} ${digest(line.trim())}`);
    }
  }
  const scenarios = await Bun.file(resolve(parity, 'known-differences.json')).json() as unknown[];
  for (const [index, entry] of scenarios.entries()) {
    expected.push(`known-differences.json#L${index + 2} ${digest(JSON.stringify(entry))}`);
  }

  const actual = inventory.split('\n').flatMap((line) => {
    if (!line.startsWith('|')) return [];
    const match = /\]\(((?:\.\.\/[^)]+\.jsonl|known-differences\.json)#L\d+)\) <!-- ([\da-f]{16}) -->/.exec(line);
    return match ? [`${match[1]} ${match[2]}`] : [];
  });
  expect(actual.sort()).toEqual(expected.sort());
});

test('only the two HEAD listener limit cases retain a length approval', async () => {
  const scenarios = parseKnownDifferences(await Bun.file(resolve(parity, 'known-differences.json')).json() as Json);
  const refusals = scenarios.filter((entry) => entry.scope === 'scenario' && entry.name === 'runtime'
    && entry.case.includes('-over-listener-limit') && entry.path === '$.headers["content-length"]');
  expect(refusals.map(({ case: name, result, buildLabels }) => [name, result, buildLabels])).toEqual([
    ['request-target-over-listener-limit~head', '0', ['native']],
    ['header-over-listener-limit~head', '0', ['native']],
  ]);
});

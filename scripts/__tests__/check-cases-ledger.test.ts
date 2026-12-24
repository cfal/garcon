import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { expect, test } from 'bun:test';
import { compareLedger, readLedger, trackedCorpora } from '../check-cases-ledger.js';

const root = '/work/garcon';

test('a complete ledger matches the tracked corpora and ignores temporary corpora', () => {
  expect(compareLedger(root, [
    `${root}/crates/garcon-http/tests/cases/app-title`,
    `${root}/crates/garcon-base/tests/cases/errors`,
    '/tmp/.tmpAbc123/synthetic',
  ], ['crates/garcon-base/tests/cases/errors', 'crates/garcon-http/tests/cases/app-title'])).toEqual({ missing: [], untracked: [] });
});

test('reports a tracked corpus that never replayed and a replayed corpus git does not track', () => {
  expect(compareLedger(root, [
    `${root}/crates/garcon-http/tests/cases/app-title`,
    `${root}/crates/garcon-http/tests/cases/stray`,
  ], ['crates/garcon-base/tests/cases/errors', 'crates/garcon-http/tests/cases/app-title'])).toEqual({
    missing: ['crates/garcon-base/tests/cases/errors'],
    untracked: ['crates/garcon-http/tests/cases/stray'],
  });
});

test('an empty ledger misses every tracked corpus', () => {
  expect(compareLedger(root, [], ['crates/a/tests/cases/x']).missing).toEqual(['crates/a/tests/cases/x']);
});

test('reads only ledger entries, without their trailing newline', () => {
  const directory = mkdtempSync(join(tmpdir(), 'cases-ledger-'));
  try {
    writeFileSync(join(directory, '0123456789abcdef.corpus'), `${root}/crates/a/tests/cases/x\n`);
    writeFileSync(join(directory, '.tmpPartial'), 'an unfinished entry');
    expect(readLedger(directory)).toEqual([`${root}/crates/a/tests/cases/x`]);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test('a missing ledger directory fails instead of passing empty', () => {
  expect(() => readLedger(join(tmpdir(), 'cases-ledger-that-does-not-exist'))).toThrow();
});

test('lists the tracked corpus directories of this checkout', () => {
  const corpora = trackedCorpora(join(import.meta.dir, '..', '..'));
  expect(corpora.length).toBeGreaterThan(400);
  expect(corpora.every(directory => /^crates\/[^/]+\/tests\/cases\/.+[^/]$/.test(directory))).toBe(true);
});

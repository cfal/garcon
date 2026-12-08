// Fails unless every tracked case corpus replayed. `garcon-cases` writes one
// entry per replayed corpus into the directory GARCON_CASES_LEDGER names; after
// `cargo test`, that ledger must name exactly the tracked corpus directories.

import { readdirSync, readFileSync, realpathSync } from 'node:fs';
import { isAbsolute, join, relative, resolve, sep } from 'node:path';

const ENTRY_SUFFIX = '.corpus';

export interface LedgerComparison {
  missing: string[];
  untracked: string[];
}

// Compares replayed corpus directories, as canonical absolute paths, with the
// tracked corpus directories relative to `root`. Corpora that tests write to
// temporary directories outside the checkout are not tracked and are ignored.
export function compareLedger(root: string, replayed: Iterable<string>, tracked: Iterable<string>): LedgerComparison {
  const inside = new Set<string>();
  for (const path of replayed) {
    const local = relative(root, path);
    if (local === '' || local.startsWith('..') || isAbsolute(local)) continue;
    inside.add(local.split(sep).join('/'));
  }
  const expected = new Set(tracked);
  return {
    missing: [...expected].filter(directory => !inside.has(directory)).sort(),
    untracked: [...inside].filter(directory => !expected.has(directory)).sort(),
  };
}

export function readLedger(directory: string): string[] {
  return readdirSync(directory)
    .filter(name => name.endsWith(ENTRY_SUFFIX))
    .map(name => readFileSync(join(directory, name), 'utf8').replace(/\n$/, ''));
}

export function trackedCorpora(root: string): string[] {
  const listed = Bun.spawnSync(['git', 'ls-files', '-z', '--', 'crates/**/cases.jsonl'], { cwd: root });
  if (listed.exitCode !== 0) throw new Error(`git ls-files failed: ${listed.stderr.toString()}`);
  return listed.stdout.toString().split('\0').filter(Boolean).map(file => file.slice(0, file.lastIndexOf('/')));
}

if (import.meta.main) {
  const args = Bun.argv.slice(2);
  if (args.length !== 1) {
    console.error('usage: bun scripts/check-cases-ledger.ts LEDGER_DIRECTORY');
    process.exit(2);
  }
  const root = realpathSync(resolve(import.meta.dir, '..'));
  const tracked = trackedCorpora(root);
  if (tracked.length === 0) throw new Error('No tracked case corpora under crates/');
  const replayed = readLedger(args[0]!);
  const { missing, untracked } = compareLedger(root, replayed, tracked);
  for (const directory of missing) console.error(`not replayed: ${directory}`);
  for (const directory of untracked) console.error(`replayed but not tracked: ${directory}`);
  if (missing.length > 0 || untracked.length > 0) {
    console.error(`${missing.length} of ${tracked.length} tracked case corpora did not replay; ${untracked.length} untracked corpora replayed`);
    process.exit(1);
  }
  console.log(`All ${tracked.length} tracked case corpora replayed (${replayed.length} ledger entries)`);
}

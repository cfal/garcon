import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { isDeepStrictEqual } from 'node:util';
import { canonicalPath } from './layout-paths.ts';

// Paths in the configuration are compared as they were before the layout move.
function canonicalStrings(value: unknown): unknown {
  if (typeof value === 'string') return canonicalPath(value);
  if (Array.isArray(value)) return value.map(canonicalStrings);
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value).map(([key, entry]) => [key, canonicalStrings(entry)]));
  }
  return value;
}

export function testConfigurationProblems(before: Record<string, unknown>, after: Record<string, unknown>): string[] {
  const { exclude: _before, ...previous } = before;
  const { exclude: _after, ...current } = after;
  return isDeepStrictEqual(canonicalStrings(previous), canonicalStrings(current))
    ? [] : ['Test typecheck configuration changed outside the shrink-only exclusion list'];
}

export function testDebtProblems(before: readonly string[] | null, after: readonly string[], addedFiles: readonly string[]): string[] {
  const problems: string[] = [];
  const previous = before?.map(canonicalPath);
  for (const file of after) {
    const path = canonicalPath(file);
    if (!/^(?:server|server-agents|cli)\/.*\/__tests__\/.*\.ts$/.test(path)
      && !/^cli\/__tests__\/.*\.ts$/.test(path)) problems.push(`Not an explicit test path: ${file}`);
    if (/[*?\[\]]/.test(file)) problems.push(`Wildcard test exclusion: ${file}`);
    if (previous && !previous.includes(path)) problems.push(`Test exclusion grew: ${file}`);
  }
  if (new Set(after.map(canonicalPath)).size !== after.length) problems.push('Duplicate test exclusions');
  for (const file of addedFiles) {
    if (/^(?:server|server-agents|cli)\/.*\.test\.[cm]?jsx?$/.test(canonicalPath(file))) {
      problems.push(`New backend tests must use TypeScript: ${file}`);
    }
  }
  return problems;
}

if (import.meta.main) {
  const file = 'tsconfig.tests.json';
  const current = JSON.parse(readFileSync(file, 'utf8')) as { exclude: string[] };
  const git = (...args: string[]) => execFileSync('git', args, { encoding: 'utf8' }).trim();
  const base = process.argv[2];
  const head = process.argv[3] ?? 'HEAD';
  let before: string[] | null = null;
  let previous: Record<string, unknown> | null = null;
  let added: string[] = [];
  if (base) {
    const commonBase = git('merge-base', base, head);
    if (git('ls-tree', '--name-only', commonBase, '--', file)) {
      previous = JSON.parse(git('show', `${commonBase}:${file}`));
      before = previous!.exclude as string[];
    }
    // A file is added when its path, in either layout, is new since the base. Moving a
    // legacy test elsewhere requires the typing cleanup a new test needs; the layout
    // move itself does not.
    const existing = new Set(git('ls-tree', '-r', '--name-only', commonBase).split('\n').map(canonicalPath));
    added = git('ls-tree', '-r', '--name-only', head).split('\n')
      .filter(path => path && !existing.has(canonicalPath(path)));
  }
  const problems = testDebtProblems(before, current.exclude, added);
  if (previous) problems.push(...testConfigurationProblems(previous, current));
  for (const path of current.exclude) if (!existsSync(path)) problems.push(`Missing excluded test: ${path}`);
  if (problems.length) throw new Error(problems.join('\n'));
  console.log(`Test exclusions checked: ${current.exclude.length}${base ? ' (shrink-only)' : ''}.`);
}

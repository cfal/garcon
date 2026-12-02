import { execFileSync } from 'node:child_process';
import { existsSync, lstatSync, readFileSync } from 'node:fs';
import { isDeepStrictEqual } from 'node:util';
import { canonicalPath, layoutConflicts, layoutPaths, layoutRoot, layoutRootPaths } from './layout-paths.ts';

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

/**
 * Head files new since the base. A file at a path the base lacks is a layout move,
 * not an addition, only when the base had it at another layout path that the
 * head no longer has.
 */
export function addedFiles(baseFiles: readonly string[], headFiles: readonly string[]): string[] {
  const base = new Set(baseFiles);
  const identities = new Set(baseFiles.map(canonicalPath));
  const head = new Set(headFiles);
  return headFiles.filter((path) => {
    if (base.has(path)) return false;
    const identity = canonicalPath(path);
    return !identities.has(identity) || layoutPaths(identity).some(other => other !== path && head.has(other));
  });
}

/** Configuration paths whose moved tree is absent in the layout they name, so that tree would go unchecked. */
export function absentLayoutRoots(config: Record<string, unknown>, exists: (path: string) => boolean): string[] {
  const options = config.compilerOptions as { typeRoots?: unknown } | undefined;
  const paths = [config.extends, ...(Array.isArray(config.include) ? config.include : []),
    ...(Array.isArray(options?.typeRoots) ? options.typeRoots : [])];
  return paths.filter((path): path is string => typeof path === 'string')
    .filter(path => { const root = layoutRoot(path); return root !== undefined && !exists(root); });
}

/** Whether every prefix of a path is a directory on disk rather than a symlink to one. */
export function realDirectory(path: string): boolean {
  const parts = path.split('/');
  return parts.every((_, index) => lstatSync(parts.slice(0, index + 1).join('/'), { throwIfNoEntry: false })?.isDirectory() === true);
}

/** The moved trees a tree holds at both layouts. */
export function layoutProblems(tree: string, present: readonly string[]): string[] {
  return layoutConflicts(present).map(pair => `${tree} holds a moved tree at both layouts: ${pair}`);
}

if (import.meta.main) {
  const file = 'tsconfig.tests.json';
  const current = JSON.parse(readFileSync(file, 'utf8')) as { exclude: string[] };
  const git = (...args: string[]) => execFileSync('git', args, { encoding: 'utf8', maxBuffer: 1 << 30 }).trim();
  const base = process.argv[2];
  const head = process.argv[3] ?? 'HEAD';
  let before: string[] | null = null;
  let previous: Record<string, unknown> | null = null;
  let added: string[] = [];
  const problems: string[] = [];
  const roots = (tree: string) => git('ls-tree', '-z', tree, '--', ...layoutRootPaths).split('\0').filter(Boolean)
    .map((entry) => {
      const [meta, path] = entry.split('\t');
      return { mode: meta!.split(' ')[0]!, path: path! };
    });
  const headRoots = roots(head);
  problems.push(...layoutProblems(head, headRoots.map(root => root.path)));
  if (base) {
    const commonBase = git('merge-base', base, head);
    problems.push(...layoutProblems(commonBase, roots(commonBase).map(root => root.path)));
    if (git('ls-tree', '--name-only', commonBase, '--', file)) {
      previous = JSON.parse(git('show', `${commonBase}:${file}`));
      before = previous!.exclude as string[];
    }
    // Moving a legacy test elsewhere requires the typing cleanup a new test needs;
    // the layout move itself does not.
    const files = (tree: string) => git('ls-tree', '-r', '--name-only', tree).split('\n').filter(Boolean);
    added = addedFiles(files(commonBase), files(head));
  }
  problems.push(...testDebtProblems(before, current.exclude, added));
  // A committed tree holds a configured layout; a symlink or a leftover untracked
  // directory at that path does not. A local run without a base checks the disk.
  const directories = new Set(headRoots.filter(root => root.mode === '040000').map(root => root.path));
  for (const path of absentLayoutRoots(current, base ? root => directories.has(root) : realDirectory)) {
    problems.push(`Test typecheck configuration names a moved tree at its absent layout: ${path}`);
  }
  if (previous) problems.push(...testConfigurationProblems(previous, current));
  for (const path of current.exclude) if (!existsSync(path)) problems.push(`Missing excluded test: ${path}`);
  if (problems.length) throw new Error(problems.join('\n'));
  console.log(`Test exclusions checked: ${current.exclude.length}${base ? ' (shrink-only)' : ''}.`);
}

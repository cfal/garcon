const layouts: readonly (readonly [original: string, ...later: string[]])[] = [
  ['rust', 'crates', 'server/crates'],
  ['server', 'legacy/server', 'server/legacy/server'],
  ['server-agents', 'legacy/server-agents', 'server/legacy/server-agents'],
  ['cli', 'legacy/cli', 'server/legacy/cli'],
  ['rust/parity', 'parity', 'server/parity'],
];

export const layoutRootPaths: readonly string[] = layouts.flat()
  .sort((left, right) => right.length - left.length);

const serverWorkspaceEntries = new Set([
  'Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'clippy.toml', 'crates', 'legacy', 'parity', 'target',
]);

/** The root of a file or glob in the layout it names. */
export function layoutRoot(path: string): string | undefined {
  const relative = path.startsWith('./') ? path.slice(2) : path;
  const root = layoutRootPaths.find(root => relative === root || relative.startsWith(`${root}/`));
  if (root === 'server' && serverWorkspaceEntries.has(relative.split('/')[1]!)) return undefined;
  return root;
}

/** The oldest layout path of a file or glob, retaining any `./` prefix. */
export function canonicalPath(path: string): string {
  const prefix = path.startsWith('./') ? './' : '';
  const root = layoutRoot(path);
  if (!root) return path;
  const [original] = layouts.find(layout => layout.includes(root))!;
  return `${prefix}${original}${path.slice(prefix.length + root.length)}`;
}

/** Every path a file with this canonical path can have, newest first. */
export function layoutPaths(canonical: string): string[] {
  const root = layoutRoot(canonical);
  const layout = layouts.find(([original]) => original === root);
  return layout ? [...layout].reverse().map(root => `${root}${canonical.slice(layout[0].length)}`) : [canonical];
}

/** Layouts that coexist for one logical tree. */
export function layoutConflicts(present: readonly string[]): string[] {
  const roots = new Set(present);
  return layouts.map(layout => layout.filter(root => roots.has(root)))
    .filter(matches => matches.length > 1).map(matches => matches.join(' and '));
}

type Git = (...args: string[]) => string;

/** Lists the layout roots and any requested file objects without following symlinks. */
export function readLayoutTree(git: Git, revision: string, files: readonly string[] = []) {
  const entries = new Map(git('ls-tree', '-t', '-z', revision, '--', ...layoutRootPaths, 'server/', 'rust/', ...files)
    .split('\0').filter(Boolean).map((entry) => {
      const tab = entry.indexOf('\t');
      const [mode, , object] = entry.slice(0, tab).split(' ');
      return [entry.slice(tab + 1), { mode: mode!, object: object! }] as const;
    }));
  const roots = new Map(layoutRootPaths.flatMap(path => {
    const entry = entries.get(path);
    if (!entry) return [];
    // Git lists the children as well as the tree for these overlapping roots.
    if ((path === 'server' || path === 'rust') && entry.mode === '040000'
      && ![...entries.keys()].some(child => child !== path && layoutRoot(child) === path)) return [];
    return [[path, entry.mode] as const];
  }));
  return { entries, roots };
}

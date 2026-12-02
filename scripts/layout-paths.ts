// The post-merge layout moves these trees. History-walking checks identify a
// file by the path it has before the move, so a commit on either side of it, or
// the move itself, is judged by content rather than by location.
const movedTrees: readonly (readonly [moved: string, original: string])[] = [
  ['legacy/server/', 'server/'],
  ['legacy/server-agents/', 'server-agents/'],
  ['legacy/cli/', 'cli/'],
  ['crates/', 'rust/'],
];

/** The path a file or glob has in the layout before the move. A `./` prefix is kept. */
export function canonicalPath(path: string): string {
  const prefix = path.startsWith('./') ? './' : '';
  const relative = path.slice(prefix.length);
  for (const [moved, original] of movedTrees) {
    if (relative.startsWith(moved)) return `${prefix}${original}${relative.slice(moved.length)}`;
  }
  return path;
}

/** Every path a file with this canonical path can have, the moved one first. */
export function layoutPaths(canonical: string): string[] {
  const moved = movedTrees.filter(([, original]) => canonical.startsWith(original))
    .map(([moved, original]) => `${moved}${canonical.slice(original.length)}`);
  return [...moved, canonical];
}

// Each moved tree's root before and after the move. A tree never exists at both:
// a commit that had both could fold an edit at one into a move from the other.
const layoutRoots: readonly (readonly [original: string, moved: string])[] = [
  ['rust', 'crates'],
  ['server', 'legacy/server'],
  ['server-agents', 'legacy/server-agents'],
  ['cli', 'legacy/cli'],
];

/** Every root to list when checking a tree for {@link layoutConflicts}. */
export const layoutRootPaths: readonly string[] = layoutRoots.flat();

/** The moved trees present at both layouts, given the layout roots a tree has. */
export function layoutConflicts(present: readonly string[]): string[] {
  const roots = new Set(present);
  return layoutRoots.filter(([original, moved]) => roots.has(original) && roots.has(moved))
    .map(([original, moved]) => `${original} and ${moved}`);
}

/** The root of the moved tree a path or glob is under, in the layout it names. */
export function layoutRoot(path: string): string | undefined {
  const relative = path.startsWith('./') ? path.slice(2) : path;
  const roots = layoutRoots.flat().sort((left, right) => right.length - left.length);
  return roots.find(root => relative === root || relative.startsWith(`${root}/`));
}

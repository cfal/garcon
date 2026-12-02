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

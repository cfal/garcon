const crateLayouts = ['rust', 'crates', 'server/crates'] as const;
const parityLayouts = ['rust/parity', 'parity', 'server/parity'] as const;
const layouts = [
  crateLayouts,
  ['server', 'legacy/server', 'server/legacy/server'],
  ['server-agents', 'legacy/server-agents', 'server/legacy/server-agents'],
  ['cli', 'legacy/cli', 'server/legacy/cli'],
  parityLayouts,
] as const satisfies readonly (readonly [original: string, ...later: string[]])[];
export const sharedLayoutRoots = ['common', 'contract'] as const;
const identities = [...layouts, sharedLayoutRoots];

export const layoutRootPaths: readonly string[] = identities.flat()
  .sort((left, right) => right.length - left.length);

const workspaces = [{ directory: '.', generation: 1 }, { directory: 'server', generation: 2 }] as const;
export const workspaceToolchain = 'rust-toolchain.toml';
export const workspaceTarget = 'target';
const workspaceFiles = ['Cargo.toml', 'Cargo.lock', workspaceToolchain, 'clippy.toml', workspaceTarget];
const nestedWorkspace = workspaces[1].directory;
export const workspaceDirectories = workspaces.map(workspace => workspace.directory).filter(path => path !== '.');
// These entries distinguish the former nested workspace from the older TypeScript server.
const serverWorkspaceEntries = new Set([
  ...workspaceFiles,
  ...layoutRootPaths.filter(path => path.startsWith(nestedWorkspace + '/')).map(path => path.split('/')[1]!),
]);
const topDirectory = (path: string) => path.split('/')[0]!;
const layoutDirectories = new Set(layoutRootPaths.map(topDirectory));
export const layoutReferencePrefixes = [...layoutDirectories, workspaceTarget];
const workspacePath = (directory: string, path: string) => directory === '.' ? path : directory + '/' + path;
const contains = (directory: string, path: string) => path === directory || path.startsWith(directory + '/');

/** Checkout paths are selected by the tracked manifest, not by history ordering. */
export function checkoutLayout(files: readonly string[]) {
  const matched = workspaces.filter(workspace => files.includes(workspacePath(workspace.directory, 'Cargo.toml')));
  if (matched.length !== 1) throw new Error('Expected exactly one Cargo workspace layout');
  const { directory, generation } = matched[0]!;
  const shared = files.includes(`${sharedLayoutRoots[1]}/package.json`) ? sharedLayoutRoots[1] : sharedLayoutRoots[0];
  const active = new Set<string>([crateLayouts[generation], parityLayouts[generation], shared]);
  const activeDirectories = new Set([...active].map(topDirectory));
  const artifacts = workspaces.flatMap(workspace => workspaceFiles.map(path => ({
    path: workspacePath(workspace.directory, path),
    active: workspace.directory === directory,
  })));
  function retired(path: string): boolean {
    path = path.replace(/^\.\//, '');
    if (contains('legacy', path) || contains('server/legacy', path)) return true;
    if (path === directory) return false;
    const artifact = artifacts.find(artifact => contains(artifact.path, path));
    if (artifact) return !artifact.active;
    const root = layoutRoot(path);
    if (root !== undefined) return !active.has(root);
    const top = topDirectory(path);
    return layoutDirectories.has(top) && !activeDirectories.has(top);
  }
  const retiredPackage = (name: string) => sharedLayoutRoots.some(root => root !== shared && name === `@garcon/${root}`);
  return { retired, retiredPackage, crateRoot: crateLayouts[generation], parityRoot: parityLayouts[generation] };
}

/** The root of a file or glob in the layout it names. */
export function layoutRoot(path: string): string | undefined {
  const relative = path.startsWith('./') ? path.slice(2) : path;
  const root = layoutRootPaths.find(root => relative === root || relative.startsWith(`${root}/`));
  if (root === nestedWorkspace && serverWorkspaceEntries.has(relative.split('/')[1]!)) return undefined;
  return root;
}

/** The oldest layout path of a file or glob, retaining any `./` prefix. */
export function canonicalPath(path: string): string {
  const prefix = path.startsWith('./') ? './' : '';
  const root = layoutRoot(path);
  if (!root) return path;
  const [original] = identities.find(layout => (layout as readonly string[]).includes(root))!;
  return `${prefix}${original}${path.slice(prefix.length + root.length)}`;
}

/** Every path a file with this canonical path can have, in reverse declaration order. */
export function layoutPaths(canonical: string): string[] {
  const root = layoutRoot(canonical);
  const layout = identities.find(([original]) => original === root);
  return layout ? [...layout].reverse().map(root => `${root}${canonical.slice(layout[0].length)}`) : [canonical];
}

/** Layouts that coexist for one logical tree. */
export function layoutConflicts(present: readonly string[]): string[] {
  const roots = new Set(present);
  return identities.map(layout => layout.filter(root => roots.has(root)))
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

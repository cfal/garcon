import { existsSync } from 'node:fs';
import { join, posix } from 'node:path';
import ts from 'typescript';
import { layoutRoot, layoutRootPaths } from './layout-paths.ts';

const workspaceFiles = ['Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'clippy.toml', 'target'];
const under = (file: string, directory: string) => file === directory || file.startsWith(directory + '/');

export function checkoutLayout(files: readonly string[]) {
  const nested = files.includes('server/Cargo.toml');
  if (nested === files.includes('Cargo.toml')) throw new Error('Expected one Cargo workspace at the root or under server/');
  const prefix = nested ? 'server/' : '';
  const active = new Set(['crates', 'legacy/server', 'legacy/server-agents', 'legacy/cli', 'parity'].map(path => prefix + path));
  const crateRoot = prefix + 'crates';
  function retired(path: string): boolean {
    if (nested && path === 'server') return false;
    if (nested ? under(path, 'legacy') : under(path, 'server')) return true;
    const workspaceFile = workspaceFiles.find(name => under(path, name) || under(path, 'server/' + name));
    if (workspaceFile) return !under(path, prefix + workspaceFile);
    const tree = layoutRoot(path);
    return tree !== undefined && !active.has(tree);
  }
  return { retired, crateRoot, workspace: nested ? 'server' : '.' };
}

type Layout = ReturnType<typeof checkoutLayout>;
type PathSite = { line: number; path: string; module?: boolean };

function repoPath(base: string, operand: string): string {
  return posix.normalize(posix.join(base, operand.replaceAll('\\', '/'))).replace(/\/$/, '');
}

const layoutPrefix = [...new Set(layoutRootPaths.map(path => path.split('/')[0]))].join('|');
// Slash-relative operands have their own anchors. Match whole repository path tokens only.
const rootOperand = new RegExp(
  String.raw`(?<![\w./\\:%-])(?:\.[/\\])?(?:${layoutPrefix})[/\\][\w./\\@*?-]*`, 'g',
);
const links = /!?\[[^\]]*\]\((?:<([^>]+)>|([^\s)]+))(?:\s+["'][^)]*)?\)|^\s*\[[^\]]+\]:\s*(?:<([^>]+)>|(\S+))/g;

// Historical references are not instructions to run against the checkout.
const historical = new Map<string, ReadonlySet<string>>([
  ['docs/transcript-ledger-v5-cts.md', new Set([
    'server/controller/chats/__tests__/share-transcript.test.js',
    'server/controller/chats/__tests__/carryover-transcript-store.test.js',
  ])],
  ['docs/transcript-ledger-v5-design.md', new Set([
    'server/controller/chats/share-store.ts', 'server-agents/common/src/transcript-projection',
  ])],
  ['docs/executor/app-integration.md', new Set([
    'server/controller/agents/__tests__/cross-executor-handoff.test.ts',
    'server/controller/settings/__tests__/generation-executor-selection.test.ts',
  ])],
  ['docs/rust/DECISIONS.md', new Set(['server', 'server-agents', 'cli'])],
  ['docs/rust/research/sqlite.md', new Set(['server', 'server-agents'])],
]);

export function liveLayoutSites(file: string, source: string): PathSite[] {
  const sites: PathSite[] = [];
  const markdown = file.endsWith('.md');
  let fence: string | undefined;
  for (const [index, original] of source.split('\n').entries()) {
    let line = original;
    if (markdown) {
      // The rest of this file is a dated record; the overview contains live links.
      if (file === 'docs/rust/TODO.md' && index >= 22) break;
      const marker = /^\s*(`{3,}|~{3,})([^\s]*)/.exec(line);
      if (marker) {
        fence = fence === undefined ? marker[2] : undefined;
        continue;
      }
      // Text fences can depict scoped paths rather than repo-root operands.
      if (fence === 'text') continue;
      line = line.replace(links, (match, ...targets: string[]) => {
        const raw = targets.slice(0, 4).find(Boolean)!.split('#')[0]!;
        if (raw && !/^(?:[a-z]+:|\/)/i.test(raw)) {
          sites.push({ line: index + 1, path: repoPath(posix.dirname(file), raw) });
        }
        return ' '.repeat(match.length);
      });
    }
    line = line.replace(/(?:https?:\/\/|file:\/\/)[^\s"'<>]+/g, '');
    // /target entries in the root ignore file are repository-root anchors.
    if (file === '.gitignore' || file === '.dockerignore') line = line.replace(/^(!?)\//, '$1');
    const operands: string[] = [];
    for (const m of line.matchAll(rootOperand)) {
      if (markdown && fence === undefined) {
        // Ignore prose such as "server/UI", and path templates such as "<id>".
        if (line.slice(0, m.index).split('`').length % 2 !== 0
          || line[m.index! + m[0].length] === '<') continue;
      }
      const path = repoPath('.', m[0]);
      if (!historical.get(file)?.has(path)) operands.push(path);
    }
    const cwd = /\b(?:cd\s+|working-directory:\s*|[Ff]rom\s+)["'\x60]?server\/?(?=$|[\s"'\x60,.;])/.exec(line);
    if (cwd && !operands.includes('server')) operands.push('server');
    if (markdown && /(?<![\w./\\-])\x60rust-toolchain\.toml\x60/.test(line)) {
      operands.push('rust-toolchain.toml');
    }
    sites.push(...operands.map(path => ({ line: index + 1, path })));
  }
  return sites;
}

function scriptName(node: ts.Expression): string | undefined {
  if (ts.isIdentifier(node)) return node.text;
  if (ts.isPropertyAccessExpression(node)) return node.name.text;
}

export function tsPathSites(file: string, source: string): PathSite[] {
  const tree = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true);
  const directory = posix.dirname(file);
  const sites: PathSite[] = [];
  const line = (node: ts.Node) => tree.getLineAndCharacterOfPosition(node.getStart(tree)).line + 1;
  const add = (node: ts.Node, path: string, module?: boolean) => sites.push({ line: line(node), path, module });
  function anchored(node: ts.Expression | undefined, bindings: ReadonlyMap<string, string>): string | undefined {
    if (!node) return;
    const text = node.getText(tree);
    if (['import.meta.dir', 'import.meta.dirname', '__dirname'].includes(text)) return directory;
    if (['import.meta.url', '__filename'].includes(text)) return file;
    if (text === 'process.cwd()') return '.';
    if (ts.isIdentifier(node)) return bindings.get(node.text);
    if (ts.isPropertyAccessExpression(node) && node.name.text === 'pathname') {
      return anchored(node.expression, bindings);
    }
    if (ts.isCallExpression(node) || ts.isNewExpression(node)) {
      const args = node.arguments ?? [];
      const name = scriptName(node.expression);
      if (name === 'fileURLToPath') return anchored(args[0], bindings);
      if (name === 'dirname') {
        const operand = anchored(args[0], bindings);
        if (operand !== undefined) return posix.dirname(operand);
      }
      if (name === 'URL' && ts.isNewExpression(node) && args[0] && ts.isStringLiteralLike(args[0])) {
        const base = anchored(args[1], bindings);
        if (base !== undefined && !/^(?:[a-z]+:|\/)/i.test(args[0].text)) {
          const url = new URL(args[0].text, 'file:///' + base);
          return decodeURIComponent(url.pathname.slice(1)) || './';
        }
      }
      if (name === 'join' || name === 'resolve') {
        const base = anchored(args[0], bindings);
        const rest = args.slice(1);
        if (base !== undefined && rest.length && rest.every(ts.isStringLiteralLike)) {
          const operands = rest.map(arg => arg.text);
          if (operands.every(operand => !posix.isAbsolute(operand))) return repoPath(base, operands.join('/'));
        }
      }
    }
  }
  function visit(node: ts.Node, bindings: Map<string, string>) {
    if (ts.isBlock(node)) bindings = new Map(bindings);
    if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name)) {
      const path = anchored(node.initializer, bindings);
      if (path === undefined) bindings.delete(node.name.text);
      else bindings.set(node.name.text, path);
    }
    let spec: ts.Node | undefined;
    if (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) spec = node.moduleSpecifier;
    if (ts.isImportTypeNode(node) && ts.isLiteralTypeNode(node.argument)) spec = node.argument.literal;
    if (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword) spec = node.arguments[0];
    if (spec && ts.isStringLiteralLike(spec) && spec.text.startsWith('.')) add(spec, repoPath(directory, spec.text), true);

    if (ts.isCallExpression(node) || ts.isNewExpression(node)) {
      const path = anchored(node, bindings);
      const args = node.arguments ?? [];
      const name = scriptName(node.expression);
      const parentOperand = args.some(arg => ts.isStringLiteralLike(arg) && /^\.\.(?:\/|$)/.test(arg.text));
      const repositoryJoin = (name === 'join' || name === 'resolve') && anchored(args[0], bindings) === '.';
      if (path !== undefined && (parentOperand || repositoryJoin || name === 'URL')) add(node, path.replace(/\/$/, ''));
    }
    ts.forEachChild(node, child => visit(child, bindings));
  }
  visit(tree, new Map());
  return sites;
}

const rustChain = String.raw`(?:\s*\.(?:join\(\s*"[^"\r\n]+"\s*\)|parent\(\)|unwrap\(\)|expect\("[^"\r\n]+"\)))*`;
const manifestPath = new RegExp(
  String.raw`\b(?:Path|PathBuf)::(?:new|from)\(\s*env!\("CARGO_MANIFEST_DIR"\)\s*\)(${rustChain})`, 'g',
);

export function rustPathSites(file: string, source: string, crate: string): PathSite[] {
  const sites: PathSite[] = [];
  // Keep offsets while excluding commented-out examples.
  source = source.replace(/^\s*\/\/[^\n]*|\/\*[\s\S]*?\*\//gm, match => match.replace(/[^\n]/g, ' '));
  const add = (offset: number, path: string) => {
    sites.push({ line: source.slice(0, offset).split('\n').length, path });
  };
  for (const m of source.matchAll(/\binclude_(?:str|bytes)!\(\s*"([^"]+)"/g)) {
    add(m.index!, repoPath(posix.dirname(file), m[1]!));
  }
  for (const m of source.matchAll(/\bconcat!\(\s*env!\("CARGO_MANIFEST_DIR"\)\s*,\s*"\/([^"]+)"/g)) {
    add(m.index!, repoPath(crate, m[1]!));
  }
  function chainAt(base: string, chain: string): string {
    for (const operation of chain.matchAll(/\.(?:join\(\s*"([^"]+)"\s*\)|(parent)\(\))/g)) {
      base = operation[2] ? posix.dirname(base) : repoPath(base, operation[1]!);
    }
    return base;
  }
  for (const m of source.matchAll(manifestPath)) {
    const path = chainAt(crate, m[1]!);
    if (path !== crate) add(m.index!, path);
    const local = /\blet\s+(\w+)\s*=\s*$/.exec(source.slice(0, m.index));
    if (!local) continue;
    const name = local[1]!;
    const tailStart = m.index! + m[0].length;
    const tail = source.slice(tailStart).split(new RegExp(String.raw`\blet\s+(?:mut\s+)?${name}\b`))[0]!;
    for (const use of tail.matchAll(new RegExp(String.raw`\b${name}(${rustChain})`, 'g'))) {
      if (use[1]) add(tailStart + use.index!, chainAt(path, use[1]));
    }
  }
  return sites;
}

function isInstalledOrGenerated(root: string, path: string): boolean {
  // Test lanes may run before the web build or before installing provider CLIs.
  if (path === 'web/build') return existsSync(join(root, 'web/package.json'));
  if (/^integration-tests\/node_modules\/(?:\.bin\/(?:claude|codex)|@earendil-works\/pi-coding-agent)$/.test(path)) {
    return existsSync(join(root, 'integration-tests/package.json'));
  }
  return false;
}

export function repositoryInputExists(root: string, files: readonly string[], layout: Layout) {
  const tracked = new Set(['.']);
  for (const file of files) {
    for (let path = file; !tracked.has(path); path = posix.dirname(path)) tracked.add(path);
  }
  // An ignored directory left from an older checkout must not hide a bad climb.
  const exists = (path: string) => (tracked.has(path)
    || /\/node_modules\//.test(path) && tracked.has(path.split('/node_modules/')[0]!))
    && existsSync(join(root, path));
  return (site: PathSite): boolean => {
    const { path } = site;
    if (path === '..' || path.startsWith('../') || layout.retired(path)) return false;
    if (exists(path) || isInstalledOrGenerated(root, path)) return true;
    return site.module === true && [
      path.replace(/\.([cm]?)js$/, '.$1ts'), path + '.ts', path + '.js', path + '/index.ts', path + '/index.js',
    ].some(exists);
  };
}

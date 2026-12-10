import { existsSync, realpathSync } from 'node:fs';
import { isAbsolute, join, posix, relative, sep } from 'node:path';
import ts from 'typescript';
import { layoutReferencePrefixes, sharedLayoutRoots, workspaceDirectories, workspaceTarget, workspaceToolchain, type checkoutLayout } from './layout-paths.ts';

type Layout = ReturnType<typeof checkoutLayout>;
type PathSite = { line: number; path: string; module?: boolean };
type SharedPathOperand = { line: number; path: string; anchor: string; offset: number; text: string };

function repoPath(base: string, operand: string): string {
  return posix.normalize(posix.join(base, operand.replaceAll('\\', '/'))).replace(/\/$/, '');
}

const outsideCheckout = (path: string) => path === '..' || path.startsWith('../');
const escapeRegex = (value: string) => value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const layoutPrefix = layoutReferencePrefixes.map(escapeRegex).join('|');
// Slash-relative operands have their own anchors. Match whole repository path tokens only.
const rootOperand = new RegExp(
  String.raw`(?<![\w./\\:%-])(?:\.[/\\])?(?:${layoutPrefix})[/\\](?:[\w./\\@*?-]|<[\w-]+>)*`, 'g',
);
const workspaceCwd = new RegExp(String.raw`\b(?:cd\s+["'\x60]?|working-directory:\s*["'\x60]?|[Ff]rom\s+["'\x60])(${workspaceDirectories.map(escapeRegex).join('|')})\/?(?=$|[\s"'\x60,.;])`);
const bareToolchain = new RegExp(String.raw`\x60${escapeRegex(workspaceToolchain)}\x60`);
const links = /!?\[[^\]]*\]\((?:<([^>]+)>|([^\s)]+))(?:\s+["'][^)]*)?\)|^\s*\[[^\]]+\]:\s*(?:<([^>]+)>|(\S+))/g;

export function markdownLinkProblems(root: string, file: string, source: string): string[] {
  const problems: string[] = [];
  let fence: string | undefined;
  for (const [index, line] of source.split('\n').entries()) {
    const marker = /^\s*(`{3,}|~{3,})/.exec(line)?.[1];
    if (marker) {
      if (!fence) fence = marker;
      else if (marker[0] === fence[0] && marker.length >= fence.length) fence = undefined;
      continue;
    }
    if (fence) continue;
    for (const match of line.matchAll(links)) {
      const operand = match.slice(1).find(Boolean)!.split(/[?#]/, 1)[0]!;
      if (!operand || /^(?:[a-z][\w+.-]*:|[/\\])/i.test(operand)) continue;
      const at = `${file}:${index + 1}: ${operand}`;
      let decoded: string;
      try {
        decoded = decodeURIComponent(operand);
      } catch {
        problems.push(`${at} has an invalid path escape`);
        continue;
      }
      const target = repoPath(posix.dirname(file), decoded);
      if (outsideCheckout(target) || isAbsolute(decoded)) {
        problems.push(`${at} leaves the checkout`);
        continue;
      }
      const absolute = join(root, target);
      if (!existsSync(absolute)) {
        problems.push(`${at} does not exist`);
        continue;
      }
      const physical = relative(realpathSync(root), realpathSync(absolute));
      if (isAbsolute(physical) || outsideCheckout(physical.split(sep).join('/'))) {
        problems.push(`${at} leaves the checkout`);
      }
    }
  }
  return problems;
}

// The combined garcon-server binary is retired: garcon-controller runs Local as its
// managed garcon-executor worker (ADR-037). x-garcon-server-instance is a wire header.
const retiredBinary = /\bgarcon[-_]server\b(?!-instance)/;

/** Dated records that may name the retired binary, and the scan's own planted cases. */
export const retiredBinaryRecords: ReadonlySet<string> = new Set([
  'docs/rust/BENCHMARKS.md',
  'docs/rust/DECISIONS.md',
  'docs/rust/GLOSSARY.md',
  'docs/rust/LOCAL-EXECUTOR-DECOUPLING.md',
  'scripts/__tests__/repository-layout.test.ts',
  'scripts/repository-layout-checks.ts',
]);

/** Lines that name the retired combined binary outside its dated records. */
export function retiredBinaryLines(file: string, source: string): number[] {
  if (retiredBinaryRecords.has(file) || /^docs\/rust\/research\//.test(file)) return [];
  return source.split('\n').flatMap((line, index) => retiredBinary.test(line) ? [index + 1] : []);
}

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
]);

export function liveLayoutSites(file: string, source: string): PathSite[] {
  const sites: PathSite[] = [];
  const markdown = file.endsWith('.md');
  let fence: string | undefined;
  const outline: { indent: number; path: string }[] = [];
  for (const [index, original] of source.split('\n').entries()) {
    let line = original;
    if (markdown) {
      // The remainder of this file is the port's dated record.
      if (file === 'docs/rust/TODO.md' && line === '## Direction') break;
      const marker = /^\s*(`{3,}|~{3,})([^\s]*)/.exec(line);
      if (marker) {
        fence = fence === undefined ? marker[2] : undefined;
        outline.length = 0;
        continue;
      }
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
    const operands: string[] = [];
    if (file === '.gitignore' || file === '.dockerignore') {
      line = line.replace(/^(!?)\//, '$1');
      if (line.replace(/^!/, '').trim() === workspaceTarget) operands.push(workspaceTarget);
    }
    if (fence === 'text') {
      // In a directory outline, indented entries are relative to their displayed parent.
      const entry = /^([ \t]*)([\w.-]+(?:\/[\w.-]+)*\/)(?=\s|$)/.exec(line);
      if (entry) {
        const indent = entry[1]!.length;
        while (outline.length && outline.at(-1)!.indent >= indent) outline.pop();
        const path = repoPath(outline.at(-1)?.path ?? '.', entry[2]!);
        outline.push({ indent, path });
        operands.push(path);
        line = line.slice(entry[0].length);
      }
    }
    for (const m of line.matchAll(rootOperand)) {
      // Outside fences, a slash in prose (such as "server/UI") is not a path.
      if (markdown && fence === undefined && line.slice(0, m.index).split('`').length % 2 !== 0) continue;
      const path = repoPath('.', m[0]);
      if (!historical.get(file)?.has(path)) operands.push(path);
    }
    const cwd = workspaceCwd.exec(line)?.[1];
    if (cwd) operands.push(cwd);
    if (markdown && bareToolchain.test(line)) operands.push(workspaceToolchain);
    sites.push(...[...new Set(operands)].map(path => ({ line: index + 1, path })));
  }
  return sites;
}

function scriptName(node: ts.Expression): string | undefined {
  if (ts.isIdentifier(node)) return node.text;
  if (ts.isPropertyAccessExpression(node)) return node.name.text;
}

function inspectTsPaths(file: string, source: string, sharedOperands?: SharedPathOperand[]): PathSite[] {
  if (!sharedOperands && !/\b(?:import|export|mock|__dirname|__filename|process\.cwd)\b/.test(source)) return [];
  const tree = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true);
  const directory = posix.dirname(file);
  const sites: PathSite[] = [];
  const line = (node: ts.Node) => tree.getLineAndCharacterOfPosition(node.getStart(tree)).line + 1;
  const add = (node: ts.Node, path: string, module?: boolean) => sites.push({ line: line(node), path, module });
  type Anchor = { path: string; climbed?: boolean };
  const climbs = (operand: string) => operand.split(/[\/\\]/).includes('..');
  function anchored(node: ts.Expression | undefined, bindings: ReadonlyMap<string, Anchor>): Anchor | undefined {
    if (!node) return;
    const text = node.getText(tree);
    if (['import.meta.dir', 'import.meta.dirname', '__dirname'].includes(text)) return { path: directory };
    if (['import.meta.url', '__filename'].includes(text)) return { path: file };
    if (text === 'process.cwd()') return { path: '.', climbed: true };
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
        if (operand) return { path: repoPath(operand.path, '..'), climbed: true };
      }
      if (name === 'URL' && ts.isNewExpression(node) && args[0] && ts.isStringLiteralLike(args[0])) {
        const base = anchored(args[1], bindings);
        if (base && !/^(?:[a-z]+:|[\/\\])/i.test(args[0].text)) {
          const operand = decodeURIComponent(args[0].text.split(/[?#]/, 1)[0]!);
          if (!operand) return base;
          const parent = base.path.endsWith('/') ? base.path : repoPath(base.path, '..');
          const slash = /(?:\/|(?:^|\/)\.\.?)$/.test(operand) ? '/' : '';
          // WHATWG URLs silently clamp an over-climb at /; keep it relative here.
          return { path: repoPath(parent, operand) + slash, climbed: base.climbed || climbs(operand) };
        }
      }
      if (name === 'join' || name === 'resolve') {
        const base = anchored(args[0], bindings);
        const rest = args.slice(1);
        if (base && rest.length && rest.every(ts.isStringLiteralLike)) {
          const operands = rest.map(arg => arg.text);
          if (operands.every(operand => !/^(?:[a-z]+:|[\/\\])/i.test(operand))) {
            return { path: repoPath(base.path, operands.join('/')), climbed: base.climbed || operands.some(climbs) };
          }
        }
      }
    }
  }
  function visit(node: ts.Node, bindings: Map<string, Anchor>) {
    if (ts.isBlock(node)) bindings = new Map(bindings);
    if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name)) {
      const path = anchored(node.initializer, bindings);
      if (path === undefined) bindings.delete(node.name.text);
      else bindings.set(node.name.text, path);
    }
    let spec: ts.Node | undefined;
    if (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) spec = node.moduleSpecifier;
    if (ts.isImportTypeNode(node) && ts.isLiteralTypeNode(node.argument)) spec = node.argument.literal;
    if (ts.isCallExpression(node) && (node.expression.kind === ts.SyntaxKind.ImportKeyword
      || node.expression.getText(tree) === 'mock.module')) spec = node.arguments[0];
    if (spec && ts.isStringLiteralLike(spec) && spec.text.startsWith('.')) add(spec, repoPath(directory, spec.text), true);

    if (ts.isCallExpression(node) || ts.isNewExpression(node)) {
      const anchor = anchored(node, bindings);
      const name = scriptName(node.expression);
      if (anchor && (anchor.climbed && (name === 'join' || name === 'resolve')
        || name === 'dirname' && outsideCheckout(anchor.path) || name === 'URL')) {
        add(node, anchor.path.replace(/\/$/, ''));
      }
      if (sharedOperands && ts.isCallExpression(node) && (name === 'join' || name === 'resolve')) {
        const [first, ...rest] = node.arguments;
        const base = anchored(first, bindings);
        const directPathCall = ts.isIdentifier(node.expression) || /^(?:path|posix|win32)\./.test(node.expression.getText(tree));
        // Literal-only path calls in repository tooling are relative to the checkout CWD.
        const operands = base ? rest : directPathCall ? node.arguments : [];
        let path = base?.path ?? '.';
        for (const operand of operands) {
          if (!ts.isStringLiteralLike(operand) || /^(?:[a-z]+:|[\/\\])/i.test(operand.text)) break;
          const next = repoPath(path, operand.text);
          if (sharedLayoutRoots.some(root => (next === root || next.startsWith(root + '/'))
            && operand.text.split(/[\/\\]/).includes(root))) {
            sharedOperands.push({ line: line(operand), path: next, anchor: path, offset: operand.getStart(tree) + 1, text: operand.text });
          }
          path = next;
        }
      }
    }
    ts.forEachChild(node, child => visit(child, bindings));
  }
  visit(tree, new Map());
  return sites;
}

export function tsPathSites(file: string, source: string): PathSite[] {
  return inspectTsPaths(file, source);
}

export function tsSharedPathOperands(file: string, source: string): SharedPathOperand[] {
  if (!/\b(?:join|resolve)\s*\(/.test(source) || !sharedLayoutRoots.some(root => source.includes(root))) return [];
  const operands: SharedPathOperand[] = [];
  inspectTsPaths(file, source, operands);
  return operands;
}

const rustChain = String.raw`(?:\s*\.(?:join\(\s*"[^"\r\n]+"\s*\)|parent\(\)|unwrap\(\)|expect\("[^"\r\n]+"\)))*`;
const manifestBase = String.raw`\b(?:Path|PathBuf)::(?:new|from)\(\s*env!\("CARGO_MANIFEST_DIR"\)\s*\)`;
const manifestPath = new RegExp(manifestBase + `(${rustChain})`, 'g');
const pathFunction = new RegExp(String.raw`\bfn (\w+)\(\)\s*->[^\n{]+\{\s*(?:(${manifestBase})|(\w+)\(\))(${rustChain})\s*\}`, 'g');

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
  const manifestConstants = new Set([...source.matchAll(/\bconst\s+(\w+)\s*:[^\n=]+?=\s*env!\("CARGO_MANIFEST_DIR"\)/g)]
    .map(match => match[1]));
  for (const m of source.matchAll(/\bformat!\(\s*"\{(\w+)\}\/([^"{}\r\n]+)"\s*,?\s*\)/g)) {
    if (manifestConstants.has(m[1])) add(m.index!, repoPath(crate, m[2]!));
  }
  function chainAt(base: string, chain: string): string {
    for (const operation of chain.matchAll(/\.(?:join\(\s*"([^"]+)"\s*\)|(parent)\(\))/g)) {
      base = repoPath(base, operation[2] ? '..' : operation[1]!);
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
  // Follow zero-argument helpers returning only a manifest-rooted path chain.
  const functions = [...source.matchAll(pathFunction)];
  const roots = new Map<string, string>();
  for (let added = true; added;) {
    added = false;
    for (const m of functions) {
      const name = m[1]!;
      const base = m[2] ? crate : roots.get(m[3]!);
      if (base === undefined || roots.has(name)) continue;
      const path = chainAt(base, m[4]!);
      roots.set(name, path);
      if (!m[2]) add(m.index!, path);
      added = true;
    }
  }
  for (const [name, base] of roots) {
    for (const call of source.matchAll(new RegExp(String.raw`\b${name}\(\)(${rustChain})`, 'g'))) {
      if (!call[1]) continue;
      const before = source.slice(0, call.index);
      const after = source.slice(call.index! + call[0].length);
      if (/!\s*$/.test(before) && /^\s*\.exists\(\)/.test(after)) continue;
      add(call.index!, chainAt(base, call[1]));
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
    || /\/node_modules\//.test(path) && tracked.has(path.split('/node_modules/')[0]! + '/package.json'))
    && existsSync(join(root, path));
  return (site: PathSite): boolean => {
    const { path } = site;
    if (outsideCheckout(path) || layout.retired(path)) return false;
    if (exists(path) || isInstalledOrGenerated(root, path)) return true;
    return site.module === true && [
      path.replace(/\.([cm]?)js$/, '.$1ts'), path + '.ts', path + '.js', path + '/index.ts', path + '/index.js',
    ].some(exists);
  };
}

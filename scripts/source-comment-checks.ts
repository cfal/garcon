import { existsSync, readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, extname, join, resolve } from 'node:path';
import ts from 'typescript';

export type CommentKind = 'line' | 'block' | 'html' | 'css';
export type SourceComment = { line: number; kind: CommentKind; text: string; raw: string; beforeSuppression?: boolean };

type Span = { start: number; end: number };
type SvelteNode = { type?: string; data?: string; start?: number; nodes?: SvelteNode[]; [key: string]: unknown };
type SvelteRoot = {
  fragment: SvelteNode;
  comments: (Span & { type: 'Line' | 'Block'; value: string })[];
  css: { comments?: Span[] } | null;
};
type SvelteCompiler = {
  parse(source: string, options: { modern: true }): SvelteRoot;
  parseCss(source: string): { comments?: Span[] };
};

type Directive = { pattern: RegExp; kinds: CommentKind[]; extensions: string[] };

const scriptExtensions = ['.ts', '.tsx', '.mts', '.cts', '.js', '.jsx', '.mjs', '.cjs', '.svelte'];
const eslintDirective = /^\s*eslint-(?:disable|enable)(?:-next-line|-line)?(?:\s|$)/;
const svelteIgnore = /^\s*svelte-ignore\s/;

export const COMMENT_POLICY = {
  extensions: ['.ts', '.tsx', '.mts', '.cts', '.js', '.jsx', '.mjs', '.cjs', '.svelte', '.css'],
  excludedPrefixes: {
    'parity/fixtures/': 'recorded fixture assets whose bytes are test input',
    'web/src/lib/paraglide/': 'Paraglide compiler output',
  },
  reviewedComments: {
    'web/src/lib/components/chat/composer/composer-markdown-base.css': ['! Copyright (c) 2025, Tiptap GmbH.'],
    'web/src/lib/components/icons/GitHubIcon.svelte': [
      'Source: https://github.com/lucide-icons/lucide/blob/',
      'License: web/static/licenses/LucideGithub.txt',
    ],
  } as Record<string, string[]>,
  directives: [
    { pattern: /^\/ <reference /, kinds: ['line'], extensions: ['.ts'] },
    { pattern: /^\s*@ts-expect-error\b/, kinds: ['line', 'block'], extensions: scriptExtensions },
    { pattern: eslintDirective, kinds: ['line', 'block', 'html'], extensions: scriptExtensions },
    { pattern: /^\s*prettier-ignore\s*$/, kinds: ['line', 'block', 'html', 'css'], extensions: [...scriptExtensions, '.css'] },
    { pattern: svelteIgnore, kinds: ['line', 'block', 'html'], extensions: ['.svelte'] },
    { pattern: /^\s*@vite-ignore\s*$/, kinds: ['block'], extensions: scriptExtensions },
  ] satisfies Directive[],
  jsdocTypeTags: ['@typedef', '@type', '@param'],
  jsdocExtensions: ['.js'],
  suppressionReference: /\b(?:Covered by|Follow-up:) \S/,
};

let svelteCompiler: SvelteCompiler | undefined;

async function svelte(root: string): Promise<SvelteCompiler> {
  svelteCompiler ??= (await import(createRequire(join(root, 'web', 'package.json')).resolve('svelte/compiler'))) as SvelteCompiler;
  return svelteCompiler;
}

export function inScope(file: string): boolean {
  return COMMENT_POLICY.extensions.includes(extname(file))
    && !Object.keys(COMMENT_POLICY.excludedPrefixes).some((prefix) => file.startsWith(prefix));
}

const lineOf = (source: string, offset: number) => source.slice(0, offset).split('\n').length;

function delimited(source: string, span: Span): SourceComment {
  const raw = source.slice(span.start, span.end);
  const line = raw.startsWith('//');
  return { line: lineOf(source, span.start), kind: line ? 'line' : 'block', raw, text: line ? raw.slice(2) : raw.slice(2, -2) };
}

function scriptKind(file: string): ts.ScriptKind {
  const extension = extname(file);
  if (extension === '.tsx') return ts.ScriptKind.TSX;
  if (extension === '.jsx') return ts.ScriptKind.JSX;
  return ['.js', '.mjs', '.cjs'].includes(extension) ? ts.ScriptKind.JS : ts.ScriptKind.TS;
}

export function scriptComments(file: string, source: string): SourceComment[] {
  const parsed = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true, scriptKind(file));
  const starts = new Set<number>();
  const comments: SourceComment[] = [];
  const visit = (node: ts.Node) => {
    const ranges = [...(ts.getLeadingCommentRanges(source, node.pos) ?? []), ...(ts.getTrailingCommentRanges(source, node.end) ?? [])];
    for (const range of ranges) {
      if (starts.has(range.pos)) continue;
      starts.add(range.pos);
      comments.push(delimited(source, { start: range.pos, end: range.end }));
    }
    for (const child of node.getChildren(parsed)) visit(child);
  };
  visit(parsed);
  return comments.sort((left, right) => left.line - right.line);
}

function markupComments(source: string, fragment: SvelteNode): SourceComment[] {
  const comments: SourceComment[] = [];
  const isEslintDirective = (node: SvelteNode) => node.type === 'Comment' && eslintDirective.test(node.data ?? '');
  const blank = (node: SvelteNode) => node.type === 'Text' && !(node.data ?? '').trim();
  const visit = (value: unknown) => {
    if (Array.isArray(value)) return value.forEach(visit);
    if (!value || typeof value !== 'object') return;
    const node = value as SvelteNode;
    if (Array.isArray(node.nodes)) {
      node.nodes.forEach((child, index) => {
        if (child.type !== 'Comment') return;
        let next = index + 1;
        while (next < node.nodes!.length && (blank(node.nodes![next]!) || isEslintDirective(node.nodes![next]!))) next += 1;
        const following = node.nodes![next];
        comments.push({
          line: lineOf(source, child.start ?? 0),
          kind: 'html',
          raw: `<!--${child.data}-->`,
          text: child.data ?? '',
          beforeSuppression: following?.type === 'Comment' && svelteIgnore.test(following.data ?? ''),
        });
      });
    }
    for (const [key, child] of Object.entries(node)) {
      if (key !== 'parent' && key !== 'metadata' && child && typeof child === 'object') visit(child);
    }
  };
  visit(fragment);
  return comments;
}

function cssComments(source: string, spans: Span[] | undefined): SourceComment[] {
  return (spans ?? []).map((span) => {
    const raw = source.slice(span.start, span.end);
    return { line: lineOf(source, span.start), kind: 'css', raw, text: raw.slice(2, -2) };
  });
}

export async function sourceComments(root: string, file: string, source: string): Promise<SourceComment[]> {
  if (!source.includes('//') && !source.includes('/*') && !source.includes('<!--')) return [];
  const extension = extname(file);
  if (extension === '.css') return cssComments(source, (await svelte(root)).parseCss(source).comments);
  if (extension !== '.svelte') return scriptComments(file, source);
  const ast = (await svelte(root)).parse(source, { modern: true });
  return [
    ...ast.comments.map((comment) => delimited(source, comment)),
    ...markupComments(source, ast.fragment),
    ...cssComments(source, ast.css?.comments),
  ].sort((left, right) => left.line - right.line);
}

function failProject(config: string, diagnostics: readonly ts.Diagnostic[]): never {
  const messages = diagnostics.map(({ code, messageText }) => `TS${code}: ${ts.flattenDiagnosticMessageText(messageText, '\n')}`);
  throw new Error(`${config}: ${messages.join('\n')}`);
}

function onlyMissingGeneratedAppConfig(config: string, parsed: ts.ParsedCommandLine): boolean {
  const [error] = parsed.errors;
  const raw = parsed.raw;
  if (parsed.errors.length !== 1 || error?.code !== 6053 || !error.file
      || error.start === undefined || error.length === undefined) return false;
  return resolve(error.file.fileName) === config
    && raw?.extends === '$app/tsconfig'
    && error.file.text.slice(error.start, error.start + error.length) === '"$app/tsconfig"'
    && typeof raw.compilerOptions?.checkJs === 'boolean'
    && (Array.isArray(raw.files) || Array.isArray(raw.include));
}

type JavaScriptProjectCheck = (file: string) => boolean;

export function javaScriptProjectCheck(parsed: ts.ParsedCommandLine, host = ts.createCompilerHost(parsed.options)): JavaScriptProjectCheck {
  if (parsed.options.checkJs !== true) return () => false;
  const canonical = (file: string) => host.getCanonicalFileName(file.replaceAll('\\', '/'));
  const roots = new Set(parsed.options.allowJs === false ? [] : parsed.fileNames.map(canonical));
  let program: ts.Program | undefined;
  return (file) => {
    if (roots.has(canonical(file))) return true;
    program ??= ts.createProgram({
      rootNames: parsed.fileNames,
      options: parsed.options,
      projectReferences: parsed.projectReferences,
      host,
    });
    return program.getSourceFile(file) !== undefined;
  };
}

function typeCheckedAsJavaScript(root: string, file: string, projects: Map<string, JavaScriptProjectCheck>): boolean {
  for (let directory = dirname(file); ; directory = dirname(directory)) {
    const config = resolve(root, directory, 'tsconfig.json');
    const cached = projects.get(config);
    if (cached) return cached(resolve(root, file));
    if (existsSync(config)) {
      const parsed = ts.getParsedCommandLineOfConfigFile(config, {}, {
        ...ts.sys,
        onUnRecoverableConfigFileDiagnostic: (error) => failProject(config, [error]),
      });
      if (!parsed) throw new Error(`${config}: TypeScript did not return a parsed configuration`);
      if (parsed.errors.length > 0 && !onlyMissingGeneratedAppConfig(config, parsed)) failProject(config, parsed.errors);
      const checks = javaScriptProjectCheck(parsed);
      projects.set(config, checks);
      return checks(resolve(root, file));
    }
    if (directory === '.') return false;
  }
}

function isJsdocTypeBlock(root: string, file: string, comment: SourceComment, projects: Map<string, JavaScriptProjectCheck>): boolean {
  if (comment.kind !== 'block' || !comment.raw.startsWith('/**') || !COMMENT_POLICY.jsdocExtensions.includes(extname(file))) return false;
  const lines = comment.text.slice(1).split('\n').map((line) => line.replace(/^\s*\*?\s*/, '')).filter(Boolean);
  return lines.length > 0
    && lines.every((line) => COMMENT_POLICY.jsdocTypeTags.includes(/^(@\w+)\s*\{/.exec(line)?.[1] ?? ''))
    && typeCheckedAsJavaScript(root, file, projects);
}

function isDirective(file: string, comment: SourceComment): boolean {
  return !comment.text.includes('\n') && COMMENT_POLICY.directives.some((directive) =>
    directive.kinds.includes(comment.kind)
    && directive.extensions.includes(extname(file))
    && directive.pattern.test(comment.text));
}

export function isAllowed(root: string, file: string, comment: SourceComment, projects = new Map<string, JavaScriptProjectCheck>()): boolean {
  const text = comment.text.trim();
  if (isDirective(file, comment)) return true;
  if ((COMMENT_POLICY.reviewedComments[file] ?? []).some((reviewed) => text.startsWith(reviewed))) return true;
  if (comment.beforeSuppression && COMMENT_POLICY.suppressionReference.test(text)) return true;
  return isJsdocTypeBlock(root, file, comment, projects);
}

export function candidateFiles(root: string): string[] {
  const pathspecs = [
    ...COMMENT_POLICY.extensions.map((extension) => `*${extension}`),
    ...Object.keys(COMMENT_POLICY.excludedPrefixes).map((prefix) => `:!${prefix}`),
  ];
  const result = Bun.spawnSync(['git', 'grep', '-lzE', '//|/\\*|<!--', '--', ...pathspecs], { cwd: root });
  if (result.exitCode !== 0 && result.exitCode !== 1) {
    throw new Error(`git grep exited with ${result.exitCode ?? 'a signal'}: ${result.stderr.toString()}`);
  }
  return result.stdout.toString().split('\0').filter(Boolean);
}

export async function commentViolations(root: string, files: string[]): Promise<string[]> {
  const violations: string[] = [];
  const projects = new Map<string, JavaScriptProjectCheck>();
  for (const file of files.filter(inScope)) {
    const source = readFileSync(join(root, file), 'utf8');
    for (const comment of await sourceComments(root, file, source)) {
      if (!isAllowed(root, file, comment, projects)) violations.push(`${file}:${comment.line}: ${comment.raw.split('\n')[0]}`);
    }
  }
  return violations;
}

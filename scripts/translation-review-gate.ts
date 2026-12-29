import { execFileSync } from 'node:child_process';

type Catalog = Readonly<Record<string, unknown>>;
type ReadFile = (revision: string, path: string) => string | null;

const manualRoot = 'docs/website/src/content/docs/';
const cliReference = 'docs/cli.md';
const webCatalogRoot = 'web/messages/';
const siteCatalogRoot = 'docs/website/src/content/i18n/';

export type FileChange =
  | { readonly status: 'added' | 'modified' | 'deleted'; readonly path: string }
  | { readonly status: 'renamed'; readonly path: string; readonly previous: string };

export interface TranslationCommit {
  readonly base: string;
  readonly head: string;
  readonly message: string;
  readonly changes: readonly FileChange[];
}

export interface StaleProblem {
  readonly problem: string;
  readonly kind: 'message' | 'site-message' | 'page';
  readonly key?: string;
  readonly englishBasePath?: string;
  readonly englishHeadPath?: string;
}

export function declaresTranslationsUnchanged(messages: string): boolean {
  const paragraphs = messages.trim().split(/\r?\n[ \t]*\r?\n/);
  const finalParagraph = paragraphs[paragraphs.length - 1] ?? '';
  let hasDeclaration = false;
  for (const line of finalParagraph.split(/\r?\n/)) {
    if (/^Translations-Unchanged: \S.{9,}$/.test(line)) {
      hasDeclaration = true;
      continue;
    }
    if (/^[A-Za-z0-9-]+: \S/.test(line) || /^[ \t]+\S/.test(line)) continue;
    return false;
  }
  return hasDeclaration;
}

function same(left: unknown, right: unknown): boolean {
  return JSON.stringify(left) === JSON.stringify(right);
}

export function staleMessages(
  english: { before: Catalog; after: Catalog },
  translation: { before: Catalog; after: Catalog },
): string[] {
  return Object.keys(english.after).filter((key) =>
    key in english.before
    && !same(english.before[key], english.after[key])
    && key in translation.before
    && same(translation.before[key], translation.after[key]));
}

export function translatedPath(path: string, prefix: string): string {
  return path === cliReference
    ? `docs/cli.${prefix}.md`
    : manualRoot + prefix + '/' + path.slice(manualRoot.length);
}

export function englishManualPages(changed: readonly string[], prefixes: readonly string[]): string[] {
  return changed.filter((path) => path === cliReference
    || (path.startsWith(manualRoot)
      && /\.mdx?$/.test(path)
      && !prefixes.includes(path.slice(manualRoot.length).split('/')[0]!)));
}

interface ReadCache {
  readonly read: ReadFile;
  readonly catalog: (revision: string, path: string) => Catalog;
}

function createReadCache(read: ReadFile): ReadCache {
  const files = new Map<string, string | null>();
  const catalogs = new Map<string, Catalog>();
  const keyOf = (revision: string, path: string) => `${revision}\0${path}`;
  const cachedRead: ReadFile = (revision, path) => {
    const key = keyOf(revision, path);
    if (!files.has(key)) files.set(key, read(revision, path));
    return files.get(key)!;
  };
  const catalog = (revision: string, path: string): Catalog => {
    const key = keyOf(revision, path);
    let parsed = catalogs.get(key);
    if (!parsed) {
      const source = cachedRead(revision, path);
      parsed = source === null ? {} : JSON.parse(source) as Catalog;
      catalogs.set(key, parsed);
    }
    return parsed;
  };
  return { read: cachedRead, catalog };
}

export function parseNameStatus(raw: string): FileChange[] {
  const fields = raw.split('\0').filter(Boolean);
  const changes: FileChange[] = [];
  for (let index = 0; index < fields.length;) {
    const status = fields[index++]!;
    const kind = status[0];
    if (kind === 'R') {
      const previous = fields[index++]!;
      const path = fields[index++]!;
      changes.push({ status: 'renamed', path, previous });
    } else if (kind === 'C') {
      index += 1;
      changes.push({ status: 'added', path: fields[index++]! });
    } else {
      changes.push({
        status: kind === 'A' ? 'added' : kind === 'D' ? 'deleted' : 'modified',
        path: fields[index++]!,
      });
    }
  }
  return changes;
}

function settingsAt(cache: ReadCache, revision: string): { baseLocale: string; locales: string[] } {
  return JSON.parse(cache.read(revision, 'web/project.inlang/settings.json')!) as {
    baseLocale: string;
    locales: string[];
  };
}

function catalogProblems(
  cache: ReadCache,
  base: string,
  head: string,
  baseLocale: string,
  translations: readonly string[],
  root: string,
  kind: 'message' | 'site-message',
): StaleProblem[] {
  const englishPath = `${root}${baseLocale}.json`;
  const english = {
    before: cache.catalog(base, englishPath),
    after: cache.catalog(head, englishPath),
  };
  const problems: StaleProblem[] = [];
  for (const locale of translations) {
    const path = `${root}${locale}.json`;
    const translation = {
      before: cache.catalog(base, path),
      after: cache.catalog(head, path),
    };
    for (const key of staleMessages(english, translation)) {
      problems.push({ kind, key, problem: `${path}: ${key}` });
    }
  }
  return problems;
}

function manualPageChanges(
  changes: readonly FileChange[],
  prefixes: readonly string[],
): Array<{ basePath: string; headPath: string }> {
  const pages: Array<{ basePath: string; headPath: string }> = [];
  for (const change of changes) {
    if (change.status === 'renamed') {
      if (englishManualPages([change.previous], prefixes).length > 0
        && englishManualPages([change.path], prefixes).length > 0) {
        pages.push({ basePath: change.previous, headPath: change.path });
      }
    } else if (englishManualPages([change.path], prefixes).length > 0) {
      pages.push({ basePath: change.path, headPath: change.path });
    }
  }
  return pages;
}

function staleProblemsWithCache(
  cache: ReadCache,
  base: string,
  head: string,
  changes: readonly FileChange[],
): StaleProblem[] {
  const { baseLocale, locales } = settingsAt(cache, head);
  const translations = locales.filter((locale) => locale !== baseLocale);
  const prefixes = translations.map((locale) => locale.toLowerCase());
  const problems = [
    ...catalogProblems(cache, base, head, baseLocale, translations, webCatalogRoot, 'message'),
    ...catalogProblems(cache, base, head, baseLocale, translations, siteCatalogRoot, 'site-message'),
  ];
  for (const { basePath, headPath } of manualPageChanges(changes, prefixes)) {
    const englishBefore = cache.read(base, basePath);
    const englishAfter = cache.read(head, headPath);
    if (englishBefore === null || englishAfter === null || englishBefore === englishAfter) continue;
    for (const prefix of prefixes) {
      const translatedBase = translatedPath(basePath, prefix);
      const translatedHead = translatedPath(headPath, prefix);
      const before = cache.read(base, translatedBase);
      if (before === null) continue;
      const after = cache.read(head, translatedHead);
      if (after !== null && after !== before) continue;
      problems.push({
        kind: 'page',
        englishBasePath: basePath,
        englishHeadPath: headPath,
        problem: translatedHead,
      });
    }
  }
  return problems;
}

export function staleProblems(input: {
  base: string; head: string; changes: readonly FileChange[]; read: ReadFile;
}): StaleProblem[] {
  return staleProblemsWithCache(createReadCache(input.read), input.base, input.head, input.changes);
}

export function staleTranslations(input: {
  base: string; head: string; changes: readonly FileChange[]; read: ReadFile;
}): string[] {
  return staleProblems(input).map(({ problem }) => problem);
}

function keyChangedByCommits(
  cache: ReadCache,
  commits: readonly TranslationCommit[],
  catalogPath: string,
  key: string,
): TranslationCommit[] {
  return commits.filter((commit) =>
    !same(cache.catalog(commit.base, catalogPath)[key], cache.catalog(commit.head, catalogPath)[key]));
}

function pageChangedByCommits(
  cache: ReadCache,
  commits: readonly TranslationCommit[],
  problem: StaleProblem,
): TranslationCommit[] {
  const changed: TranslationCommit[] = [];
  let current = problem.englishBasePath!;
  for (const commit of commits) {
    let next = current;
    let touched = false;
    for (const change of commit.changes) {
      if (change.status === 'renamed' && change.previous === current) {
        next = change.path;
        touched = true;
        break;
      }
      if (change.path === current && change.status !== 'renamed') {
        touched = true;
        break;
      }
    }
    if (!touched) continue;
    if (cache.read(commit.base, current) !== cache.read(commit.head, next)) changed.push(commit);
    current = next;
  }
  return changed;
}

export function translationReview(input: {
  base: string;
  head: string;
  changes: readonly FileChange[];
  commits: readonly TranslationCommit[];
  read: ReadFile;
}): string[] {
  const { base, head, changes, commits, read } = input;
  const cache = createReadCache(read);
  const { baseLocale } = settingsAt(cache, head);
  return staleProblemsWithCache(cache, base, head, changes)
    .filter((problem) => {
      const changed = problem.kind === 'page'
        ? pageChangedByCommits(cache, commits, problem)
        : keyChangedByCommits(
            cache,
            commits,
            `${problem.kind === 'message' ? webCatalogRoot : siteCatalogRoot}${baseLocale}.json`,
            problem.key!,
          );
      return changed.length === 0 || !changed.every((commit) => declaresTranslationsUnchanged(commit.message));
    })
    .map(({ problem }) => problem);
}

if (import.meta.main) {
  const [base, head = 'HEAD'] = process.argv.slice(2);
  if (!base) throw new Error('Usage: bun scripts/translation-review-gate.ts <base> [head]');
  const git = (...args: string[]) =>
    execFileSync('git', args, { encoding: 'utf8', maxBuffer: 1 << 30, stdio: ['ignore', 'pipe', 'pipe'] });
  const commonBase = git('merge-base', base, head).trim();
  const commits = git('rev-list', '--reverse', '--no-merges', '--parents', `${commonBase}..${head}`).trim()
    .split('\n').filter(Boolean).map((line) => {
      const [commit, parent] = line.split(' ');
      return { commit: commit!, parent: parent! };
    });
  const messages = new Map(git('log', '-z', '--no-merges', '--format=%H%n%B', `${commonBase}..${head}`).split('\0')
    .filter(Boolean).map((entry) => {
      const split = entry.indexOf('\n');
      return [entry.slice(0, split), entry.slice(split + 1).trim()] as const;
    }));
  const read: ReadFile = (revision, path) => {
    try {
      return git('show', `${revision}:${path}`);
    } catch (error) {
      if (git('ls-tree', '--name-only', revision, '--', path).trim()) throw error;
      return null;
    }
  };
  const changes = parseNameStatus(git('diff', '--name-status', '-z', '-M', commonBase, head));
  const history: TranslationCommit[] = commits.map(({ commit, parent }) => ({
    base: parent,
    head: commit,
    message: messages.get(commit) ?? '',
    changes: parseNameStatus(git('diff-tree', '--no-commit-id', '-r', '-z', '--name-status', '-M', commit)),
  }));
  const problems = translationReview({ base: commonBase, head, changes, commits: history, read });
  if (problems.length) {
    throw new Error(`English changed but these translations did not. Update them, or add a Translations-Unchanged: <reason> commit trailer to the commit that changed the English if the meaning is the same:\n${problems.join('\n')}`);
  }
  console.log(`Translation review checked ${changes.length} changed file(s).`);
}

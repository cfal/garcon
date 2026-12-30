import { execFileSync } from 'node:child_process';

type Catalog = Readonly<Record<string, unknown>>;
type ReadFile = (revision: string, path: string) => string | null;

const manualRoot = 'docs/website/src/content/docs/';
const cliReference = 'docs/cli.md';
const catalogRoots = ['web/messages/', 'docs/website/src/content/i18n/'];

export interface FileChange {
  readonly previous: string;
  readonly path: string;
}

export interface TranslationCommit {
  readonly base: string;
  readonly head: string;
  readonly unchangedReason: string;
  readonly changes: readonly FileChange[];
}

export function parseNameStatus(raw: string): FileChange[] {
  const fields = raw.split('\0').filter(Boolean);
  const changes: FileChange[] = [];
  for (let index = 0; index < fields.length;) {
    const renamed = fields[index++]!.startsWith('R');
    const previous = fields[index++]!;
    changes.push({ previous, path: renamed ? fields[index++]! : previous });
  }
  return changes;
}

function commitsChangingPage(
  commits: readonly TranslationCommit[],
  page: string,
  read: ReadFile,
): TranslationCommit[] {
  let current = page;
  return commits.filter((commit) => {
    const change = commit.changes.find(({ previous }) => previous === current);
    if (!change) return false;
    current = change.path;
    return read(commit.base, change.previous) !== read(commit.head, change.path);
  });
}

export function translationReview({ base, head, changes, commits, read }: {
  base: string;
  head: string;
  changes: readonly FileChange[];
  commits: readonly TranslationCommit[];
  read: ReadFile;
}): string[] {
  const catalogs = new Map<string, Catalog>();
  const catalog = (revision: string, path: string): Catalog => {
    const id = `${revision}:${path}`;
    let parsed = catalogs.get(id);
    if (!parsed) catalogs.set(id, parsed = JSON.parse(read(revision, path) ?? '{}') as Catalog);
    return parsed;
  };
  const { baseLocale, locales } = JSON.parse(read(head, 'web/project.inlang/settings.json')!) as {
    baseLocale: string;
    locales: string[];
  };
  const translations = locales.filter((locale) => locale !== baseLocale);
  const problems: string[] = [];
  const report = (stale: readonly string[], changedBy: () => readonly TranslationCommit[]) => {
    if (!stale.length) return;
    const changed = changedBy();
    if (changed.length && changed.every(({ unchangedReason }) => /^\S.{9,}/.test(unchangedReason))) return;
    problems.push(...stale);
  };

  for (const root of catalogRoots) {
    const english = `${root}${baseLocale}.json`;
    const differs = (from: string, to: string, path: string, key: string) =>
      JSON.stringify(catalog(from, path)[key]) !== JSON.stringify(catalog(to, path)[key]);
    for (const key of Object.keys(catalog(head, english))) {
      if (!(key in catalog(base, english)) || !differs(base, head, english, key)) continue;
      const stale = translations
        .map((locale) => `${root}${locale}.json`)
        .filter((path) => key in catalog(base, path) && !differs(base, head, path, key))
        .map((path) => `${path}: ${key}`);
      report(stale, () => commits.filter((commit) => differs(commit.base, commit.head, english, key)));
    }
  }

  const prefixes = translations.map((locale) => locale.toLowerCase());
  const isEnglishPage = (path: string) => path === cliReference
    || (path.startsWith(manualRoot)
      && /\.mdx?$/.test(path)
      && !prefixes.includes(path.slice(manualRoot.length).split('/')[0]!));
  const translated = (path: string, prefix: string) => path === cliReference
    ? `docs/cli.${prefix}.md`
    : `${manualRoot}${prefix}/${path.slice(manualRoot.length)}`;
  for (const { previous, path } of changes) {
    if (!isEnglishPage(previous) || !isEnglishPage(path)) continue;
    const before = read(base, previous);
    const after = read(head, path);
    if (before === null || after === null || before === after) continue;
    const stale = prefixes.filter((prefix) => {
      const old = read(base, translated(previous, prefix));
      return old !== null && [null, old].includes(read(head, translated(path, prefix)));
    });
    report(stale.map((prefix) => translated(path, prefix)), () => commitsChangingPage(commits, previous, read));
  }
  return problems;
}

if (import.meta.main) {
  const [base, head = 'HEAD'] = process.argv.slice(2);
  if (!base) throw new Error('Usage: bun scripts/translation-review-gate.ts <base> [head]');
  const git = (...args: string[]) =>
    execFileSync('git', args, { encoding: 'utf8', maxBuffer: 1 << 30, stdio: ['ignore', 'pipe', 'pipe'] });
  const commonBase = git('merge-base', base, head).trim();
  const read: ReadFile = (revision, path) => {
    try {
      return git('show', `${revision}:${path}`);
    } catch (error) {
      if (git('ls-tree', '--name-only', revision, '--', path).trim()) throw error;
      return null;
    }
  };
  const format = '%H%n%P%n%(trailers:key=Translations-Unchanged,valueonly,unfold)';
  const commits = git('log', '-z', '--reverse', '--no-merges', `--format=${format}`, `${commonBase}..${head}`)
    .split('\0').filter(Boolean).map((entry): TranslationCommit => {
      const [commit, parent, unchangedReason] = entry.split('\n');
      return {
        base: parent!,
        head: commit!,
        unchangedReason: unchangedReason!,
        changes: parseNameStatus(git('diff-tree', '--no-commit-id', '-r', '-z', '--name-status', '-M', commit!)),
      };
    });
  const changes = parseNameStatus(git('diff', '--name-status', '-z', '-M', commonBase, head));
  const problems = translationReview({ base: commonBase, head, changes, commits, read });
  if (problems.length) {
    throw new Error(`English changed but these translations did not. Update them, or add a Translations-Unchanged: <reason> commit trailer to the commit that changed the English if the meaning is the same:\n${problems.join('\n')}`);
  }
  console.log(`Translation review checked ${changes.length} changed file(s).`);
}

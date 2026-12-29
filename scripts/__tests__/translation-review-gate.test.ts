import { describe, expect, test } from 'bun:test';
import {
  declaresTranslationsUnchanged,
  parseNameStatus,
  staleMessages,
  staleTranslations,
  translationReview,
} from '../translation-review-gate.ts';

const settings = JSON.stringify({ baseLocale: 'en', locales: ['en', 'zh-CN', 'es'] });

function review(
  files: Record<string, { base?: string; head?: string }>,
): string[] {
  const all = { 'web/project.inlang/settings.json': { base: settings, head: settings }, ...files };
  const changes = Object.entries(all)
    .filter(([, file]) => file.base !== file.head)
    .map(([path, file]) => ({
      status: file.base === undefined ? 'added' as const : file.head === undefined ? 'deleted' as const : 'modified' as const,
      path,
    }));
  return staleTranslations({
    base: 'base',
    head: 'head',
    changes,
    read: (revision, path) => all[path as keyof typeof all]?.[revision as 'base' | 'head'] ?? null,
  });
}

const catalog = (messages: Record<string, unknown>) => JSON.stringify(messages);

describe('translation review gate', () => {
  test('flags only translations that did not follow a changed message', () => {
    expect(review({
      'web/messages/en.json': { base: catalog({ save: 'Save', open: 'Open' }), head: catalog({ save: 'Save now', open: 'Open' }) },
      'web/messages/zh-CN.json': { base: catalog({ save: '保存', open: '打开' }), head: catalog({ save: '立即保存', open: '打开' }) },
      'web/messages/es.json': { base: catalog({ save: 'Guardar', open: 'Abrir' }), head: catalog({ save: 'Guardar', open: 'Abrir' }) },
    })).toEqual(['web/messages/es.json: save']);
  });

  test('ignores added and removed messages', () => {
    expect(staleMessages(
      { before: { gone: 'Gone' }, after: { added: 'Added' } },
      { before: { gone: 'Ido' }, after: { added: 'Añadido' } },
    )).toEqual([]);
  });

  test('covers nested manual pages and the CLI reference', () => {
    const page = 'docs/website/src/content/docs/executors/connect.md';
    expect(review({
      [page]: { base: 'Connect', head: 'Connect a machine' },
      'docs/website/src/content/docs/zh-cn/executors/connect.md': { base: '连接', head: '连接一台机器' },
      'docs/website/src/content/docs/es/executors/connect.md': { base: 'Conectar', head: 'Conectar' },
      'docs/cli.md': { base: 'Start', head: 'Start now' },
      'docs/cli.zh-cn.md': { base: '开始', head: '开始' },
      'docs/cli.es.md': { base: 'Iniciar', head: 'Iniciar ahora' },
    })).toEqual(['docs/website/src/content/docs/es/executors/connect.md', 'docs/cli.zh-cn.md']);
  });

  test('ignores translation-only edits, new pages and deleted pages', () => {
    expect(review({
      'docs/website/src/content/docs/es/git.md': { base: 'Git', head: 'Git y cambios' },
      'docs/website/src/content/docs/new.md': { head: 'New' },
      'docs/website/src/content/docs/old.md': { base: 'Old' },
      'docs/website/src/content/docs/es/old.md': { base: 'Viejo' },
    })).toEqual([]);
  });

  test('accepts an explained trailer', () => {
    expect(declaresTranslationsUnchanged('Fix a typo\n\nTranslations-Unchanged: English spelling only')).toBe(true);
    expect(declaresTranslationsUnchanged('Fix a typo\n\nTranslations-Unchanged: typo')).toBe(false);
  });

  test('only accepts the trailer in the final trailer paragraph', () => {
    expect(declaresTranslationsUnchanged('Fix\n\nTranslations-Unchanged: English spelling only\n\nMore text')).toBe(false);
    expect(declaresTranslationsUnchanged('Fix\n\nTranslations-Unchanged: English spelling only\nMore text')).toBe(false);
    expect(declaresTranslationsUnchanged('Fix\n\nTranslations-Unchanged: English spelling only\n continued reason')).toBe(true);
    expect(declaresTranslationsUnchanged('Fix\n\nTranslations-Unchanged: English spelling only\nSigned-off-by: Example')).toBe(true);
  });

  test('covers the manual i18n catalogs per key', () => {
    expect(review({
      'docs/website/src/content/i18n/en.json': { base: catalog({ 'search.label': 'Search' }), head: catalog({ 'search.label': 'Search manual' }) },
      'docs/website/src/content/i18n/es.json': { base: catalog({ 'search.label': 'Buscar' }), head: catalog({ 'search.label': 'Buscar' }) },
      'docs/website/src/content/i18n/zh-CN.json': { base: catalog({ 'search.label': '搜索' }), head: catalog({ 'search.label': '搜索手册' }) },
    })).toEqual(['docs/website/src/content/i18n/es.json: search.label']);
  });

  test('follows renamed manual pages and flags translations that only moved', () => {
    const oldPage = 'docs/website/src/content/docs/git.md';
    const newPage = 'docs/website/src/content/docs/git-worktrees.md';
    const oldTranslation = 'docs/website/src/content/docs/es/git.md';
    const newTranslation = 'docs/website/src/content/docs/es/git-worktrees.md';
    const read = (revision: string, path: string) => ({
      base: { [oldPage]: 'Git', [oldTranslation]: 'Git' },
      head: { [newPage]: 'Git and worktrees', [newTranslation]: 'Git' },
    } as Record<string, Record<string, string>>)[revision]?.[path] ?? null;
    const changes = [
      { status: 'renamed' as const, path: newPage, previous: oldPage },
      { status: 'renamed' as const, path: newTranslation, previous: oldTranslation },
    ];
    expect(staleTranslations({
      base: 'base',
      head: 'head',
      changes,
      read: (revision, path) => revision === 'head' && path === 'web/project.inlang/settings.json' ? settings : read(revision, path),
    })).toEqual([newTranslation]);
  });

  test('a trailer only excuses English keys changed by the commit that carries it', () => {
    const revisions: Record<string, Record<string, string>> = {
      base: {
        'web/project.inlang/settings.json': settings,
        'web/messages/en.json': catalog({ first: 'First message text', second: 'Second message text' }),
        'web/messages/es.json': catalog({ first: 'Primero', second: 'Segundo' }),
      },
      c1: {
        'web/project.inlang/settings.json': settings,
        'web/messages/en.json': catalog({ first: 'First message changed', second: 'Second message text' }),
        'web/messages/es.json': catalog({ first: 'Primero', second: 'Segundo' }),
      },
      c2: {
        'web/project.inlang/settings.json': settings,
        'web/messages/en.json': catalog({ first: 'First message changed', second: 'Second message changed' }),
        'web/messages/es.json': catalog({ first: 'Primero', second: 'Segundo' }),
      },
    };
    const read = (revision: string, path: string) => revisions[revision]?.[path] ?? null;
    const changes = [{ status: 'modified' as const, path: 'web/messages/en.json' }];
    const commits = [
      { base: 'base', head: 'c1', message: 'Tweak first\n\nTranslations-Unchanged: Wording only', changes },
      { base: 'c1', head: 'c2', message: 'Change second meaning', changes },
    ];
    expect(staleTranslations({ base: 'base', head: 'c2', changes, read })).toEqual([
      'web/messages/es.json: first',
      'web/messages/es.json: second',
    ]);
    expect(translationReview({ base: 'base', head: 'c2', changes, commits, read })).toEqual([
      'web/messages/es.json: second',
    ]);
  });

  test('caches each revision and path read during a review', () => {
    const revisions: Record<string, Record<string, string>> = {
      base: {
        'web/project.inlang/settings.json': settings,
        'web/messages/en.json': catalog({ first: 'First message text', second: 'Second message text' }),
        'web/messages/es.json': catalog({ first: 'Primero', second: 'Segundo' }),
      },
      c1: {
        'web/project.inlang/settings.json': settings,
        'web/messages/en.json': catalog({ first: 'First message changed', second: 'Second message text' }),
        'web/messages/es.json': catalog({ first: 'Primero', second: 'Segundo' }),
      },
      c2: {
        'web/project.inlang/settings.json': settings,
        'web/messages/en.json': catalog({ first: 'First message changed', second: 'Second message changed' }),
        'web/messages/es.json': catalog({ first: 'Primero', second: 'Segundo' }),
      },
    };
    const counts = new Map<string, number>();
    const read = (revision: string, path: string) => {
      const key = `${revision}:${path}`;
      counts.set(key, (counts.get(key) ?? 0) + 1);
      return revisions[revision]?.[path] ?? null;
    };
    const changes = [{ status: 'modified' as const, path: 'web/messages/en.json' }];
    const commits = [
      { base: 'base', head: 'c1', message: 'Tweak first', changes },
      { base: 'c1', head: 'c2', message: 'Change second meaning', changes },
    ];
    translationReview({ base: 'base', head: 'c2', changes, commits, read });
    expect([...counts.values()].every((count) => count === 1)).toBe(true);
  });

  test('parses git name-status records including renames', () => {
    expect(parseNameStatus('M\0a.md\0R100\0old.md\0new.md\0A\0b.md\0D\0c.md\0')).toEqual([
      { status: 'modified', path: 'a.md' },
      { status: 'renamed', path: 'new.md', previous: 'old.md' },
      { status: 'added', path: 'b.md' },
      { status: 'deleted', path: 'c.md' },
    ]);
  });
});

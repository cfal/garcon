import { describe, expect, test } from 'bun:test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseNameStatus, translationReview, type FileChange } from '../translation-review-gate.ts';

const settings = 'web/project.inlang/settings.json';
const english = 'web/messages/en.json';
const spanish = 'web/messages/es.json';
const manual = 'docs/website/src/content/docs/';

interface Step {
  readonly reason?: string;
  readonly files: Record<string, unknown>;
  readonly moves?: Record<string, string>;
}

function review(start: Record<string, unknown>, steps: Step[], byCommit = true): string[] {
  const text = (value: unknown) => typeof value === 'string' ? value : JSON.stringify(value);
  const states: Record<string, unknown>[] = [{ [settings]: { baseLocale: 'en', locales: ['en', 'zh-CN', 'es'] }, ...start }];
  const between = (from: Record<string, unknown>, to: Record<string, unknown>, moves: Record<string, string>): FileChange[] => [
    ...Object.entries(moves).map(([previous, path]) => ({ previous, path })),
    ...[...new Set([...Object.keys(from), ...Object.keys(to)])]
      .filter((path) => from[path] !== to[path] && !(path in moves) && !Object.values(moves).includes(path))
      .map((path) => ({ previous: path, path })),
  ];
  const commits = steps.map(({ reason = '', files, moves = {} }, index) => {
    const next = { ...states[index]!, ...files };
    for (const previous of Object.keys(moves)) delete next[previous];
    states.push(next);
    return { base: String(index), head: String(index + 1), unchangedReason: reason, changes: between(states[index]!, next, moves) };
  });
  return translationReview({
    base: '0',
    head: String(steps.length),
    changes: between(states[0]!, states.at(-1)!, Object.assign({}, ...steps.map(({ moves }) => moves))),
    commits: byCommit ? commits : [],
    read: (revision, path) => states[Number(revision)]![path] === undefined ? null : text(states[Number(revision)]![path]),
  });
}

describe('translation review gate', () => {
  test('flags only translations that did not follow a changed message', () => {
    expect(review({
      [english]: { save: 'Save', open: 'Open', gone: 'Gone' },
      'web/messages/zh-CN.json': { save: '保存', open: '打开', gone: '没了' },
      [spanish]: { save: 'Guardar', open: 'Abrir', gone: 'Ido' },
    }, [{ files: {
      [english]: { save: 'Save now', open: 'Open', added: 'Added' },
      'web/messages/zh-CN.json': { save: '立即保存', open: '打开', added: '新增' },
      [spanish]: { save: 'Guardar', open: 'Abrir', added: 'Añadido' },
    } }])).toEqual(['web/messages/es.json: save']);
  });

  test("covers the manual's shared labels", () => {
    const root = 'docs/website/src/content/i18n/';
    expect(review(
      { [`${root}en.json`]: { 'search.label': 'Search' }, [`${root}es.json`]: { 'search.label': 'Buscar' } },
      [{ files: { [`${root}en.json`]: { 'search.label': 'Search manual' } } }],
    )).toEqual([`${root}es.json: search.label`]);
  });

  test('covers nested manual pages and the CLI reference', () => {
    expect(review({
      [`${manual}executors/connect.md`]: 'Connect',
      [`${manual}zh-cn/executors/connect.md`]: '连接',
      [`${manual}es/executors/connect.md`]: 'Conectar',
      'docs/cli.md': 'Start', 'docs/cli.zh-cn.md': '开始', 'docs/cli.es.md': 'Iniciar',
    }, [{ files: {
      [`${manual}executors/connect.md`]: 'Connect a machine',
      [`${manual}zh-cn/executors/connect.md`]: '连接一台机器',
      'docs/cli.md': 'Start now', 'docs/cli.es.md': 'Iniciar ahora',
    } }])).toEqual([`${manual}es/executors/connect.md`, 'docs/cli.zh-cn.md']);
  });

  test('ignores translation-only edits, new pages and deleted pages', () => {
    const start = { [`${manual}git.md`]: 'Git', [`${manual}es/git.md`]: 'Git' };
    expect(review(start, [{ files: { [`${manual}es/git.md`]: 'Git y cambios', [`${manual}new.md`]: 'New' } }])).toEqual([]);
    expect(review(start, [{ files: { [`${manual}git.md`]: undefined, [`${manual}es/git.md`]: undefined } }])).toEqual([]);
    expect(review(start, [{ files: { [`${manual}git.md`]: 'Git now', [`${manual}es/git.md`]: undefined } }])).toEqual([`${manual}es/git.md`]);
  });

  test('follows renamed pages, and a trailer on an earlier edit still excuses them', () => {
    const start = { [`${manual}git.md`]: 'Git', [`${manual}es/git.md`]: 'Git' };
    const moves = { [`${manual}git.md`]: `${manual}trees.md`, [`${manual}es/git.md`]: `${manual}es/trees.md` };
    const rename = { moves, files: { [`${manual}trees.md`]: 'Git and worktrees', [`${manual}es/trees.md`]: 'Git' } };
    expect(review(start, [rename])).toEqual([`${manual}es/trees.md`]);
    const excused = [{ files: { [`${manual}git.md`]: 'Git and worktrees' }, reason: 'spelling only' }, rename];
    expect(review(start, excused)).toEqual([]);
    expect(review(start, [...excused, { files: { [`${manual}trees.md`]: 'Worktrees' } }])).toEqual([`${manual}es/trees.md`]);
  });

  test('a trailer excuses only English changed by its own commit, and needs a reason', () => {
    const start = { [english]: { first: 'First', second: 'Second' }, [spanish]: { first: 'Primero', second: 'Segundo' } };
    const first = { files: { [english]: { first: 'First changed', second: 'Second' } } };
    const second = { files: { [english]: { first: 'First changed', second: 'Second changed' } } };
    expect(review(start, [{ ...first, reason: 'Wording only' }, second])).toEqual([`${spanish}: second`]);
    expect(review(start, [{ ...first, reason: 'typo' }])).toEqual([`${spanish}: first`]);
    expect(review(start, [{ ...first, reason: 'Wording only' }, { files: { [english]: { first: 'Other', second: 'Second' } } }]))
      .toEqual([`${spanish}: first`]);
    expect(review(start, [{ ...first, reason: 'Wording only' }], false)).toEqual([`${spanish}: first`]);
  });

  test('reads the trailer that git finds in each commit', () => {
    const dir = mkdtempSync(join(tmpdir(), 'garcon-translation-gate-'));
    const git = (...args: string[]) => execFileSync(
      'git',
      ['-c', 'commit.gpgsign=false', '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', ...args],
      { cwd: dir, stdio: 'pipe' },
    );
    const passes = (body: string) => {
      writeFileSync(join(dir, english), JSON.stringify({ save: body }));
      git('commit', '-qam', `Edit\n\n${body}`);
      return Bun.spawnSync([process.execPath, resolve(import.meta.dir, '../translation-review-gate.ts'), 'HEAD~1'], { cwd: dir }).exitCode === 0;
    };
    try {
      for (const path of ['web/project.inlang', 'web/messages']) mkdirSync(join(dir, path), { recursive: true });
      writeFileSync(join(dir, settings), JSON.stringify({ baseLocale: 'en', locales: ['en', 'es'] }));
      for (const path of [english, spanish]) writeFileSync(join(dir, path), JSON.stringify({ save: 'Save' }));
      git('init', '-q');
      git('add', '.');
      git('commit', '-qm', 'Start');
      const trailer = 'Translations-Unchanged: English spelling only';
      expect(passes(`${trailer}\nSigned-off-by: Example <example@example.invalid>`)).toBe(true);
      expect(passes('Signed-off-by: Example <example@example.invalid>')).toBe(false);
      expect(passes(`${trailer}\n\nMore text`)).toBe(false);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test('parses git name-status records including renames', () => {
    expect(parseNameStatus('M\0a.md\0R100\0old.md\0new.md\0D\0c.md\0')).toEqual([
      { previous: 'a.md', path: 'a.md' },
      { previous: 'old.md', path: 'new.md' },
      { previous: 'c.md', path: 'c.md' },
    ]);
  });
});

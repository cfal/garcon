import { expect, test } from 'bun:test';
import { resolve } from 'node:path';

const root = resolve(import.meta.dir, '../..');

// Account names that fixtures and examples use when they need a home directory.
const SYNTHETIC_ACCOUNTS = new Set([
  'demo', 'garcon', 'me', 'private', 'someone', 'synthetic', 'test', 'u', 'user', 'you',
]);

// Matches /home/<name>/, /Users/<name>/ and C:\Users\<name>\ (escaped or with forward slashes),
// but not a home-like segment inside a longer path such as /fixture/home/.garcon.
const HOME_DIRECTORY = /(?<![\w.~}-])(?:\/(?:home|Users)\/([^/\\\s"'`<>|:*?]+)(?=\/)|[A-Za-z]:(?:\\\\|\\|\/)Users(?:\\\\|\\|\/)([^/\\\s"'`<>|:*?]+)(?=[/\\]))/g;

function homeDirectoryAccounts(text) {
  return [...text.matchAll(HOME_DIRECTORY)].map((match) => match[1] ?? match[2]);
}

test('recognises home directories by their account name', () => {
  expect(homeDirectoryAccounts('/home/demo/x file:///home/me/y "/Users/you/z"')).toEqual(['demo', 'me', 'you']);
  expect(homeDirectoryAccounts(String.raw`C:\Users\u\x 'C:\\Users\\test\\y' D:/Users/user/z`))
    .toEqual(['u', 'test', 'user']);
  expect(homeDirectoryAccounts(String.raw`/fixture/home/.garcon/x {{fixture1}}/home/tmp/x ~/home/a/b ./home/a/b`)).toEqual([]);
  expect(homeDirectoryAccounts('/home/garcon${suffix} /home/project with space C:\\Users\\file.txt /home/me,')).toEqual([]);
  expect(homeDirectoryAccounts(String.raw`/home/literal\name`)).toEqual([]);
});

test('tracked files name only synthetic home directories', () => {
  // git grep reads tracked files only, never ignored or untracked ones.
  const grep = Bun.spawnSync(['git', 'grep', '-I', '-z', '-n', '-E', '-e', String.raw`/home/|/Users/|Users\\`], { cwd: root });
  expect(grep.exitCode, grep.stderr.toString()).toBeLessThanOrEqual(1);
  const violations = [];
  for (const record of grep.stdout.toString().split('\n')) {
    const [file, line, content] = record.split('\0');
    if (content === undefined) continue;
    for (const account of homeDirectoryAccounts(content)) {
      if (!SYNTHETIC_ACCOUNTS.has(account)) violations.push(`${file}:${line}: ${account}`);
    }
  }
  expect(violations, 'Replace each real home directory with one under a synthetic account in SYNTHETIC_ACCOUNTS.')
    .toEqual([]);
}, 30_000);

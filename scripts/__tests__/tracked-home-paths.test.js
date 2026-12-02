import { expect, test } from 'bun:test';
import { resolve } from 'node:path';

const root = resolve(import.meta.dir, '../..');

// Account names that fixtures and examples use when they need a home directory.
const SYNTHETIC_ACCOUNTS = new Set([
  'demo', 'garcon', 'me', 'private', 'project', 'someone', 'synthetic', 'test', 'u', 'user', 'you',
  // scripts/__tests__/cloudflare-tunnel.test.js quotes a Windows profile folder.
  "José's folder",
]);

// A home directory starts a path: not a home-like segment inside a longer one such as
// /fixture/home/.garcon, {{fixture1}}/home/tmp or ~/home/a, nor the rest of a drive path.
const START = String.raw`(?<![\w.~}$-])(?<!(?:^|\W)[A-Za-z]:)`;
// A name that ends the path may not contain a dot, so file names such as C:\Users\file.txt and
// template suffixes such as /home/garcon${suffix} are not names.
const BARE_NAME = String.raw`([^/\\\s"'\`<>|:*?.$,;()[\]{}]+)(?=$|[\s"\`,;:)\]}>]|'(?!\w))`;
const UNIX_HOME = new RegExp(String.raw`${START}\/(?:home|Users)\/(?:([^/\\\s"'\`<>|:*?]+)(?=\/)|${BARE_NAME})`, 'g');
// A Windows name may contain spaces and apostrophes when the separator after Users follows it.
const WINDOWS_HOME = new RegExp(
  String.raw`${START}[a-z]:(\\\\|\\|\/)users\1(?:([^\\/"\`<>|:*?\r\n]+)(?=\1)|${BARE_NAME})`, 'gi',
);
const TILDE_HOME = new RegExp(String.raw`${START}~([a-z_][\w.-]*)(?=\/)`, 'gi');

function homeDirectoryAccounts(text) {
  const names = (pattern, groups) => [...text.matchAll(pattern)]
    .map((match) => ({ index: match.index, name: groups.map((group) => match[group]).find(Boolean) }));
  return [...names(UNIX_HOME, [1, 2]), ...names(WINDOWS_HOME, [2, 3]), ...names(TILDE_HOME, [1])]
    .sort((left, right) => left.index - right.index)
    .map(({ name }) => name);
}

// Builds a Windows path at run time, so the test's own source names no home directory.
const windowsPath = (separator, ...parts) => parts.join(separator);

test('recognises home directories by their account name', () => {
  expect(homeDirectoryAccounts('/home/demo/x file:///home/me/y "/Users/you/z"')).toEqual(['demo', 'me', 'you']);
  expect(homeDirectoryAccounts(String.raw`C:\Users\u\x 'C:\\Users\\test\\y' D:/Users/user/z`))
    .toEqual(['u', 'test', 'user']);
  expect(homeDirectoryAccounts(String.raw`/fixture/home/.garcon/x {{fixture1}}/home/tmp/x ~/home/a/b ./home/a/b`)).toEqual([]);
  expect(homeDirectoryAccounts('/home/garcon${suffix} C:\\Users\\file.txt C:\\Users\\.default')).toEqual([]);
  expect(homeDirectoryAccounts(String.raw`/home/literal\name ~/.config/x ~1.2.3/ a~b/c ~~strike~~`)).toEqual([]);
  expect(homeDirectoryAccounts(String.raw`PATH=/usr/bin:/home/demo/bin`)).toEqual(['demo']);
  expect(homeDirectoryAccounts(String.raw`PATH=/home/demo:/usr/bin`)).toEqual(['demo']);
});

test('recognises bare, lowercase, tilde and spaced home directories', () => {
  expect(homeDirectoryAccounts('HOME=/home/demo')).toEqual(['demo']);
  expect(homeDirectoryAccounts('{"home": "/Users/me", "next": 1}')).toEqual(['me']);
  expect(homeDirectoryAccounts("file:///home/you, ('/home/u') [/home/test]")).toEqual(['you', 'u', 'test']);
  expect(homeDirectoryAccounts(String.raw`USERPROFILE=C:\Users\user`)).toEqual(['user']);
  expect(homeDirectoryAccounts(String.raw`c:\users\demo\x C:/users/me/y "d:\\USERS\\you"`)).toEqual(['demo', 'me', 'you']);
  expect(homeDirectoryAccounts('~demo/.config and ~me/x')).toEqual(['demo', 'me']);
  const spaced = windowsPath('\\', 'C:', 'Users', 'Demo Person', 'x');
  const apostrophe = windowsPath('\\\\', 'C:', 'Users', "O'Brien", 'y');
  expect(homeDirectoryAccounts(`${spaced} "${apostrophe}"`)).toEqual(['Demo Person', "O'Brien"]);
  // A name with spaces ends at the separator its path uses, not at a later path on the line.
  expect(homeDirectoryAccounts(`${windowsPath('\\', 'C:', 'Users', 'file.txt and later')} /tmp/x`)).toEqual([]);
});

test('tracked files name only synthetic home directories', () => {
  // git grep reads tracked files only, never ignored or untracked ones.
  const grep = Bun.spawnSync(
    ['git', 'grep', '-I', '-i', '-z', '-n', '-E', '-e', String.raw`/home/|/users/|users\\|~[a-z_]`],
    { cwd: root },
  );
  expect(grep.exitCode, grep.stderr.toString()).toBeLessThanOrEqual(1);
  const violations = [];
  for (const record of grep.stdout.toString().split('\n')) {
    const [file, line, ...content] = record.split('\0');
    if (!content.length) continue;
    for (const account of homeDirectoryAccounts(content.join('\0'))) {
      if (!SYNTHETIC_ACCOUNTS.has(account)) violations.push(`${file}:${line}: ${account}`);
    }
  }
  expect(
    violations,
    'Replace each real home directory with one under a synthetic account. When the match is already '
      + 'synthetic, or is not a home directory at all (a relative URL path, for example), add its name '
      + 'to SYNTHETIC_ACCOUNTS.',
  ).toEqual([]);
}, 30_000);

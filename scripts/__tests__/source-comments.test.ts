import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { COMMENT_POLICY, candidateFiles, commentViolations, isAllowed, sourceComments } from '../source-comment-checks.ts';

const root = resolve(import.meta.dir, '../..');

async function verdicts(file: string, source: string): Promise<[string, boolean][]> {
  return (await sourceComments(root, file, source)).map((comment) => [comment.raw.split('\n')[0]!, isAllowed(root, file, comment)]);
}

test('tracked sources carry no comments outside the policy', async () => {
  expect(await commentViolations(root, candidateFiles(root))).toEqual([]);
});

test('every policy header and exclusion still names tracked sources', async () => {
  const missing: string[] = [];
  for (const [file, reviewed] of Object.entries(COMMENT_POLICY.reviewedComments)) {
    const comments = await sourceComments(root, file, readFileSync(join(root, file), 'utf8'));
    for (const start of reviewed) {
      if (!comments.some((comment) => comment.text.trim().startsWith(start))) missing.push(`${file}: ${start}`);
    }
  }
  const tracked = Bun.spawnSync(['git', 'ls-files', '-z'], { cwd: root }).stdout.toString().split('\0');
  for (const prefix of Object.keys(COMMENT_POLICY.excludedPrefixes)) {
    if (!tracked.some((file) => file.startsWith(prefix))) missing.push(prefix);
  }
  expect(missing).toEqual([]);
});

test('finds script comments in every position but not inside strings, templates or regular expressions', async () => {
  const source = [
    "const url = 'https://example.test//path';",
    'const text = `a ${url} // b /* c */`;',
    'const pattern = /\\/\\/|\\/\\*/;',
    'try { run(); } catch { /* ignored */ }',
    'call(/* inline */);',
    'run(); // trailing',
    '/* last */',
  ].join('\n');
  expect(await verdicts('example.ts', source)).toEqual([
    ['/* ignored */', false],
    ['/* inline */', false],
    ['// trailing', false],
    ['/* last */', false],
  ]);
});

test('allows the directive comments the rule names', async () => {
  const source = [
    '/// <reference types="vite/client" />',
    '// @ts-expect-error The fixture omits the field.',
    '// eslint-disable-next-line no-console -- The script reports to the terminal.',
    '/* eslint-disable */',
    '// prettier-ignore',
    'const loaded = import(/* @vite-ignore */ url);',
  ].join('\n');
  expect((await verdicts('example.ts', source)).every(([, allowed]) => allowed)).toBe(true);
});

test('allows JSDoc type tags only as whole blocks in JavaScript that checkJs type-checks', async () => {
  const types = '/**\n * @typedef {{ id: number }} Choice\n * @param {Choice} choice\n */\nexport const choose = (choice) => choice;\n';
  expect(await verdicts('web/src/example.js', types)).toEqual([['/**', true]]);
  expect(await verdicts('native/src/example.js', types)).toEqual([['/**', false]]);
  expect(await verdicts('web/src/example.ts', types)).toEqual([['/**', false]]);
  expect(await verdicts('web/src/example.js', '/**\n * @typedef {object} Choice\n * @property {number} id\n */\n')).toEqual([['/**', false]]);
  expect(await verdicts('web/src/example.js', '/**\n * Describes the choice.\n * @type {number}\n */\nexport const choice = 1;\n')).toEqual([['/**', false]]);
});

test('allows a link comment only where the policy lists it', async () => {
  expect(await verdicts('example.ts', '// Works around https://github.com/example/project/issues/1.\n')).toEqual([
    ['// Works around https://github.com/example/project/issues/1.', false],
  ]);
});

test('finds Svelte script, template-expression, markup and style comments', async () => {
  const source = [
    '<script lang="ts">',
    '  // script',
    '  let open = $state(false);',
    '</script>',
    '<button onclick={() => {',
    '  // expression',
    '  open = true;',
    '}}>Open</button>',
    '<!-- markup -->',
    '<style>',
    '  /* style */',
    '</style>',
  ].join('\n');
  expect(await verdicts('Example.svelte', source)).toEqual([
    ['// script', false],
    ['// expression', false],
    ['<!-- markup -->', false],
    ['/* style */', false],
  ]);
});

test('allows a suppression rationale only directly before a svelte-ignore and with a durable reference', async () => {
  const suppressed = (rationale: string) => [
    `<!-- ${rationale} -->`,
    '<!-- eslint-disable-next-line svelte/no-unused-svelte-ignore -- The rule misses compiler warnings. -->',
    '<!-- svelte-ignore a11y_no_static_element_interactions -->',
    '<div onkeydown={() => {}}></div>',
  ].join('\n');
  expect(await verdicts('Example.svelte', suppressed('Delegates key handling. Covered by __tests__/Example.test.ts.'))).toEqual([
    ['<!-- Delegates key handling. Covered by __tests__/Example.test.ts. -->', true],
    ['<!-- eslint-disable-next-line svelte/no-unused-svelte-ignore -- The rule misses compiler warnings. -->', true],
    ['<!-- svelte-ignore a11y_no_static_element_interactions -->', true],
  ]);
  expect((await verdicts('Example.svelte', suppressed('Delegates key handling.')))[0]).toEqual([
    '<!-- Delegates key handling. -->', false,
  ]);
  expect(await verdicts('Example.svelte', '<!-- Covered by __tests__/Example.test.ts. -->\n<div></div>\n')).toEqual([
    ['<!-- Covered by __tests__/Example.test.ts. -->', false],
  ]);
});

test('allows a licence header only in the file the policy lists it for', async () => {
  const [file] = Object.keys(COMMENT_POLICY.reviewedComments).filter((name) => name.endsWith('.css'));
  const header = COMMENT_POLICY.reviewedComments[file!]![0]!;
  const source = `/*${header} */\n.rule { color: red; }\n/* note */\n`;
  expect(await verdicts(file!, source)).toEqual([[`/*${header} */`, true], ['/* note */', false]]);
  expect((await verdicts('web/src/other.css', source))[0]![1]).toBe(false);
});

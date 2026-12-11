import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve, win32 } from 'node:path';
import ts from 'typescript';
import { COMMENT_POLICY, candidateFiles, commentViolations, isAllowed, javaScriptProjectCheck, sourceComments } from '../source-comment-checks.ts';

const root = resolve(import.meta.dir, '../..');
const typedChoice = '/** @type {number} */\nexport const choice = 1;\n';

async function verdicts(file: string, source: string, project = root): Promise<[string, boolean][]> {
  return (await sourceComments(project, file, source)).map((comment) => [comment.raw.split('\n')[0]!, isAllowed(project, file, comment)]);
}

async function withProject(files: Record<string, string>, check: (project: string) => Promise<void>): Promise<void> {
  const project = mkdtempSync(join(tmpdir(), 'source-comment-project-'));
  try {
    for (const [file, source] of Object.entries(files)) {
      const path = join(project, file);
      mkdirSync(dirname(path), { recursive: true });
      writeFileSync(path, source);
    }
    await check(project);
  } finally {
    rmSync(project, { recursive: true, force: true });
  }
}

test('tracked sources carry no comments outside the policy', async () => {
  const candidates = candidateFiles(root);
  expect(candidates).toContain('scripts/source-comment-checks.ts');
  expect(await commentViolations(root, candidates)).toEqual([]);
});

test('refuses to report candidates when git grep fails', () => {
  const outside = mkdtempSync(join(tmpdir(), 'source-comments-'));
  try {
    expect(() => candidateFiles(outside)).toThrow('git grep exited with');
  } finally {
    rmSync(outside, { recursive: true, force: true });
  }
});

test('every policy header and exclusion still names tracked sources', async () => {
  const missing: string[] = [];
  for (const [file, reviewed] of Object.entries(COMMENT_POLICY.reviewedComments)) {
    const comments = await sourceComments(root, file, readFileSync(join(root, file), 'utf8'));
    for (const start of reviewed) {
      if (!comments.some((comment) => comment.text.trim().startsWith(start))) missing.push(`${file}: ${start}`);
    }
  }
  const listing = Bun.spawnSync(['git', 'ls-files', '-z'], { cwd: root });
  expect(listing.exitCode).toBe(0);
  const tracked = listing.stdout.toString().split('\0');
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
  await withProject({
    'web/tsconfig.json': '{"compilerOptions":{"checkJs":true},"include":["src"],"exclude":["src/excluded.js"]}',
    'web/src/example.js': types,
    'web/src/excluded.js': types,
    'web/outside.js': types,
    'native/src/example.js': types,
  }, async (project) => {
    expect(await verdicts('web/src/example.js', types, project)).toEqual([['/**', true]]);
    expect(await verdicts('web/src/excluded.js', types, project)).toEqual([['/**', false]]);
    expect(await verdicts('web/outside.js', types, project)).toEqual([['/**', false]]);
    expect(await verdicts('native/src/example.js', types, project)).toEqual([['/**', false]]);
    expect(await verdicts('web/src/example.ts', types, project)).toEqual([['/**', false]]);
    expect(await verdicts('web/src/example.js', '/**\n * @typedef {object} Choice\n * @property {number} id\n */\n', project)).toEqual([['/**', false]]);
    expect(await verdicts('web/src/example.js', '/**\n * Describes the choice.\n * @type {number}\n */\nexport const choice = 1;\n', project)).toEqual([['/**', false]]);
    expect(await verdicts('web/src/example.mjs', types, project)).toEqual([['/**', false]]);
    expect(await verdicts('web/src/example.js', '/** @type */\nexport const choice = 1;\n', project)).toEqual([['/** @type */', false]]);
    expect(await verdicts('web/src/example.js', '/** @param choice */\nexport const choose = (choice) => choice;\n', project)).toEqual([['/** @param choice */', false]]);
  });
});

test('honors an inherited checkJs setting and a local override', async () => {
  await withProject({
    'base.json': '{"compilerOptions":{"allowJs":true,"checkJs":true}}',
    'checked/tsconfig.json': '{"extends":"../base.json","include":["example.js"]}',
    'checked/example.js': typedChoice,
    'unchecked/tsconfig.json': '{"extends":"../base.json","compilerOptions":{"checkJs":false}}',
    'unchecked/example.js': typedChoice,
  }, async (project) => {
    expect(await verdicts('checked/example.js', typedChoice, project)).toEqual([['/** @type {number} */', true]]);
    expect(await verdicts('unchecked/example.js', typedChoice, project)).toEqual([['/** @type {number} */', false]]);
  });
});

test('refuses JSDoc in excluded JavaScript even when a checked root imports it', async () => {
  await withProject({
    'tsconfig.json': '{"compilerOptions":{"checkJs":true},"include":["src"],"exclude":["src/*.js"]}',
    'src/entry.ts': 'export { choice } from "./indirect.js";',
    'src/indirect.js': typedChoice,
    'src/unreferenced.js': typedChoice,
  }, async (project) => {
    expect(await verdicts('src/indirect.js', typedChoice, project)).toEqual([['/** @type {number} */', false]]);
    expect(await verdicts('src/unreferenced.js', typedChoice, project)).toEqual([['/** @type {number} */', false]]);
    expect(await commentViolations(project, ['src/indirect.js'])).toEqual([
      "src/indirect.js:1: /** @type {number} */ JSDoc type tags require a checkJs project root; add the file to the project's include (and remove any exclusion), or make it .ts.",
    ]);
  });
});

test('matches native Windows drive paths to canonical TypeScript paths', () => {
  const directory = 'C:/garcon/web';
  const source = `${directory}/choice.js`;
  const parsed = ts.parseJsonConfigFileContent({
    compilerOptions: { checkJs: true },
    files: ['choice.js'],
  }, { ...ts.sys, useCaseSensitiveFileNames: false }, directory);
  expect(parsed.errors).toEqual([]);
  expect(parsed.fileNames).toEqual([source]);
  const checks = javaScriptProjectCheck(parsed, false);
  expect(checks(win32.resolve(directory, 'choice.js'))).toBe(true);
  expect(checks(win32.resolve(directory, 'CHOICE.js'))).toBe(true);
  expect(checks(win32.resolve(directory, 'absent.js'))).toBe(false);
  expect(javaScriptProjectCheck(parsed, true)(win32.resolve(directory, 'CHOICE.js'))).toBe(false);
  expect(javaScriptProjectCheck({ ...parsed, options: { ...parsed.options, allowJs: false } })(source)).toBe(false);
});

test('gives locally configured JavaScript the same verdict with or without the generated SvelteKit base', async () => {
  const config = '{"extends":"$app/tsconfig","compilerOptions":{"checkJs":true},"include":["example.js"]}';
  await withProject({
    'synced/tsconfig.json': config,
    'synced/node_modules/$app/tsconfig.json': '{"compilerOptions":{"allowJs":true,"checkJs":true}}',
    'synced/example.js': typedChoice,
    'synced/excluded.js': typedChoice,
    'unsynced/tsconfig.json': config,
    'unsynced/example.js': typedChoice,
    'unsynced/excluded.js': typedChoice,
  }, async (project) => {
    for (const directory of ['synced', 'unsynced']) {
      expect(await verdicts(`${directory}/example.js`, typedChoice, project)).toEqual([['/** @type {number} */', true]]);
      expect(await verdicts(`${directory}/excluded.js`, typedChoice, project)).toEqual([['/** @type {number} */', false]]);
    }
  });
});

test('honors the real web checkJs project even before SvelteKit sync', async () => {
  expect(await verdicts('web/eslint.config.js', typedChoice)).toEqual([['/** @type {number} */', true]]);
});

test('reports configuration errors rather than silently disabling the JSDoc exception', async () => {
  await withProject({
    'inherited/tsconfig.json': '{"extends":"$app/tsconfig","include":["example.js"]}',
    'inherited/example.js': typedChoice,
    'inherited-files/tsconfig.json': '{"extends":"$app/tsconfig","compilerOptions":{"checkJs":true}}',
    'inherited-files/example.js': typedChoice,
    'invalid/tsconfig.json': '{"extends":"$app/tsconfig","compilerOptions":{"checkJs":true,"exampleInvalidOption":true},"include":["example.js"]}',
    'invalid/example.js': typedChoice,
    'other-base/tsconfig.json': '{"extends":"missing-config/tsconfig","compilerOptions":{"checkJs":true},"include":["example.js"]}',
    'other-base/example.js': typedChoice,
  }, async (project) => {
    await expect(verdicts('inherited/example.js', typedChoice, project)).rejects.toThrow("TS6053: File '$app/tsconfig' not found.");
    await expect(verdicts('inherited-files/example.js', typedChoice, project)).rejects.toThrow("TS6053: File '$app/tsconfig' not found.");
    await expect(verdicts('invalid/example.js', typedChoice, project)).rejects.toThrow("Unknown compiler option 'exampleInvalidOption'.");
    await expect(verdicts('other-base/example.js', typedChoice, project)).rejects.toThrow("TS6053: File 'missing-config/tsconfig' not found.");
  });
});

test('allows each directive only in the comment kinds and files where it has meaning', async () => {
  expect(await verdicts('example.ts', [
    '/*/ <reference types="vite/client" /> */',
    '// svelte-ignore a11y_no_static_element_interactions',
    '/* @ts-expect-error The fixture omits the field.',
    '   and continues with prose. */',
    'export const value = 1;',
  ].join('\n'))).toEqual([
    ['/*/ <reference types="vite/client" /> */', false],
    ['// svelte-ignore a11y_no_static_element_interactions', false],
    ['/* @ts-expect-error The fixture omits the field.', false],
  ]);
  expect(await verdicts('example.mts', '/// <reference types="vite/client" />\n')).toEqual([['/// <reference types="vite/client" />', false]]);
  expect(await verdicts('example.css', '/* eslint-disable */\n.rule { color: red; }\n')).toEqual([['/* eslint-disable */', false]]);
  expect(await verdicts('Example.svelte', '<script lang="ts">\n  // svelte-ignore state_referenced_locally\n  let open = $state(false);\n</script>\n<!-- svelte-ignore a11y_autofocus -->\n<input autofocus />\n')).toEqual([
    ['// svelte-ignore state_referenced_locally', true],
    ['<!-- svelte-ignore a11y_autofocus -->', true],
  ]);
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

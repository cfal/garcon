import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import {
  COVERAGE_COLUMNS,
  COVERAGE_STATUSES,
  countTests,
  isOriginalTestFile,
  listOriginalTestFiles,
  parseCoverageTable,
  reviewUnitCoverage,
} from '../unit-coverage.js';

const root = resolve(import.meta.dir, '../../../..');
const header = `| ${COVERAGE_COLUMNS.join(' | ')} |\n| --- | ---: | --- | --- |\n`;

test('counts each declaration once and leaves comments and other calls alone', () => {
  const source = [
    "import { describe, test } from 'bun:test';",
    "describe('group', () => {",
    "  test('one', () => {});",
    "  it.skip('two', async () => {});",
    "  test.each([1, 2])('row %s', (value) => {});",
    "  test.each`a|b${1}|${2}`('table', (row) => {});",
    "  describe('nested', () => test('three', () => {}));",
    "  // test('retired', () => {});",
    "  test('sees http://example.invalid', () => {}); // test('comment', () => {})",
    "  const latest = latestTest('not a test');",
    '});',
  ].join('\n');
  expect(countTests(source)).toBe(6);
  expect(countTests('')).toBe(0);
});

test('counts declarations, not words inside titles, strings, regular expressions or comments', () => {
  const source = [
    'test(`a launch is not cut off at it (${dialer} dials)`, async () => {});',
    'test("closes the reader and it (again)", () => {});',
    "test('reports a permission decision without retrying it`, async () => {});",
    'it.each([1, 2])("it (still one)", () => {});',
    'test(`nested ${`it ( inside a nested template`} title`, () => {});',
    "it('regex', () => { expect('it (').toMatch(/it \\(/); const ratio = width / it;",
    '// test("commented", () => {});',
    '/* it(`commented`, () => {}); */',
    "it('string with test( and it\\'( escaped', () => {});",
  ].join('\n');
  expect(countTests(source)).toBe(7);
  expect(countTests('const latest = latestTest("not a test"); return /test(/;')).toBe(0);
});

test('recognises only unit test files below the four original areas', () => {
  for (const file of [
    'cli/__tests__/args.test.ts', 'common/__tests__/json.test.js', 'server/__tests__/server.test.ts',
    'server/controller/ledger/__tests__/service.test.js', 'server-agents/codex/src/__tests__/index.test.ts',
    'integration-tests/none/spec.spec.tsx',
  ]) {
    expect(isOriginalTestFile(file)).toBe(!file.startsWith('integration-tests'));
  }
  for (const file of [
    'integration-tests/tests/server/tickets.test.ts', 'web/src/App.test.ts',
    'server/controller/ledger/service.test.ts', 'server/controller/__tests__/support.ts',
    'server-agents/codex/node_modules/@openai/codex/__tests__/x.test.ts', 'scripts/__tests__/x.test.js',
  ]) {
    expect(isOriginalTestFile(file)).toBe(false);
  }
});

test('reads the rows of a disposition table and names each malformed row', () => {
  const table = [
    '# Domain',
    '',
    header.trimEnd(),
    '| cli/__tests__/args.test.ts | 12 | tests | `args.rs`: `parses_flags` |',
    '| cli/__tests__/main.test.ts | 3 | suite | `garcon-cli` process cases |',
    '| cli/__tests__/retired.test.ts | 1 | not applicable | Superseded by `args.test.ts`. |',
    '| cli/__tests__/new.test.ts | 2 | unreviewed | |',
    '',
    'A paragraph, then a row that a merge left without its header.',
    '| cli/__tests__/ignored.test.ts | 1 | tests | outside the table |',
  ].join('\n');
  expect(parseCoverageTable(table)).toEqual({
    rows: [
      { file: 'cli/__tests__/args.test.ts', tests: 12, status: 'tests', coverage: '`args.rs`: `parses_flags`', line: 5 },
      { file: 'cli/__tests__/main.test.ts', tests: 3, status: 'suite', coverage: '`garcon-cli` process cases', line: 6 },
      { file: 'cli/__tests__/retired.test.ts', tests: 1, status: 'not applicable', coverage: 'Superseded by `args.test.ts`.', line: 7 },
      { file: 'cli/__tests__/new.test.ts', tests: 2, status: 'unreviewed', coverage: '', line: 8 },
      { file: 'cli/__tests__/ignored.test.ts', tests: 1, status: 'tests', coverage: 'outside the table', line: 11 },
    ],
    problems: ['line 11: row outside a table with the columns "Original file | Tests | Status | Coverage"'],
  });
  const malformed = [
    header.trimEnd(),
    '| cli/__tests__/a.test.ts | 1 | covered | no such status |',
    '| cli/__tests__/b.test.ts | many | tests | not a number |',
    '| cli/__tests__/c.test.ts | 1 | tests | |',
    '| cli/__tests__/d.test.ts | 1 | not applicable | |',
    '| web/src/x.test.ts | 1 | tests | not an original file |',
    '| cli/__tests__/e.test.ts | 1 | tests | one column too many | x |',
    '| cli/__tests__/c.test.ts | 1 | tests |',
    '| cli/__tests__/f.test.ts | 1 |',
  ].join('\n');
  const statuses = COVERAGE_STATUSES.join(', ');
  expect(parseCoverageTable(malformed).problems).toEqual([
    `line 3: "cli/__tests__/a.test.ts" has status "covered", expected one of ${statuses}`,
    'line 4: "cli/__tests__/b.test.ts" declares "many" tests, which is not a whole number',
    'line 5: "cli/__tests__/c.test.ts" is "tests" without naming what covers it or why it does not apply',
    'line 6: "cli/__tests__/d.test.ts" is "not applicable" without naming what covers it or why it does not apply',
    'line 7: "web/src/x.test.ts" is not an original unit test file',
    'line 8: expected 4 columns, found 5',
    'line 9: expected 4 columns, found 3',
    'line 10: expected 4 columns, found 2',
  ]);
  const shortSeparator = ['| Original file | Tests | Status | Coverage |', '| --- | ---: | --- |', '| cli/__tests__/c.test.ts | 1 | tests | `c.rs` |'].join('\n');
  expect(parseCoverageTable(shortSeparator)).toEqual({
    rows: [{ file: 'cli/__tests__/c.test.ts', tests: 1, status: 'tests', coverage: '`c.rs`', line: 3 }],
    problems: [
      'line 2: row outside a table with the columns "Original file | Tests | Status | Coverage"',
      'line 2: expected 4 columns, found 3',
      'line 3: row outside a table with the columns "Original file | Tests | Status | Coverage"',
    ],
  });
  expect(parseCoverageTable('# No table\n').problems).toHaveLength(1);
});

test('fails on a missing, duplicated, stale or miscounted row and summarises each domain', () => {
  const fixture = mkdtempSync(join(tmpdir(), 'unit-coverage-'));
  const write = (path: string, content: string) => {
    mkdirSync(join(fixture, path, '..'), { recursive: true });
    writeFileSync(join(fixture, path), content);
  };
  const row = (file: string, tests: number, status: string, coverage: string) =>
    `| ${file} | ${tests} | ${status} | ${coverage} |\n`;
  try {
    write('cli/__tests__/args.test.ts', "test('a', () => {});\ntest('b', () => {});\n");
    write('common/__tests__/json.test.js', "test('a', () => {});\n");
    write('common/__tests__/leftover.test.js', "test('a', () => {});\n");
    write('rust/garcon-cli/tests/unit-coverage.md', header
      + row('cli/__tests__/args.test.ts', 2, 'tests', '`args.rs`: `a`, `b`')
      + row('common/__tests__/json.test.js', 1, 'suite', '`json` cases'));
    write('rust/garcon-contract/tests/unit-coverage.md', header
      + row('common/__tests__/json.test.js', 3, 'unreviewed', '')
      + row('common/__tests__/retired.test.js', 1, 'not applicable', 'Removed upstream.'));
    write('server/__tests__/unrowed.test.ts', "test('a', () => {});\n");
    expect(listOriginalTestFiles(fixture)).toEqual([
      'cli/__tests__/args.test.ts',
      'common/__tests__/json.test.js',
      'common/__tests__/leftover.test.js',
      'server/__tests__/unrowed.test.ts',
    ]);
    const review = reviewUnitCoverage(fixture);
    expect(review.problems).toEqual([
      'rust/garcon-contract/tests/unit-coverage.md:3: "common/__tests__/json.test.js" already has a row in rust/garcon-cli/tests/unit-coverage.md',
      'rust/garcon-contract/tests/unit-coverage.md:4: "common/__tests__/retired.test.js" does not exist',
      'no row for common/__tests__/leftover.test.js (1 test)',
      'no row for server/__tests__/unrowed.test.ts (1 test)',
    ]);
    expect(review.domains).toEqual([
      { table: 'rust/garcon-cli/tests/unit-coverage.md', files: 2, tests: 3, unreviewed: 0, notApplicable: 0 },
      { table: 'rust/garcon-contract/tests/unit-coverage.md', files: 0, tests: 0, unreviewed: 0, notApplicable: 0 },
    ]);
    expect([review.files, review.tests]).toEqual([4, 5]);

    write('rust/garcon-cli/tests/unit-coverage.md', header
      + row('cli/__tests__/args.test.ts', 1, 'tests', '`args.rs`: `a`')
      + row('common/__tests__/json.test.js', 1, 'unreviewed', '')
      + row('common/__tests__/leftover.test.js', 1, 'not applicable', 'Bun only.'));
    write('rust/garcon-contract/tests/unit-coverage.md', header
      + row('server/__tests__/unrowed.test.ts', 1, 'recording', '`cases/unrowed`: 4 cases'));
    const complete = reviewUnitCoverage(fixture);
    expect(complete.problems).toEqual(['rust/garcon-cli/tests/unit-coverage.md:3: "cli/__tests__/args.test.ts" declares 2 tests, the row says 1']);
    write('rust/garcon-cli/tests/unit-coverage.md', header
      + row('cli/__tests__/args.test.ts', 2, 'tests', '`args.rs`: `a`, `b`')
      + row('common/__tests__/json.test.js', 1, 'unreviewed', '')
      + row('common/__tests__/leftover.test.js', 1, 'not applicable', 'Bun only.'));
    const settled = reviewUnitCoverage(fixture);
    expect(settled.problems).toEqual([]);
    expect(settled.domains).toEqual([
      { table: 'rust/garcon-cli/tests/unit-coverage.md', files: 3, tests: 4, unreviewed: 1, notApplicable: 1 },
      { table: 'rust/garcon-contract/tests/unit-coverage.md', files: 1, tests: 1, unreviewed: 0, notApplicable: 0 },
    ]);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test('fails when a merge leaves a file twice in one table, reviewed or not', () => {
  const fixture = mkdtempSync(join(tmpdir(), 'unit-coverage-'));
  const table = 'rust/garcon-cli/tests/unit-coverage.md';
  const row = (status: string, coverage: string) => `| cli/__tests__/args.test.ts | 1 | ${status} | ${coverage} |\n`;
  const write = (content: string) => {
    for (const dir of ['cli/__tests__', 'rust/garcon-cli/tests']) mkdirSync(join(fixture, dir), { recursive: true });
    writeFileSync(join(fixture, 'cli/__tests__/args.test.ts'), "test('a', () => {});\n");
    writeFileSync(join(fixture, table), content);
  };
  try {
    // A conflicting merge keeps the blank table above the reviewed one.
    write(header + row('unreviewed', '') + '\n' + header + row('tests', '`args.rs`: `a`'));
    expect(reviewUnitCoverage(fixture).problems).toEqual([
      `${table}:7: "cli/__tests__/args.test.ts" already has a row in ${table}`,
    ]);
    expect(reviewUnitCoverage(fixture).domains).toEqual([
      { table, files: 1, tests: 1, unreviewed: 1, notApplicable: 0 },
    ]);
    // A merge can also keep the second copy without its header.
    write(header + row('unreviewed', '') + '\n' + row('tests', '`args.rs`: `a`'));
    expect(reviewUnitCoverage(fixture).problems).toEqual([
      `${table}: line 5: row outside a table with the columns "Original file | Tests | Status | Coverage"`,
      `${table}:5: "cli/__tests__/args.test.ts" already has a row in ${table}`,
    ]);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test('every original unit test file has exactly one disposition row', () => {
  const review = reviewUnitCoverage(root);
  for (const domain of review.domains) {
    console.log(`${domain.table}: ${domain.files} files, ${domain.tests} tests, ${domain.unreviewed} unreviewed, ${domain.notApplicable} not applicable`);
  }
  console.log(`${review.files} files, ${review.tests} tests, ${review.domains.length} tables`);
  expect(review.problems).toEqual([]);
});

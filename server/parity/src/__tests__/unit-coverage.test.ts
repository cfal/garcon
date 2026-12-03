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
const row = (file: string, tests: number, status: string, coverage: string) =>
  `| ${file} | ${tests} | ${status} | ${coverage} |\n`;
const noPartial = { partialFiles: 0, partialTests: 0 };

function writeFixture(root: string, path: string, content: string) {
  mkdirSync(join(root, path, '..'), { recursive: true });
  writeFileSync(join(root, path), content);
}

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
    'server/legacy/cli/__tests__/args.test.ts', 'common/__tests__/json.test.js', 'server/legacy/server/__tests__/server.test.ts',
    'server/legacy/server/controller/ledger/__tests__/service.test.js', 'server/legacy/server-agents/codex/src/__tests__/index.test.ts',
    'integration-tests/none/spec.spec.tsx',
  ]) {
    expect(isOriginalTestFile(file)).toBe(!file.startsWith('integration-tests'));
  }
  for (const file of [
    'integration-tests/tests/server/tickets.test.ts', 'web/src/App.test.ts',
    'server/legacy/server/controller/ledger/service.test.ts', 'server/legacy/server/controller/__tests__/support.ts',
    'server/legacy/server-agents/codex/node_modules/@openai/codex/__tests__/x.test.ts', 'scripts/__tests__/x.test.js',
  ]) {
    expect(isOriginalTestFile(file)).toBe(false);
  }
});

test('reads the rows of a disposition table and names each malformed row', () => {
  const table = [
    '# Domain',
    '',
    header.trimEnd(),
    '| server/legacy/cli/__tests__/args.test.ts | 12 | tests | `args.rs`: `parses_flags` |',
    '| server/legacy/cli/__tests__/main.test.ts | 3 | suite | `garcon-cli` process cases |',
    '| server/legacy/cli/__tests__/retired.test.ts | 1 | not applicable | Superseded by `args.test.ts`. |',
    '| server/legacy/cli/__tests__/new.test.ts | 2 | unreviewed | |',
    '',
    'A paragraph, then a row that a merge left without its header.',
    '| server/legacy/cli/__tests__/ignored.test.ts | 1 | tests | outside the table |',
  ].join('\n');
  expect(parseCoverageTable(table)).toEqual({
    rows: [
      { file: 'server/legacy/cli/__tests__/args.test.ts', tests: 12, status: 'tests', coverage: '`args.rs`: `parses_flags`', line: 5 },
      { file: 'server/legacy/cli/__tests__/main.test.ts', tests: 3, status: 'suite', coverage: '`garcon-cli` process cases', line: 6 },
      { file: 'server/legacy/cli/__tests__/retired.test.ts', tests: 1, status: 'not applicable', coverage: 'Superseded by `args.test.ts`.', line: 7 },
      { file: 'server/legacy/cli/__tests__/new.test.ts', tests: 2, status: 'unreviewed', coverage: '', line: 8 },
      { file: 'server/legacy/cli/__tests__/ignored.test.ts', tests: 1, status: 'tests', coverage: 'outside the table', line: 11 },
    ],
    problems: ['line 11: row outside a table with the columns "Original file | Tests | Status | Coverage"'],
  });
  const malformed = [
    header.trimEnd(),
    '| server/legacy/cli/__tests__/a.test.ts | 1 | covered | no such status |',
    '| server/legacy/cli/__tests__/b.test.ts | many | tests | not a number |',
    '| server/legacy/cli/__tests__/c.test.ts | 1 | tests | |',
    '| server/legacy/cli/__tests__/d.test.ts | 1 | not applicable | |',
    '| web/src/x.test.ts | 1 | tests | not an original file |',
    '| server/legacy/cli/__tests__/e.test.ts | 1 | tests | one column too many | x |',
    '| server/legacy/cli/__tests__/c.test.ts | 1 | tests |',
    '| server/legacy/cli/__tests__/f.test.ts | 1 |',
  ].join('\n');
  const statuses = COVERAGE_STATUSES.join(', ');
  expect(parseCoverageTable(malformed).problems).toEqual([
    `line 3: "server/legacy/cli/__tests__/a.test.ts" has status "covered", expected one of ${statuses}`,
    'line 4: "server/legacy/cli/__tests__/b.test.ts" declares "many" tests, which is not a whole number',
    'line 5: "server/legacy/cli/__tests__/c.test.ts" is "tests" without naming what covers it or why it does not apply',
    'line 6: "server/legacy/cli/__tests__/d.test.ts" is "not applicable" without naming what covers it or why it does not apply',
    'line 7: "web/src/x.test.ts" is not an original unit test file',
    'line 8: expected 4 columns, found 5',
    'line 9: expected 4 columns, found 3',
    'line 10: expected 4 columns, found 2',
  ]);
  const shortSeparator = ['| Original file | Tests | Status | Coverage |', '| --- | ---: | --- |', '| server/legacy/cli/__tests__/c.test.ts | 1 | tests | `c.rs` |'].join('\n');
  expect(parseCoverageTable(shortSeparator)).toEqual({
    rows: [{ file: 'server/legacy/cli/__tests__/c.test.ts', tests: 1, status: 'tests', coverage: '`c.rs`', line: 3 }],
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
  const write = (path: string, content: string) => writeFixture(fixture, path, content);
  try {
    write('server/crates/garcon-cli/tests/args.rs', '#[test]\nfn a() {}\n#[test]\nfn b() {}\n');
    write('server/legacy/cli/__tests__/args.test.ts', "test('a', () => {});\ntest('b', () => {});\n");
    write('common/__tests__/json.test.js', "test('a', () => {});\n");
    write('common/__tests__/leftover.test.js', "test('a', () => {});\n");
    write('server/crates/garcon-cli/tests/unit-coverage.md', header
      + row('server/legacy/cli/__tests__/args.test.ts', 2, 'tests', '`args.rs`: `a`, `b`')
      + row('common/__tests__/json.test.js', 1, 'suite', '`json` cases'));
    write('server/crates/garcon-contract/tests/unit-coverage.md', header
      + row('common/__tests__/json.test.js', 3, 'unreviewed', '')
      + row('common/__tests__/retired.test.js', 1, 'not applicable', 'Removed upstream.'));
    write('server/legacy/server/__tests__/unrowed.test.ts', "test('a', () => {});\n");
    expect(listOriginalTestFiles(fixture)).toEqual([
      'common/__tests__/json.test.js',
      'common/__tests__/leftover.test.js',
      'server/legacy/cli/__tests__/args.test.ts',
      'server/legacy/server/__tests__/unrowed.test.ts',
    ]);
    const review = reviewUnitCoverage(fixture);
    expect(review.problems).toEqual([
      'server/crates/garcon-contract/tests/unit-coverage.md:3: "common/__tests__/json.test.js" already has a row in server/crates/garcon-cli/tests/unit-coverage.md',
      'server/crates/garcon-contract/tests/unit-coverage.md:4: "common/__tests__/retired.test.js" does not exist',
      'no row for common/__tests__/leftover.test.js (1 test)',
      'no row for server/legacy/server/__tests__/unrowed.test.ts (1 test)',
    ]);
    expect(review.domains).toEqual([
      { table: 'server/crates/garcon-cli/tests/unit-coverage.md', files: 2, tests: 3, ...noPartial, unreviewed: 0, notApplicable: 0 },
      { table: 'server/crates/garcon-contract/tests/unit-coverage.md', files: 0, tests: 0, ...noPartial, unreviewed: 0, notApplicable: 0 },
    ]);
    expect([review.files, review.tests]).toEqual([4, 5]);

    write('server/crates/garcon-cli/tests/unit-coverage.md', header
      + row('server/legacy/cli/__tests__/args.test.ts', 1, 'tests', '`args.rs`: `a`')
      + row('common/__tests__/json.test.js', 1, 'unreviewed', '')
      + row('common/__tests__/leftover.test.js', 1, 'not applicable', 'Bun only.'));
    write('server/crates/garcon-contract/tests/unit-coverage.md', header
      + row('server/legacy/server/__tests__/unrowed.test.ts', 1, 'recording', '`cases/unrowed`: 4 cases'));
    const complete = reviewUnitCoverage(fixture);
    expect(complete.problems).toEqual(['server/crates/garcon-cli/tests/unit-coverage.md:3: "server/legacy/cli/__tests__/args.test.ts" declares 2 tests, the row says 1']);
    write('server/crates/garcon-cli/tests/unit-coverage.md', header
      + row('server/legacy/cli/__tests__/args.test.ts', 2, 'tests', '`args.rs`: `a`, `b`')
      + row('common/__tests__/json.test.js', 1, 'unreviewed', '')
      + row('common/__tests__/leftover.test.js', 1, 'not applicable', 'Bun only.'));
    const settled = reviewUnitCoverage(fixture);
    expect(settled.problems).toEqual([]);
    expect(settled.domains).toEqual([
      { table: 'server/crates/garcon-cli/tests/unit-coverage.md', files: 3, tests: 4, ...noPartial, unreviewed: 1, notApplicable: 1 },
      { table: 'server/crates/garcon-contract/tests/unit-coverage.md', files: 1, tests: 1, ...noPartial, unreviewed: 0, notApplicable: 0 },
    ]);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test('fails when a merge leaves a file twice in one table, reviewed or not', () => {
  const fixture = mkdtempSync(join(tmpdir(), 'unit-coverage-'));
  const table = 'server/crates/garcon-cli/tests/unit-coverage.md';
  const row = (status: string, coverage: string) => `| server/legacy/cli/__tests__/args.test.ts | 1 | ${status} | ${coverage} |\n`;
  const write = (content: string) => {
    for (const dir of ['server/legacy/cli/__tests__', 'server/crates/garcon-cli/tests']) mkdirSync(join(fixture, dir), { recursive: true });
    writeFileSync(join(fixture, 'server/legacy/cli/__tests__/args.test.ts'), "test('a', () => {});\n");
    writeFileSync(join(fixture, table), content);
  };
  try {
    // A conflicting merge keeps the blank table above the reviewed one.
    write(header + row('unreviewed', '') + '\n' + header + row('tests', '`args.rs`: `a`'));
    expect(reviewUnitCoverage(fixture).problems).toEqual([
      `${table}:7: "server/legacy/cli/__tests__/args.test.ts" already has a row in ${table}`,
    ]);
    expect(reviewUnitCoverage(fixture).domains).toEqual([
      { table, files: 1, tests: 1, ...noPartial, unreviewed: 1, notApplicable: 0 },
    ]);
    // A merge can also keep the second copy without its header.
    write(header + row('unreviewed', '') + '\n' + row('tests', '`args.rs`: `a`'));
    expect(reviewUnitCoverage(fixture).problems).toEqual([
      `${table}: line 5: row outside a table with the columns "Original file | Tests | Status | Coverage"`,
      `${table}:5: "server/legacy/cli/__tests__/args.test.ts" already has a row in ${table}`,
    ]);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test('requires a partial status for a known coverage gap and tallies partial declarations', () => {
  const fixture = mkdtempSync(join(tmpdir(), 'unit-coverage-'));
  const table = 'server/crates/garcon-cli/tests/unit-coverage.md';
  const file = 'server/legacy/cli/__tests__/args.test.ts';
  try {
    writeFixture(fixture, file, "test('a', () => {});\ntest('b', () => {});");
    for (const coverage of [
      'Missing: malformed arguments.', 'Has a replay. Partial coverage of writes.',
      'Not traced to a Rust test: a declined write.', 'The nearest test uses a successful write.',
      'Not every original cancellation permutation is represented.', 'Not all original repairs are isolated.',
      'The original cases are not all named.', 'The captured calls do not cover every original title.',
      'No exact counterpart for a successful read after a held SQLite lock is released.',
      'The original mutation assertion has no exact Rust counterpart.',
      'Direct service arguments are not pinned.', 'The original fallback matrix is not exercised together.',
    ]) {
      for (const status of ['tests', 'recording', 'suite']) {
        expect(parseCoverageTable(header + row(file, 2, status, coverage)).problems).toEqual([
          `line 3: "${file}" admits a coverage gap; use "partial" instead of "${status}"`,
        ]);
      }
      expect(parseCoverageTable(header + row(file, 2, 'unreviewed', coverage)).problems).toEqual([]);
    }
    expect(parseCoverageTable(header + row(file, 2, 'tests', 'Covers partial writes and `Missing: argument`.')).problems).toEqual([]);
    writeFixture(fixture, table, header + row(file, 2, 'partial', 'Covers valid inputs. Missing: malformed arguments.'));
    const review = reviewUnitCoverage(fixture);
    expect(review.problems).toEqual([]);
    expect(review).toMatchObject({ files: 1, tests: 2, partialFiles: 1, partialTests: 2 });
    expect(review.domains).toEqual([
      { table, files: 1, tests: 2, partialFiles: 1, partialTests: 2, unreviewed: 0, notApplicable: 0 },
    ]);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test('resolves every Rust and suite citation, rejecting missing files, non-tests and unregistered drivers', () => {
  const fixture = mkdtempSync(join(tmpdir(), 'unit-coverage-'));
  const table = 'server/crates/garcon-cli/tests/unit-coverage.md';
  const file = 'server/legacy/cli/__tests__/args.test.ts';
  const write = (path: string, content: string) => writeFixture(fixture, path, content);
  try {
    write(file, "test('a', () => {});");
    write('server/crates/garcon-cli/src/args.rs', '#[tokio::test(start_paused = true)]\nasync fn test_arguments() {}\nfn helper() {}');
    write('server/crates/garcon-server/tests/remote_client/cases.rs', 'remote_fault_test! {\n#[exclusive]\nasync fn remote_call() {}\n}');
    write('integration-tests/tests/server/valid.test.ts', '');
    write('integration-tests/tests/sacs/drivers.ts', [
      "const registered: SacsDriverFactory = { id: 'registered' };",
      "const notInRoster = directDriver('not-in-roster');",
      'const allSacsScriptedDriverFactories = [',
      '  registered,',
      '];',
    ].join('\n'));
    const valid = '`src/args.rs::test_arguments`, `garcon-server/tests/remote_client/cases.rs::remote_call`, '
      + '`integration-tests/tests/server/valid.test.ts`, `valid*.test.ts` with driver `registered`.';
    write(table, header + row(file, 1, 'tests', valid));
    expect(reviewUnitCoverage(fixture).problems).toEqual([]);

    write(table, header + row(file, 1, 'partial', [
      valid,
      '`server/crates/garcon-cli/src/stale.rs`, `src/args.rs::helper`, `src/args.rs::absent`.',
      '`integration-tests/tests/server/absent.test.ts`, `absent*.test.ts` with driver `not-in-roster`.',
    ].join(' ')));
    expect(reviewUnitCoverage(fixture).problems).toEqual([
      `${table}:3: "${file}" cites a nonexistent Rust file: server/crates/garcon-cli/src/stale.rs`,
      `${table}:3: "${file}" cites a nonexistent Rust test: src/args.rs::helper`,
      `${table}:3: "${file}" cites a nonexistent Rust test: src/args.rs::absent`,
      `${table}:3: "${file}" cites a nonexistent suite file: integration-tests/tests/server/absent.test.ts`,
      `${table}:3: "${file}" cites a nonexistent suite file: absent*.test.ts`,
      `${table}:3: "${file}" cites an unregistered SACS driver: not-in-roster`,
    ]);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test('accepts only named, reasoned per-title exemptions and still reports other gaps', () => {
  const file = 'server/legacy/cli/__tests__/args.test.ts';
  const injection = 'Not applicable: injection-only `reads corrupt settings after startup` [reason: Missing files are rejected before startup].';
  const dead = 'Not applicable: no production caller `runs the legacy helper` [reason: All production callers were removed].';
  const javascript = 'Not applicable: unit stays JavaScript `loads the shipped plugin` [reason: `server/legacy/cli/plugin.mjs`; `server/legacy/cli/__tests__/args.test.ts`].';
  expect(parseCoverageTable(header + row(file, 3, 'tests', `${injection} ${dead} ${javascript}`)).problems).toEqual([]);
  expect(parseCoverageTable(header + row(file, 3, 'tests', `${injection} Missing: a different reachable title.`)).problems).toEqual([
    `line 3: "${file}" admits a coverage gap; use "partial" instead of "tests"`,
  ]);
  for (const malformed of [
    'Not applicable: injection-only `title`',
    'Not applicable: no production caller `title` [reason: ]',
    'Not applicable: injection-only ` ` [reason: verified]',
    'Not applicable: unit stays JavaScript `title` [reason: a file still tests it]',
    'Not applicable: unit stays JavaScript `title` [reason: `server/legacy/cli/plugin.mjs`; `docs/plugin.md`]',
    'Not applicable: unsupported kind `title` [reason: has no replacement]',
    'Not applicable: `title`; informal reason',
  ]) {
    expect(parseCoverageTable(header + row(file, 1, 'tests', malformed)).problems).toEqual([
      `line 3: "${file}" has an invalid per-title exemption; use "Not applicable: KIND \`TITLE\` [reason: EVIDENCE]"`,
    ]);
  }
  expect(parseCoverageTable(header + row(file, 1, 'not applicable', 'The whole file exercises the Bun worker packager.')).problems).toEqual([]);
});

test('checks the shipped JavaScript asset and the original test in a title exemption', () => {
  const fixture = mkdtempSync(join(tmpdir(), 'unit-coverage-'));
  const table = 'server/crates/garcon-cli/tests/unit-coverage.md';
  const file = 'server/legacy/cli/__tests__/args.test.ts';
  const asset = 'server/legacy/cli/plugin.mjs';
  const exemption = (test: string) => row(file, 1, 'tests',
    `Not applicable: unit stays JavaScript \`runs the hook\` [reason: \`${asset}\`; \`${test}\`].`);
  try {
    writeFixture(fixture, file, "test('runs the hook', () => {});");
    writeFixture(fixture, table, header + exemption('server/legacy/cli/__tests__/dead.test.ts'));
    expect(reviewUnitCoverage(fixture).problems).toEqual([
      `${table}:3: "${file}" cites a nonexistent shipped JavaScript asset: ${asset}`,
      `${table}:3: "${file}" cites a nonexistent original JavaScript test file: server/legacy/cli/__tests__/dead.test.ts`,
    ]);
    writeFixture(fixture, asset, 'export {};');
    writeFixture(fixture, table, header + exemption(file));
    expect(reviewUnitCoverage(fixture).problems).toEqual([]);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test('requires a Rust type and an untyped entry disposition for unrepresentable input', () => {
  const file = 'server/legacy/cli/__tests__/args.test.ts';
  const exemption = (evidence: string) => header + row(file, 1, 'tests',
    `Not applicable: input not representable \`handles a short identity\` [reason: ${evidence}].`);
  expect(parseCoverageTable(exemption('`fn accept_id(id: [u8; 16])`; no untyped entry')).problems).toEqual([]);
  expect(parseCoverageTable(exemption('`AgentId`; `src/lib.rs::rejects_unknown_agent_id`')).problems).toEqual([]);
  for (const evidence of [
    '`AgentId`',
    '; no untyped entry',
    '`AgentId`; no boundary',
    '`AgentId`; `src/lib.rs`',
    '`AgentId`; `rejects_unknown_agent_id`',
  ]) {
    expect(parseCoverageTable(exemption(evidence)).problems).toEqual([
      `line 3: "${file}" has an invalid per-title exemption; use "Not applicable: KIND \`TITLE\` [reason: EVIDENCE]"`,
    ]);
  }
});

test('resolves the untyped entry test for unrepresentable input', () => {
  const fixture = mkdtempSync(join(tmpdir(), 'unit-coverage-'));
  const table = 'server/crates/garcon-cli/tests/unit-coverage.md';
  const file = 'server/legacy/cli/__tests__/args.test.ts';
  const exemption = 'Not applicable: input not representable `handles a null ID` [reason: `ChatId`; `src/lib.rs::rejects_null_id`].';
  try {
    writeFixture(fixture, file, "test('handles a null ID', () => {});");
    writeFixture(fixture, table, header + row(file, 1, 'tests', exemption));
    expect(reviewUnitCoverage(fixture).problems).toEqual([
      `${table}:3: "${file}" cites a nonexistent Rust file: src/lib.rs`,
    ]);
    writeFixture(fixture, 'server/crates/garcon-cli/src/lib.rs', 'fn rejects_null_id() {}\n');
    expect(reviewUnitCoverage(fixture).problems).toEqual([
      `${table}:3: "${file}" cites a nonexistent Rust test: src/lib.rs::rejects_null_id`,
    ]);
    writeFixture(fixture, 'server/crates/garcon-cli/src/lib.rs', '#[test]\nfn rejects_null_id() {}\n');
    expect(reviewUnitCoverage(fixture).problems).toEqual([]);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

test('preserves local suffix priority and finds named macro tests and suite wildcards', () => {
  const fixture = mkdtempSync(join(tmpdir(), 'unit-coverage-'));
  const original = 'server/legacy/cli/__tests__/args.test.ts';
  const table = 'server/crates/garcon-cli/tests/unit-coverage.md';
  try {
    writeFixture(fixture, original, "test('a', () => {});");
    writeFixture(fixture, 'server/crates/garcon-cli/src/wires/peer.rs', '#[test]\nfn local_peer() {}\n'
      + 'remote_fault_test! {\n#[exclusive]\nasync fn dropped_peer() {}\n}\n');
    writeFixture(fixture, 'server/crates/garcon-http/src/wires/peer.rs', '#[test]\nfn foreign_peer() {}\n');
    writeFixture(fixture, 'integration-tests/tests/server/peer-smoke.test.ts', '');
    writeFixture(fixture, table, header + row(original, 1, 'tests',
      '`wires/peer.rs::nested::local_peer`, `wires/peer.rs::dropped_peer`, `peer-*.test.ts`.'));
    expect(reviewUnitCoverage(fixture).problems).toEqual([]);
    writeFixture(fixture, table, header + row(original, 1, 'tests', '`wires/peer.rs::foreign_peer`.'));
    expect(reviewUnitCoverage(fixture).problems).toEqual([
      `${table}:3: "${original}" cites a nonexistent Rust test: wires/peer.rs::foreign_peer`,
    ]);
  } finally {
    rmSync(fixture, { recursive: true, force: true });
  }
});

// The full tree's file reads can wait behind other jobs on the shared VM.
test('every original unit test file has exactly one disposition row', () => {
  const review = reviewUnitCoverage(root);
  for (const domain of review.domains) {
    console.log(`${domain.table}: ${domain.files} files, ${domain.tests} tests, ${domain.partialFiles} partial files (${domain.partialTests} tests), ${domain.unreviewed} unreviewed, ${domain.notApplicable} not applicable`);
  }
  console.log(`${review.files} files, ${review.tests} tests, ${review.domains.length} tables; ${review.partialFiles} partial files (${review.partialTests} tests)`);
  expect(review.problems).toEqual([]);
}, 20_000);

// Dispositions for every original unit test file: the Rust tests, recording or
// suite that covers it, or why none applies. See rust/README.md,
// "Unit coverage dispositions".

import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

export const ORIGINAL_AREAS = ['server', 'server-agents', 'common', 'cli'] as const;
export const ORIGINAL_TEST_GLOB = '**/__tests__/*.{test,spec}.{js,jsx,mjs,cjs,ts,tsx}';
export const COVERAGE_TABLE_GLOB = '*/tests/unit-coverage.md';
export const COVERAGE_COLUMNS = ['Original file', 'Tests', 'Status', 'Coverage'];
export const COVERAGE_STATUSES = ['tests', 'recording', 'suite', 'not applicable', 'unreviewed'] as const;
export type CoverageStatus = (typeof COVERAGE_STATUSES)[number];

export interface CoverageRow {
  file: string;
  tests: number;
  status: CoverageStatus;
  coverage: string;
}

export interface CoverageDomain {
  table: string;
  files: number;
  tests: number;
  unreviewed: number;
  notApplicable: number;
}

export interface CoverageReview {
  /** Each entry names the file or table row it is about. */
  problems: string[];
  domains: CoverageDomain[];
  files: number;
  tests: number;
}

const DECLARATION = /(?:^|[^\w$.])(?:test|it)(?:\.[a-zA-Z]+)*\s*(?:\(|`)/g;

/** Counts declared tests once per declaration; a parameterised table counts once. */
export function countTests(source: string): number {
  return source.split('\n').reduce(
    (count, line) => count + (line.replace(/\/\/.*$/, '').match(DECLARATION)?.length ?? 0),
    0,
  );
}

export function isOriginalTestFile(file: string): boolean {
  return !file.includes('node_modules/')
    && ORIGINAL_AREAS.some((area) => new Bun.Glob(`${area}/${ORIGINAL_TEST_GLOB}`).match(file));
}

function scan(cwd: string, pattern: string): string[] {
  return [...new Bun.Glob(pattern).scanSync({ cwd })];
}

export function listOriginalTestFiles(root: string): string[] {
  return ORIGINAL_AREAS.flatMap((area) => {
    const cwd = join(root, area);
    return existsSync(cwd)
      ? scan(cwd, ORIGINAL_TEST_GLOB)
          .filter((path) => !path.includes('node_modules/'))
          .map((path) => `${area}/${path}`)
      : [];
  }).sort();
}

export function listCoverageTables(root: string): string[] {
  return scan(join(root, 'rust'), COVERAGE_TABLE_GLOB)
    .filter((path) => !path.startsWith('target/'))
    .map((path) => `rust/${path}`)
    .sort();
}

/** Reads every table of a disposition file; a problem names the line it is about. */
export function parseCoverageTable(text: string): { rows: (CoverageRow & { line: number })[]; problems: string[] } {
  const rows: (CoverageRow & { line: number })[] = [];
  const problems: string[] = [];
  const lines = text.split('\n');
  const isHeader = (line: string) => cells(line).join('|') === COVERAGE_COLUMNS.join('|');
  const isSeparator = (line: string) => {
    const values = cells(line);
    return values.length === COVERAGE_COLUMNS.length && values.every((cell) => /^:?-+:?$/.test(cell));
  };
  const readRow = (line: string, index: number) => {
    const number = index + 1;
    const values = cells(line);
    if (values.length !== COVERAGE_COLUMNS.length) {
      problems.push(`line ${number}: expected ${COVERAGE_COLUMNS.length} columns, found ${values.length}`);
      return;
    }
    const [file, count, status, coverage] = values;
    if (!isOriginalTestFile(file)) {
      problems.push(`line ${number}: "${file}" is not an original unit test file`);
      return;
    }
    if (!/^\d+$/.test(count)) {
      problems.push(`line ${number}: "${file}" declares "${count}" tests, which is not a whole number`);
      return;
    }
    if (!(COVERAGE_STATUSES as readonly string[]).includes(status)) {
      problems.push(`line ${number}: "${file}" has status "${status}", expected one of ${COVERAGE_STATUSES.join(', ')}`);
      return;
    }
    if (status !== 'unreviewed' && coverage === '') {
      problems.push(`line ${number}: "${file}" is "${status}" without naming what covers it or why it does not apply`);
      return;
    }
    rows.push({ file, tests: Number(count), status: status as CoverageStatus, coverage, line: number });
  };
  let tables = 0;
  let index = 0;
  while (index < lines.length) {
    if (!isHeader(lines[index])) {
      // A merge can leave rows without their header; they still count as rows.
      if (lines[index].startsWith('|')) {
        problems.push(`line ${index + 1}: row outside a table with the columns "${COVERAGE_COLUMNS.join(' | ')}"`);
        readRow(lines[index], index);
      }
      index += 1;
      continue;
    }
    tables += 1;
    index += 1;
    if (!isSeparator(lines[index] ?? '')) continue;
    index += 1;
    while (lines[index]?.startsWith('|')) {
      readRow(lines[index], index);
      index += 1;
    }
  }
  if (tables === 0) {
    problems.unshift(`expected the columns "${COVERAGE_COLUMNS.join(' | ')}" and a separator row`);
  }
  return { rows, problems };
}

/** Compares the original's test files with the disposition tables under `rust/`. */
export function reviewUnitCoverage(root: string): CoverageReview {
  const counts = new Map<string, number>();
  for (const file of listOriginalTestFiles(root)) {
    counts.set(file, countTests(readFileSync(join(root, file), 'utf8')));
  }
  const problems: string[] = [];
  const domains: CoverageDomain[] = [];
  const rows = new Map<string, { table: string; tests: number }>();
  for (const table of listCoverageTables(root)) {
    const parsed = parseCoverageTable(readFileSync(join(root, table), 'utf8'));
    problems.push(...parsed.problems.map((problem) => `${table}: ${problem}`));
    const domain: CoverageDomain = { table, files: 0, tests: 0, unreviewed: 0, notApplicable: 0 };
    for (const row of parsed.rows) {
      const previous = rows.get(row.file);
      if (previous) {
        problems.push(`${table}:${row.line}: "${row.file}" already has a row in ${previous.table}`);
        continue;
      }
      if (!counts.has(row.file)) {
        problems.push(`${table}:${row.line}: "${row.file}" does not exist`);
        continue;
      }
      if (row.tests !== counts.get(row.file)) {
        problems.push(`${table}:${row.line}: "${row.file}" declares ${counts.get(row.file)} tests, the row says ${row.tests}`);
      }
      rows.set(row.file, { table, tests: row.tests });
      domain.files += 1;
      domain.tests += row.tests;
      if (row.status === 'unreviewed') domain.unreviewed += 1;
      if (row.status === 'not applicable') domain.notApplicable += 1;
    }
    domains.push(domain);
  }
  for (const [file, tests] of counts) {
    if (!rows.has(file)) problems.push(`no row for ${file} (${tests} ${tests === 1 ? 'test' : 'tests'})`);
  }
  return {
    problems,
    domains,
    files: counts.size,
    tests: [...counts.values()].reduce((sum, count) => sum + count, 0),
  };
}

function cells(line: string): string[] {
  return line.replace(/^\|/, '').replace(/\|$/, '').split('|').map((cell) => cell.trim());
}

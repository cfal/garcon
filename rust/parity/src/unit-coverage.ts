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
const REGEX_KEYWORDS = /^(?:await|case|delete|do|else|in|instanceof|new|of|return|typeof|void|yield)$/;
const REGEX_OPENERS = new Set(['(', ',', '=', ':', '[', '!', '&', '|', '?', '{', '}', ';', '']);
const WHITESPACE = new Set([' ', '\t', '\n', '\r', '\f', '\v', ' ', '﻿']);
// The global expression finds the next special character; the sticky ones match only at `lastIndex`.
const NEXT_SPECIAL = /['"`{}/]/g;
const STRING = /'(?:[^'\\\n]|\\.)*'|"(?:[^"\\\n]|\\.)*"/y;
const TEMPLATE_TEXT = /(?:\\.|[^`$]|\$(?!\{))*/y;
const REGEX_LITERAL = /(?:\\.|\[(?:\\.|[^\]\\])*\]|[^/\\\n])*\//y;

/** Runs a global or sticky expression from `index`: the next match, or one starting there, or null. */
function at(expression: RegExp, source: string, index: number): RegExpExecArray | null {
  expression.lastIndex = index;
  return expression.exec(source);
}

/** Blanks string literals, template text, regular expressions and comments, keeping code and line breaks. */
function codeOnly(source: string): string {
  // The brace depths of the open template expressions; text and code alternate.
  const templates: number[] = [];
  let text = false;
  let previous = '';
  let index = 0;
  let kept = 0;
  let out = '';
  // Moves to `to`, blanking everything but line breaks.
  const skip = (to: number) => {
    const stop = Math.min(to, source.length);
    out += source.slice(kept, index) + source.slice(index, stop).replace(/[^\n]/g, ' ');
    index = stop;
    kept = stop;
  };
  while (index < source.length) {
    if (text) {
      const end = index + (at(TEMPLATE_TEXT, source, index)?.[0].length ?? 0);
      skip(end);
      if (source[index] === '`') {
        skip(index + 1);
        templates.pop();
      } else if (source[index] === '$') {
        templates.push(0);
        skip(index + 2);
      }
      text = false;
      continue;
    }
    const special = at(NEXT_SPECIAL, source, index);
    if (!special) break;
    const char = special[0];
    // The last code character decides whether a slash starts a regular expression.
    let before = special.index - 1;
    while (before >= 0 && WHITESPACE.has(source[before])) before -= 1;
    previous = before < 0 ? '' : source[before];
    index = special.index;
    if (char === '/') {
      if (source[index + 1] === '/') {
        const end = source.indexOf('\n', index);
        skip(end < 0 ? source.length : end);
        previous = '}';
      } else if (source[index + 1] === '*') {
        const end = source.indexOf('*/', index + 2);
        skip(end < 0 ? source.length : end + 2);
        previous = '}';
      } else if (REGEX_OPENERS.has(previous) || REGEX_KEYWORDS.test(identifierBefore(source, index))) {
        const literal = at(REGEX_LITERAL, source, index + 1);
        // A slash that opens no regular expression is a division.
        if (literal) skip(literal.index + literal[0].length);
        else index += 1;
      } else index += 1;
      continue;
    }
    if (char === "'" || char === '"') {
      const literal = at(STRING, source, index);
      const end = source.indexOf('\n', index);
      skip(literal ? literal.index + literal[0].length : end < 0 ? source.length : end);
      previous = '"';
      continue;
    }
    // The opening backtick stays: a tagged template is still a call.
    if (char === '`') {
      templates.push(0);
      text = true;
      index += 1;
      continue;
    }
    if (char === '}' && templates.length > 0) {
      if (templates.at(-1) === 0) {
        // The expression of a template literal ends and its text resumes.
        templates.pop();
        skip(index + 1);
        text = true;
        continue;
      }
      templates[templates.length - 1] = Number(templates.at(-1)) - 1;
    } else if (char === '{' && templates.length > 0) {
      templates[templates.length - 1] = Number(templates.at(-1)) + 1;
    }
    index += 1;
  }
  return out + source.slice(kept);
}

function identifierBefore(source: string, end: number): string {
  let start = end;
  while (start > 0 && /\s/.test(source[start - 1])) start -= 1;
  const word = start;
  while (start > 0 && word - start < 10 && /[\w$]/.test(source[start - 1])) start -= 1;
  return source.slice(start, word);
}

/** Returns the index of the slash that closes a regular expression, or null when the slash divides. */
function regexEnd(source: string, start: number): number | null {
  for (let cursor = start + 1; cursor < source.length && source[cursor] !== '\n';) {
    if (source[cursor] === '\\') cursor += 2;
    else if (source[cursor] === '[') {
      do cursor += 1; while (cursor < source.length && source[cursor] !== ']' && source[cursor] !== '\n');
      cursor += 1;
    } else if (source[cursor] === '/') return cursor;
    else cursor += 1;
  }
  return null;
}

/** Counts declared tests once per declaration; a parameterised table counts once. */
export function countTests(source: string): number {
  return codeOnly(source).match(DECLARATION)?.length ?? 0;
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

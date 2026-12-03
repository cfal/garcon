// Dispositions for every original unit test file: the Rust tests, recording or
// suite that covers it, or why none applies. See docs/rust/README.md,
// "Unit coverage dispositions".
//
// Per-title exemptions use "Not applicable: KIND `TITLE` [reason: EVIDENCE]".
// KIND is exactly "injection-only", "no production caller", "unit stays
// JavaScript", or "input not representable". The JavaScript reason names
// "`shipped/asset.mjs`; `original/test.test.js`". An unrepresentable-input
// reason names the Rust type or signature, then "; " and either
// a backticked "file.rs::test_name" at the untyped boundary or "no untyped entry".
// A whole-file "not applicable" row instead describes the reason in prose.

import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import { dirname, isAbsolute, join, normalize } from 'node:path';

export const ORIGINAL_AREAS = ['server/legacy/server', 'server/legacy/server-agents', 'common', 'server/legacy/cli'] as const;
export const ORIGINAL_TEST_GLOB = '**/__tests__/*.{test,spec}.{js,jsx,mjs,cjs,ts,tsx}';
const ORIGINAL_TEST_PATHS = ORIGINAL_AREAS.map((area) => new Bun.Glob(`${area}/${ORIGINAL_TEST_GLOB}`));
export const COVERAGE_TABLE_GLOB = '*/tests/unit-coverage.md';
export const COVERAGE_COLUMNS = ['Original file', 'Tests', 'Status', 'Coverage'];
export const COVERAGE_STATUSES = ['tests', 'recording', 'suite', 'partial', 'not applicable', 'unreviewed'] as const;
export type CoverageStatus = (typeof COVERAGE_STATUSES)[number];
const COMPLETE_STATUSES = new Set<CoverageStatus>(['tests', 'recording', 'suite']);
const GAP_LANGUAGE = /(?:^|[.;:]\s+)(?:missing|partial)\b|\b(?:nearest|missing (?:coverage|titles?|interleavings)|partial coverage|not (?:yet )?(?:traced|covered|ported|pinned|asserted|exercised)|not (?:(?:cover|assert|exercise|pin) )?(?:all|every)|no exact (?:Rust )?counterpart|as missing or partial)\b|\bare missing\./i;
const EXEMPTION_MARKER = /\bnot applicable\s*:/i;
const TITLE_EXEMPTION = /\bnot applicable: (injection-only|no production caller|unit stays JavaScript|input not representable) `([^`]+)` \[reason: ((?:`[^`\r\n]+`|[^`\]\r\n])*)\]/gi;
const JAVASCRIPT_EVIDENCE = /^`([\w./-]+\.[cm]?js)`; `([\w./-]+)`$/;
const UNTYPED_ENTRY_TEST = /^`[\w./-]+\.rs::\w+(?:::\w+)*`$/;

function describesUnrepresentableInput(reason: string): boolean {
  const separator = reason.lastIndexOf('; ');
  if (separator === -1 || !/[\p{L}\p{N}]/u.test(reason.slice(0, separator))) return false;
  const entry = reason.slice(separator + 2);
  return entry === 'no untyped entry' || UNTYPED_ENTRY_TEST.test(entry);
}

function coverageProse(coverage: string): { prose: string; javascript: { asset: string; test: string }[] } {
  const javascript: { asset: string; test: string }[] = [];
  const withoutExemptions = coverage.replace(TITLE_EXEMPTION, (clause, kind: string, title: string, reason: string) => {
    if (!title.trim() || !/[\p{L}\p{N}]/u.test(reason)) return clause;
    if (kind.toLowerCase() === 'input not representable' && !describesUnrepresentableInput(reason)) return clause;
    if (kind.toLowerCase() === 'unit stays javascript') {
      const paths = JAVASCRIPT_EVIDENCE.exec(reason);
      if (!paths || !isOriginalTestFile(paths[2])) return clause;
      javascript.push({ asset: paths[1], test: paths[2] });
    }
    return 'exempt title';
  });
  // Missing files and partial replies in test names are inputs, not coverage gaps.
  return { prose: withoutExemptions.replace(/`[^`]*`/g, 'reference'), javascript };
}

export function admitsCoverageGap(coverage: string): boolean {
  return GAP_LANGUAGE.test(coverageProse(coverage).prose);
}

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
  partialFiles: number;
  partialTests: number;
  unreviewed: number;
  notApplicable: number;
}

export interface CoverageReview {
  /** Each entry names the file or table row it is about. */
  problems: string[];
  domains: CoverageDomain[];
  files: number;
  tests: number;
  partialFiles: number;
  partialTests: number;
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
    && ORIGINAL_TEST_PATHS.some((glob) => glob.match(file));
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
  return scan(join(root, 'server/crates'), COVERAGE_TABLE_GLOB)
    .filter((path) => !path.startsWith('target/'))
    .map((path) => `server/crates/${path}`)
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
    const { prose } = coverageProse(coverage);
    if (status !== 'not applicable' && EXEMPTION_MARKER.test(prose)) {
      problems.push(`line ${number}: "${file}" has an invalid per-title exemption; use "Not applicable: KIND \`TITLE\` [reason: EVIDENCE]"`);
    }
    if (COMPLETE_STATUSES.has(status as CoverageStatus) && GAP_LANGUAGE.test(prose)) {
      problems.push(`line ${number}: "${file}" admits a coverage gap; use "partial" instead of "${status}"`);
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

/** Compares the original's test files with the disposition tables under `server/crates/`. */
export function reviewUnitCoverage(root: string): CoverageReview {
  const counts = new Map<string, number>();
  for (const file of listOriginalTestFiles(root)) {
    counts.set(file, countTests(readFileSync(join(root, file), 'utf8')));
  }
  const problems: string[] = [];
  const citations = new CoverageCitations(root, counts.keys());
  const domains: CoverageDomain[] = [];
  const rows = new Map<string, { table: string; tests: number }>();
  for (const table of listCoverageTables(root)) {
    const parsed = parseCoverageTable(readFileSync(join(root, table), 'utf8'));
    problems.push(...parsed.problems.map((problem) => `${table}: ${problem}`));
    const domain: CoverageDomain = { table, files: 0, tests: 0, partialFiles: 0, partialTests: 0, unreviewed: 0, notApplicable: 0 };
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
      problems.push(...citations.check(table, row).map((problem) => `${table}:${row.line}: "${row.file}" ${problem}`));
      if (row.status === 'partial') {
        domain.partialFiles += 1;
        domain.partialTests += row.tests;
      }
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
    partialFiles: domains.reduce((sum, domain) => sum + domain.partialFiles, 0),
    partialTests: domains.reduce((sum, domain) => sum + domain.partialTests, 0),
  };
}

function cells(line: string): string[] {
  return line.replace(/^\|/, '').replace(/\|$/, '').split('|').map((cell) => cell.trim());
}

const DRIVER_FILE = 'integration-tests/tests/sacs/drivers.ts';

const RUST_CITATION = /(?<![\w/.-])([\w./-]+\.rs)(?:::(?:\w+::)*(\w+))?(?![\w/.-])/g;
const SUITE_CITATION = /(?<![\w/.*-])([\w/.*-]+\.(?:test|spec)\.(?:[cm]?[jt]s|[jt]sx))(?![\w/.*-])/g;
const RUST_TEST = /((?:^[ \t]*#\[[^\n]*\][ \t]*\r?\n)+)[ \t]*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\w+)\s*\(|^\s*remote_fault_test!\s*\{\s*(?:#\[exclusive\]\s*)?async fn (\w+)\(/gm;
const TEST_ATTRIBUTE = /#\[(?:\w+::)*test(?:\(|\])/;

class CoverageCitations {
  private readonly files = new Map<string, boolean>();
  private readonly rustSuffixes = new Map<string, string[]>();
  private readonly suiteFiles: Set<string>;
  private readonly suiteNames: Set<string>;
  private readonly wildcardSuites = new Map<string, boolean>();
  private readonly drivers: Set<string>;
  private readonly rustTests = new Map<string, Set<string>>();

  constructor(private readonly root: string, originals: Iterable<string>) {
    for (const path of originals) this.files.set(path, true);
    this.indexRustPaths();
    this.suiteFiles = new Set(existsSync(join(root, 'integration-tests'))
      ? scan(join(root, 'integration-tests'), 'tests/**/*.{test,spec}.{js,jsx,mjs,cjs,ts,tsx}').map((path) => `integration-tests/${path}`)
      : []);
    this.suiteNames = new Set();
    for (const path of this.suiteFiles) {
      this.files.set(path, true);
      this.suiteNames.add(path.slice(path.lastIndexOf('/') + 1));
    }
    this.drivers = this.readSacsDrivers();
  }

  private indexRustPaths(): void {
    const rust = join(this.root, 'server/crates');
    if (!existsSync(rust)) return;
    const glob = new Bun.Glob('**/*.rs');
    for (const crate of readdirSync(rust, { withFileTypes: true })) {
      if (!crate.isDirectory() || !crate.name.startsWith('garcon-')) continue;
      for (const area of ['src', 'tests']) {
        const directory = join(rust, crate.name, area);
        if (!existsSync(directory)) continue;
        for (const path of glob.scanSync({ cwd: directory })) {
          const file = `server/crates/${crate.name}/${area}/${path}`;
          this.files.set(file, true);
          for (let slash = file.indexOf('/'); slash >= 0; slash = file.indexOf('/', slash + 1)) {
            const suffix = file.slice(slash + 1);
            const matches = this.rustSuffixes.get(suffix);
            if (matches) matches.push(file);
            else this.rustSuffixes.set(suffix, [file]);
          }
        }
      }
    }
  }

  check(table: string, row: CoverageRow): string[] {
    const problems = new Set<string>();
    const javascript = EXEMPTION_MARKER.test(row.coverage) ? coverageProse(row.coverage).javascript : [];
    for (const { asset, test } of javascript) {
      if (!this.isFile(asset)) problems.add(`cites a nonexistent shipped JavaScript asset: ${asset}`);
      if (!this.isFile(test)) problems.add(`cites a nonexistent original JavaScript test file: ${test}`);
    }
    for (const [citation, path, test] of row.coverage.matchAll(RUST_CITATION)) {
      const files = this.rustPaths(table, path);
      if (files.length === 0) problems.add(`cites a nonexistent Rust file: ${path}`);
      else if (test && !files.some((file) => this.testsIn(file).has(test))) {
        problems.add(`cites a nonexistent Rust test: ${citation}`);
      }
    }
    for (const [, path] of row.coverage.matchAll(SUITE_CITATION)) {
      if (!javascript.some(({ test }) => path === test) && !this.hasSuite(path, row.file)) {
        problems.add(`cites a nonexistent suite file: ${path}`);
      }
    }
    for (const [, id] of row.coverage.matchAll(/\bdrivers?\s+`([\w-]+)`/gi)) {
      if (!this.drivers.has(id)) problems.add(`cites an unregistered SACS driver: ${id}`);
    }
    return [...problems];
  }

  private isFile(path: string): boolean {
    const relative = normalize(path);
    if (relative === '..' || relative.startsWith('../') || isAbsolute(relative)) return false;
    const known = this.files.get(relative);
    if (known !== undefined) return known;
    const exists = statSync(join(this.root, relative), { throwIfNoEntry: false })?.isFile() === true;
    this.files.set(relative, exists);
    return exists;
  }

  private rustPaths(table: string, path: string): readonly string[] {
    const crate = dirname(dirname(table));
    if (path.startsWith('server/crates/') || path.startsWith('garcon-')) {
      const file = normalize(path.startsWith('server/crates/') ? path : `server/crates/${path}`);
      return this.isFile(file) ? [file] : [];
    }
    if (path.startsWith('../')) {
      const relative = normalize(join(dirname(table), path));
      return relative.startsWith('server/crates/') && this.isFile(relative) ? [relative] : [];
    }
    const file = normalize(`${crate}/${path}`);
    if (this.isFile(file)) return [file];
    // Older rows use paths relative to a module or integration-test directory.
    const suffix = this.rustSuffixes.get(path) ?? [];
    const local = suffix.filter((file) => file.startsWith(`${crate}/`));
    return local.length > 0 ? local : suffix;
  }

  private testsIn(file: string): Set<string> {
    let tests = this.rustTests.get(file);
    if (!tests) {
      const source = readFileSync(join(this.root, file), 'utf8');
      tests = new Set();
      for (const [, attributes, name, faultTest] of source.matchAll(RUST_TEST)) {
        if (faultTest) tests.add(faultTest);
        else if (TEST_ATTRIBUTE.test(attributes)) tests.add(name);
      }
      this.rustTests.set(file, tests);
    }
    return tests;
  }

  private hasSuite(path: string, original: string): boolean {
    if (path.startsWith('integration-tests/')) return this.suiteFiles.has(path);
    if (path.startsWith('tests/')) return this.suiteFiles.has(`integration-tests/${path}`);
    if (path.includes('/')) return this.isFile(path);
    if (this.isFile(join(dirname(original), path))) return true; // A neighboring original unit test.
    if (!path.includes('*')) return this.suiteNames.has(path);
    const cached = this.wildcardSuites.get(path);
    if (cached !== undefined) return cached;
    const pattern = new Bun.Glob(path);
    for (const name of this.suiteNames) {
      if (!pattern.match(name)) continue;
      this.wildcardSuites.set(path, true);
      return true;
    }
    this.wildcardSuites.set(path, false);
    return false;
  }

  private readSacsDrivers(): Set<string> {
    const drivers = new Set<string>();
    if (!this.isFile(DRIVER_FILE)) return drivers;
    // Read the registry rather than importing it: loading the suite probes binaries
    // and filters by host platform, neither of which determines if a citation exists.
    const source = readFileSync(join(this.root, DRIVER_FILE), 'utf8');
    const registry = /\ballSacsScriptedDriverFactories[^=]*=\s*\[([\s\S]*?)\n\];/.exec(source)?.[1] ?? '';
    const bindings = new Set(registry.match(/\w+/g));
    const declarations = /\bconst (\w+)(?:: SacsDriverFactory)? = (?:\{\s*id:\s*|directDriver\(\s*)'([\w-]+)'/g;
    for (const [, binding, id] of source.matchAll(declarations)) {
      if (bindings.has(binding)) drivers.add(id);
    }
    return drivers;
  }
}

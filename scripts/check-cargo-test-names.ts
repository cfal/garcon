import { stripVTControlCharacters } from 'node:util';

export type TestStatus = 'ok' | 'FAILED' | 'ignored';

export interface CargoTestResults {
  statuses: Map<string, TestStatus[]>;
  summaries: string[];
}

const TEST_RESULT = /(?<![A-Za-z0-9_:])test (\S+)(?: - should panic)? \.\.\. ((?:ok|FAILED)(?=[ \t]*$)|ignored(?=[ \t]*$|,))/;
const SUMMARY = /^test result: /;
const CLEAN_SUMMARY = /^test result: ok\. \d+ passed; 0 failed; 0 ignored;/;

export function cargoTestResults(log: string): CargoTestResults {
  const statuses = new Map<string, TestStatus[]>();
  const summaries: string[] = [];
  const clean = stripVTControlCharacters(log).replace(/^\uFEFF/, '');
  for (const line of clean.split(/\r?\n/)) {
    const result = TEST_RESULT.exec(line);
    if (result) {
      const name = result[1]!;
      const list = statuses.get(name) ?? [];
      list.push(result[2] as TestStatus);
      statuses.set(name, list);
      continue;
    }
    if (SUMMARY.test(line)) summaries.push(line);
  }
  return { statuses, summaries };
}

export function cargoTestProblems(results: CargoTestResults, expected: readonly string[]): string[] {
  const problems: string[] = [];
  const listed = new Set<string>();
  for (const name of expected) {
    if (listed.has(name)) problems.push(`Expected test name repeated: ${name}`);
    listed.add(name);
    const statuses = results.statuses.get(name);
    if (statuses && statuses.length > 0) {
      for (const status of new Set(statuses)) {
        if (status !== 'ok') problems.push(`${name} was ${status}`);
      }
      continue;
    }
    problems.push(`${name} did not run`);
  }
  if (results.summaries.length === 0) {
    problems.push('No test result summary found in the log');
  }
  for (const summary of results.summaries) {
    if (!CLEAN_SUMMARY.test(summary)) problems.push(`Unexpected test summary: ${summary}`);
  }
  return problems;
}

if (import.meta.main) {
  const [log, ...expected] = Bun.argv.slice(2);
  if (!log || expected.length === 0) {
    throw new Error('usage: bun scripts/check-cargo-test-names.ts <cargo test log> <test name>...');
  }
  const problems = cargoTestProblems(cargoTestResults(await Bun.file(log).text()), expected);
  if (problems.length > 0) {
    console.log(problems.join('\n'));
    process.exit(1);
  }
  console.log(`${expected.length} required tests passed by name`);
}

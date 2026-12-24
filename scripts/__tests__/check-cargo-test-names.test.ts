import { expect, test } from 'bun:test';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { cargoTestProblems, cargoTestResults } from '../check-cargo-test-names.js';

const root = resolve(import.meta.dir, '../..');
const script = 'scripts/check-cargo-test-names.ts';

const libLog = (lines: string[]): string => [
  '   Compiling garcon_example v0.5.1 (/build/garcon/crates/garcon-example)',
  '    Finished `test` profile [unoptimized + debuginfo] target(s) in 1.23s',
  '     Running unittests src/lib.rs (target/ci-test/deps/garcon_example-0123456789abcdef)',
  'running 2 tests',
  ...lines,
  '   Doc-tests garcon_example',
].join('\n');

function withTempLogs(files: Record<string, string | Uint8Array>, run: (dir: string) => void): void {
  const dir = mkdtempSync(join(tmpdir(), 'named-ci-tests-'));
  try {
    for (const [name, content] of Object.entries(files)) {
      writeFileSync(join(dir, name), content);
    }
    run(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

test('expected tests pass when other matching tests also run and pass', () => {
  const log = libLog([
    'test suite::alpha ... ok',
    'test suite::gamma_added_later ... ok',
    'test suite::beta ... ok',
    '',
    'test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 12 filtered out; finished in 0.02s',
    '',
  ]);
  expect(cargoTestProblems(cargoTestResults(log), ['suite::alpha', 'suite::beta'])).toEqual([]);
});

test('a renamed test is missing even when another matching test keeps the count unchanged', () => {
  const log = libLog([
    'test suite::alpha ... ok',
    'test suite::replacement ... ok',
    'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 40 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(log), ['suite::alpha', 'suite::beta'])).toEqual([
    'suite::beta did not run',
  ]);
});

test('a test that moved to another module path is reported as not run', () => {
  const log = libLog([
    'test suite::renamed_module::beta ... ok',
    'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 40 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(log), ['suite::beta'])).toEqual([
    'suite::beta did not run',
  ]);
});

test('an ignored expected test is reported as ignored', () => {
  const log = libLog([
    'test suite::alpha ... ok',
    'test suite::beta ... ignored, requires privileged fixtures',
    'test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 40 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(log), ['suite::alpha', 'suite::beta'])).toEqual([
    'suite::beta was ignored',
    'Unexpected test summary: test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 40 filtered out; finished in 0.01s',
  ]);
});

test('a failed expected test is reported as failed with its summary line', () => {
  const log = libLog([
    'test suite::alpha ... FAILED',
    'test suite::beta ... ok',
    '',
    'failures:',
    '    suite::alpha',
    '',
    'test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 40 filtered out; finished in 0.01s',
  ]);
  const problems = cargoTestProblems(cargoTestResults(log), ['suite::alpha', 'suite::beta']);
  expect(problems).toContain('suite::alpha was FAILED');
  expect(problems.some(problem => problem.startsWith('Unexpected test summary: test result: FAILED.'))).toBe(true);
});

test('an ignored extra test is still refused by the zero-ignored summary guarantee', () => {
  const log = libLog([
    'test suite::alpha ... ok',
    'test suite::extra_unlisted ... ignored',
    'test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 40 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(log), ['suite::alpha'])).toEqual([
    'Unexpected test summary: test result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 40 filtered out; finished in 0.01s',
  ]);
});

test('a log with no test summaries is refused', () => {
  expect(cargoTestProblems(cargoTestResults('test suite::alpha ... ok\n'), ['suite::alpha'])).toEqual([
    'No test result summary found in the log',
  ]);
});

test('should-panic result lines match by test name and keep status checks', () => {
  const passing = libLog([
    'test suite::panics - should panic ... ok',
    'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(passing), ['suite::panics'])).toEqual([]);
  const ignored = libLog([
    'test suite::panics - should panic ... ignored, opt-in',
    'test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 3 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(ignored), ['suite::panics'])).toContain('suite::panics was ignored');
  const failed = libLog([
    'test suite::panics - should panic ... FAILED',
    'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(failed), ['suite::panics'])).toContain('suite::panics was FAILED');
});

test('results preceded by same-line output match exact names and end-of-line status only', () => {
  const okLog = libLog([
    '{"type":"synthetic-diagnostic","calls":{"total":0}}}test suite::alpha ... ok',
    'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(okLog), ['suite::alpha'])).toEqual([]);

  const failedLog = libLog([
    'synthetic diagnostic line test suite::beta ... FAILED',
    'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(failedLog), ['suite::beta'])).toContain('suite::beta was FAILED');

  const ignoredLog = libLog([
    'synthetic diagnostic line test suite::gamma ... ignored',
    'test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 3 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(ignoredLog), ['suite::gamma'])).toContain('suite::gamma was ignored');

  for (const trailing of [' with trailing diagnostic text', ', retrying']) {
    const trailingTextLog = libLog([
      `prefix test suite::delta ... ok${trailing}`,
      'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.01s',
    ]);
    expect(cargoTestProblems(cargoTestResults(trailingTextLog), ['suite::delta'])).toContain('suite::delta did not run');
  }

  const longerNameLog = libLog([
    'prefix test other::suite::alpha ... ok',
    'longer_test suite::alpha ... ok',
    'test suite::alpha_suffix ... ok',
    'test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(longerNameLog), ['suite::alpha'])).toContain('suite::alpha did not run');
});

test('a test seen with a non-ok status on another run is refused even if it also passed', () => {
  const log = libLog([
    'test suite::alpha ... ok',
    'test suite::alpha ... FAILED',
    'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(log), ['suite::alpha'])).toEqual([
    'suite::alpha was FAILED',
  ]);
});

test('repeated expected names are refused', () => {
  const log = libLog([
    'test suite::alpha ... ok',
    'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 5 filtered out; finished in 0.01s',
  ]);
  expect(cargoTestProblems(cargoTestResults(log), ['suite::alpha', 'suite::alpha'])).toEqual([
    'Expected test name repeated: suite::alpha',
  ]);
});

test('interleaved Windows sections, ANSI colors, CRLF and BOM parse cleanly', () => {
  const log = [
    '\uFEFF\x1b[1m\x1b[92m     Running\x1b[0m unittests src\\lib.rs (target\\debug\\deps\\first_crate-7da66136f174c5b4.exe)',
    'running 2 tests',
    'test first_crate::alpha ... \x1b[32mok\x1b[0m',
    '\x1b[1m\x1b[92m     Running\x1b[0m unittests src\\lib.rs (target\\debug\\deps\\second_crate-cee4933543eb2941.exe)',
    'test second_crate::beta ... ok',
    'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 565 filtered out; finished in 1.86s',
    'running 1 test',
    'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 99 filtered out; finished in 0.13s',
  ].join('\r\n');
  expect(cargoTestProblems(cargoTestResults(log), [
    'first_crate::alpha',
    'second_crate::beta',
  ])).toEqual([]);
});

test('CLI exits 0 only when every expected name passed and exits 1 listing missing, ignored and failed tests', () => {
  const passing = libLog([
    'test suite::alpha ... ok',
    'test suite::beta ... ok',
    'test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.01s',
  ]);
  const broken = libLog([
    'test suite::alpha ... FAILED',
    'test suite::beta ... ignored',
    'test result: FAILED. 0 passed; 1 failed; 1 ignored; 0 measured; 3 filtered out; finished in 0.01s',
  ]);
  withTempLogs({ 'pass.log': passing, 'broken.log': broken }, dir => {
    const pass = Bun.spawnSync([process.execPath, script, join(dir, 'pass.log'), 'suite::alpha', 'suite::beta'], { cwd: root });
    expect(pass.exitCode).toBe(0);
    expect(pass.stdout.toString()).toContain('2 required tests passed');

    const fail = Bun.spawnSync(
      [process.execPath, script, join(dir, 'broken.log'), 'suite::alpha', 'suite::beta', 'suite::absent'],
      { cwd: root },
    );
    expect(fail.exitCode).toBe(1);
    const output = fail.stdout.toString() + fail.stderr.toString();
    expect(output).toContain('suite::alpha was FAILED');
    expect(output).toContain('suite::beta was ignored');
    expect(output).toContain('suite::absent did not run');
  });
});

test('CLI reads UTF-16LE redirected logs and refuses empty expected-name lists', () => {
  const text = libLog([
    'test suite::alpha ... ok',
    'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.01s',
  ]).replace(/\n/g, '\r\n');
  const bytes = new Uint8Array(text.length * 2 + 2);
  bytes[0] = 0xff;
  bytes[1] = 0xfe;
  for (let index = 0; index < text.length; index++) {
    const code = text.charCodeAt(index);
    bytes[2 + index * 2] = code & 0xff;
    bytes[3 + index * 2] = code >> 8;
  }
  withTempLogs({ 'utf16.log': bytes }, dir => {
    const pass = Bun.spawnSync([process.execPath, script, join(dir, 'utf16.log'), 'suite::alpha'], { cwd: root });
    expect(pass.exitCode).toBe(0);
    const usage = Bun.spawnSync([process.execPath, script, join(dir, 'utf16.log')], { cwd: root });
    expect(usage.exitCode).not.toBe(0);
  });
});

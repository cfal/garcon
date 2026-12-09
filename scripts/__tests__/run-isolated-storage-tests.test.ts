import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, test } from 'bun:test';
import {
  CI_TEST_PROFILE, ISOLATED_STORAGE_TESTS, libraryTestExecutable, listedTests, passedExactlyOne, unlistedTests,
} from '../run-isolated-storage-tests.js';

const artifact = (name: string, kind: string[], test: boolean, executable: string | null) =>
  JSON.stringify({ reason: 'compiler-artifact', target: { name, kind }, profile: { test }, executable });

test('selects the one library test executable of a package', () => {
  const messages = [
    artifact('garcon_ledger', ['lib'], false, null),
    artifact('garcon_ledger', ['lib'], true, '/target/release/deps/garcon_ledger-1'),
    artifact('storage', ['test'], true, '/target/release/deps/storage-2'),
    artifact('garcon_base', ['lib'], true, '/target/release/deps/garcon_base-3'),
    JSON.stringify({ reason: 'build-finished', success: true }),
  ].join('\n');
  expect(libraryTestExecutable(messages, 'garcon-ledger')).toBe('/target/release/deps/garcon_ledger-1');
  expect(() => libraryTestExecutable(messages, 'garcon-controller')).toThrow('found 0');
});

test('reads test names from libtest list output and names planned tests it lacks', () => {
  const listed = listedTests('store::bulk::tests::a: test\nstore::bulk::tests::b: test\n\n2 tests, 0 benchmarks\n');
  expect([...listed]).toEqual(['store::bulk::tests::a', 'store::bulk::tests::b']);
  expect(unlistedTests(['store::bulk::tests::a', 'store::bulk::tests::renamed'], listed))
    .toEqual(['store::bulk::tests::renamed']);
});

test('a run passes only when exactly one test passed', () => {
  const summary = (passed: number, ignored = 0) =>
    `running ${passed} tests\ntest result: ok. ${passed} passed; 0 failed; ${ignored} ignored; 0 measured; 9 filtered out\n`;
  expect(passedExactlyOne(0, summary(1))).toBe(true);
  expect(passedExactlyOne(0, summary(0))).toBe(false);
  expect(passedExactlyOne(0, summary(0, 1))).toBe(false);
  expect(passedExactlyOne(0, summary(2))).toBe(false);
  expect(passedExactlyOne(101, summary(1))).toBe(false);
  expect(passedExactlyOne(null, summary(1))).toBe(false);
  expect(passedExactlyOne(0, 'no summary')).toBe(false);
});

test('every planned test is an ignored test declared in its crate', () => {
  const root = resolve(import.meta.dir, '../..');
  for (const suite of ISOLATED_STORAGE_TESTS) {
    expect(suite.tests.length).toBeGreaterThan(0);
    expect(new Set(suite.tests).size).toBe(suite.tests.length);
    for (const test of suite.tests) {
      const name = test.slice(test.lastIndexOf('::') + 2);
      const declared = Bun.spawnSync(['git', 'grep', '-n', '-B3', `fn ${name}()`, '--', `crates/${suite.package}/src`], { cwd: root });
      const text = declared.stdout.toString();
      expect(text, test).toContain('#[ignore');
    }
  }
});

test('the native parity workflow runs the isolated tests after unit tests built on the same profile', () => {
  const workflow = Bun.YAML.parse(readFileSync(resolve(import.meta.dir, '../../.github/workflows/rust-parity.yml'), 'utf8')) as {
    jobs: Record<string, { steps: Array<{ run?: string }> }>;
  };
  const runs = workflow.jobs['rust-parity']!.steps.map(step => step.run?.trim());
  const unit = runs.indexOf(`cargo test --locked --profile ${CI_TEST_PROFILE}`);
  const isolated = runs.indexOf('bun scripts/run-isolated-storage-tests.ts');
  expect(unit).toBeGreaterThanOrEqual(0);
  expect(isolated).toBeGreaterThan(unit);
});

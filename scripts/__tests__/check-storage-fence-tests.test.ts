import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { expect, test } from 'bun:test';
import { STORAGE_FENCE_TESTS, fenceProblems, libraryTestResults, storageFenceManifestProblems } from '../check-storage-fence-tests.js';

const root = resolve(import.meta.dir, '../..');
const suites = [{ package: 'garcon-ledger', tests: ['store::bulk::tests::fenced', 'store::bulk::tests::renamed'] }];

const log = (lines: string[]) => [
  '     Running unittests src/lib.rs (target/ci-test/deps/garcon_ledger-0123abcd)',
  ...lines,
  '     Running tests/integration.rs (target/ci-test/deps/integration-4567ef01)',
  'test store::bulk::tests::renamed ... ok',
  '   Doc-tests garcon_ledger',
].join('\n');

test('a fence test passes only as ok under its listed path in its own library tests', () => {
  const results = libraryTestResults(log([
    'test store::bulk::tests::fenced ... ok',
    'test store::bulk::tests::renamed ... ok',
  ]));
  expect(fenceProblems(results, suites)).toEqual([]);
});

test('a listed fence test that did not run in its library tests is reported', () => {
  const results = libraryTestResults(log(['test store::bulk::tests::fenced ... ok']));
  expect(fenceProblems(results, suites)).toEqual([
    'garcon-ledger store::bulk::tests::renamed did not run in the garcon-ledger library tests',
  ]);
});

test('a fence test that ran under a different path is reported as moved', () => {
  const results = libraryTestResults(log([
    'test store::bulk::tests::fenced ... ok',
    'test store::residency::tests::renamed ... ok',
  ]));
  expect(fenceProblems(results, suites)).toEqual([
    'garcon-ledger store::bulk::tests::renamed ran under a different path: store::residency::tests::renamed',
  ]);
});

test('a failed or ignored fence test is reported with its status', () => {
  const results = libraryTestResults(log([
    'test store::bulk::tests::fenced ... FAILED',
    'test store::bulk::tests::renamed ... ignored, opt-in',
  ]));
  expect(fenceProblems(results, suites)).toEqual([
    'garcon-ledger store::bulk::tests::fenced was FAILED',
    'garcon-ledger store::bulk::tests::renamed was ignored',
  ]);
});

test('library sections are keyed by their test executable on Windows paths too', () => {
  const results = libraryTestResults(
    '     Running unittests src\\lib.rs (target\\ci-test\\deps\\garcon_controller-89abcdef.exe)\r\ntest a::b ... ok\r\n',
  );
  expect(results.get('garcon_controller')?.get('a::b')).toBe('ok');
});

test('colored Cargo section headers scope results to the library executable', () => {
  const results = libraryTestResults([
    '\x1b[1m\x1b[92m     Running\x1b[0m unittests src/lib.rs (target/ci-test/deps/garcon_controller-89abcdef)',
    'test store::bulk::tests::renamed ... ok',
    '\x1b[1m\x1b[92m     Running\x1b[0m unittests src/lib.rs (target/ci-test/deps/garcon_ledger-0123abcd)',
    'test store::bulk::tests::fenced ... ok',
    '\x1b[1m\x1b[92m     Running\x1b[0m tests/integration.rs (target/ci-test/deps/integration-4567ef01)',
    'test store::bulk::tests::renamed ... ok',
  ].join('\n'));
  expect(fenceProblems(results, suites)).toEqual([
    'garcon-ledger store::bulk::tests::renamed did not run in the garcon-ledger library tests',
  ]);
});

test('every fence test is declared in its crate and not ignored', () => {
  expect(storageFenceManifestProblems(STORAGE_FENCE_TESTS)).toEqual([]);
  for (const suite of STORAGE_FENCE_TESTS) {
    const functions = suite.tests.map(name => name.slice(name.lastIndexOf('::') + 2));
    const patterns = functions.flatMap(fn => ['-e', `fn ${fn}()`]);
    const declared = Bun.spawnSync(['git', 'grep', '-n', '-B4', ...patterns, '--', `crates/${suite.package}/src`], { cwd: root });
    const lines = declared.stdout.toString().split('\n');
    for (const [index, fn] of functions.entries()) {
      const at = lines.findIndex(line => line.includes(`fn ${fn}()`));
      expect(at, suite.tests[index]).toBeGreaterThanOrEqual(0);
      const start = lines.slice(0, at).lastIndexOf('--') + 1;
      const preceding = lines.slice(Math.max(start, at - 4), at);
      expect(preceding.join('\n'), suite.tests[index]).not.toContain('#[ignore');
    }
  }
});

test.each(['garcon-controller', 'garcon-ledger'])('a missing %s fence suite is refused', packageName => {
  const remaining = STORAGE_FENCE_TESTS.filter(suite => suite.package !== packageName);
  expect(storageFenceManifestProblems(remaining)).toEqual([
    `Missing storage fence suite: ${packageName}`,
  ]);
});

test('an empty fence manifest is refused', () => {
  expect(storageFenceManifestProblems([])).toEqual([
    'Missing storage fence suite: garcon-controller',
    'Missing storage fence suite: garcon-ledger',
  ]);
});

test('moving a fence test between packages is refused even if the total is unchanged', () => {
  const controller = STORAGE_FENCE_TESTS.find(suite => suite.package === 'garcon-controller')!;
  const ledger = STORAGE_FENCE_TESTS.find(suite => suite.package === 'garcon-ledger')!;
  const displaced = [
    { ...controller, tests: controller.tests.slice(1) },
    { ...ledger, tests: [...ledger.tests, controller.tests[0]!] },
  ];
  expect(storageFenceManifestProblems(displaced)).toEqual([
    'Expected 32 storage fence tests for garcon-controller, found 31',
    'Expected 10 storage fence tests for garcon-ledger, found 11',
  ]);
});

test.each(['garcon-controller', 'garcon-ledger'])('a repeated %s fence path is refused even if the count is unchanged', packageName => {
  const suite = STORAGE_FENCE_TESTS.find(suite => suite.package === packageName)!;
  const repeated = suite.tests[0]!;
  const duplicate = { ...suite, tests: [...suite.tests.slice(0, -1), repeated] };
  expect(duplicate.tests).toHaveLength(suite.tests.length);
  const malformed = STORAGE_FENCE_TESTS.map(entry => entry.package === packageName ? duplicate : entry);
  expect(storageFenceManifestProblems(malformed)).toEqual([
    `Repeated storage fence test for ${packageName}: ${repeated}`,
  ]);
});

test('a repeated or substituted fence package is refused', () => {
  const controller = STORAGE_FENCE_TESTS.find(suite => suite.package === 'garcon-controller')!;
  const ledger = STORAGE_FENCE_TESTS.find(suite => suite.package === 'garcon-ledger')!;
  expect(storageFenceManifestProblems([controller, controller])).toEqual([
    'Unexpected or repeated storage fence suite: garcon-controller',
    'Missing storage fence suite: garcon-ledger',
  ]);
  expect(storageFenceManifestProblems([controller, { ...ledger, package: 'garcon-http' }])).toEqual([
    'Unexpected or repeated storage fence suite: garcon-http',
    'Missing storage fence suite: garcon-ledger',
  ]);
});

test('the native parity workflow checks the fence tests against the unit test log it writes', () => {
  const workflow = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/rust-parity.yml'), 'utf8')) as {
    jobs: Record<string, { steps: Array<{ run?: string }> }>;
  };
  const runs = workflow.jobs['rust-parity']!.steps.map(step => step.run ?? '');
  const unit = runs.findIndex(run => run.includes('cargo test --locked --profile ci-test'));
  expect(unit).toBeGreaterThanOrEqual(0);
  expect(runs[unit]).toContain('set -o pipefail');
  expect(runs[unit]).toContain('cargo test --locked --profile ci-test 2>&1 | tee "$RUNNER_TEMP/unit-tests.log"');
  const check = runs.indexOf('bun scripts/check-storage-fence-tests.ts "$RUNNER_TEMP/unit-tests.log"');
  expect(check).toBeGreaterThan(unit);
});

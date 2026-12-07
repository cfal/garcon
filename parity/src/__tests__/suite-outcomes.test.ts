import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseJunit } from '../../compare-junit.js';
import { compareSuite, stackEvidence, type OriginalOnlyTest } from '../suite-outcomes.js';
import { parseStack, runSuite, selectSuites, suiteEnvironment } from '../suites-cli.js';

const file = 'tests/server/recovery.test.ts';
const caseXml = (name: string, content = '', classname = '') =>
  `<testcase file="${file}" classname="${classname}" name="${name}">${content}</testcase>`;
const run = (...cases: string[]) => ({ outcomes: parseJunit(cases.join('')) });
const preload: OriginalOnlyTest = {
  file, name: 'held outcome', reason: 'Bun preload', nativeCounterpart: 'rust/tests/recovery.rs',
};

test('compares names, describe paths and occurrences instead of totals', () => {
  const left = run(caseXml('repeat', '<failure/>', 'group'), caseXml('repeat', '', 'group'), caseXml('gone'), caseXml('shared', '<failure/>'));
  const right = run(caseXml('added'), caseXml('repeat', '', 'group'), caseXml('repeat', '<failure/>', 'group'), caseXml('shared', '<error/>'));
  const result = compareSuite(left, right);
  expect(result.status).toBe('differing');
  expect(result.failedBoth).toEqual(['shared']);
  expect(result.differences).toEqual([
    { test: 'added', expected: 'absent', actual: 'pass' },
    { test: 'gone', expected: 'pass', actual: 'absent' },
    { test: 'group > repeat (occurrence 1)', expected: 'fail', actual: 'pass' },
    { test: 'group > repeat (occurrence 2)', expected: 'pass', actual: 'fail' },
  ]);
});

test('matches skips, and reports a known Bun-only case separately on either side', () => {
  const original = run(caseXml(preload.name), caseXml('common', '<skipped/>'));
  const native = run(caseXml(preload.name, '<failure/>'), caseXml('common', '<skipped/>'));
  for (const result of [
    compareSuite(original, native, { side: 'left', tests: [preload] }),
    compareSuite(native, original, { side: 'right', tests: [preload] }),
  ]) {
    expect(result.status).toBe('skipped-in-both');
    expect(result.differences).toEqual([]);
    expect(result.passedBoth).toBe(0);
    expect(result.skippedBoth).toEqual(['common']);
    expect(result.originalOnly).toEqual([{ name: preload.name, outcome: 'fail', reason: preload.reason, nativeCounterpart: preload.nativeCounterpart }]);
  }
  expect(compareSuite(original, native).status).toBe('differing');
});

test('calls a suite equal only when all comparable cases pass and a compared launch was observed', () => {
  const passed = run(caseXml('common'));
  const failed = run(caseXml('common'), caseXml('failure', '<failure/>'));
  const skipped = run(caseXml('common'), caseXml('skip', '<skipped/>'));
  expect(compareSuite(passed, passed).status).toBe('equal');
  expect(compareSuite(failed, failed).status).toBe('failed-in-both');
  expect(compareSuite(skipped, skipped).status).toBe('skipped-in-both');
  expect(compareSuite(passed, passed, undefined, 'none').status).toBe('in-process');
  expect(compareSuite(passed, passed, undefined, 'partial').status).toBe('partial-stack');
  expect(compareSuite(failed, failed, undefined, 'partial').status).toBe('failed-in-both');
});

test('does not credit a worker-only quadrant for starting a controller', () => {
  const original = ['original', 'original', 'original'];
  const worker = ['original', 'rust', 'original'];
  const controllerOnly = { ...run(), launches: new Set(['controller:original']) };
  const originalBoth = { ...run(), launches: new Set(['controller:original', 'worker:original']) };
  const rustBoth = { ...run(), launches: new Set(['controller:original', 'worker:rust']) };
  expect(stackEvidence(controllerOnly, controllerOnly, original, worker)).toMatchObject({
    required: [], paired: ['controller'], missing: [], coverage: 'none',
  });
  expect(stackEvidence(originalBoth, rustBoth, original, worker).coverage).toBe('complete');
  expect(stackEvidence(rustBoth, originalBoth, worker, original).coverage).toBe('complete');
  expect(stackEvidence(originalBoth, originalBoth, original, worker).coverage).toBe('partial');
});

test('does not let a shared skip hide passing tests with partial stack coverage', () => {
  const outcomes = run(caseXml('passes'), caseXml('platform only', '<skipped/>'));
  const partial = compareSuite(outcomes, outcomes, undefined, 'partial');
  expect(partial.status).toBe('partial-stack');
  expect(partial.skippedBoth).toEqual(['platform only']);
  expect(compareSuite(outcomes, outcomes, undefined, 'complete').status).toBe('skipped-in-both');
});

test('requires a paired launch of every changed role that the baseline exercised', () => {
  const original = parseStack('original,original,original');
  const rust = parseStack('rust,rust,rust');
  const left = { ...run(), launches: new Set(['controller:original', 'worker:original', 'cli:original']) };
  const right = { ...run(), launches: new Set(['controller:rust', 'worker:original']) };
  expect(stackEvidence(left, right, original, rust)).toMatchObject({
    required: ['controller', 'worker', 'cli'],
    paired: ['controller'], missing: ['worker', 'cli'], coverage: 'partial',
  });
  right.launches.add('worker:rust');
  expect(stackEvidence(left, right, original, rust)).toMatchObject({
    paired: ['controller', 'worker'], missing: ['cli'], coverage: 'partial',
  });
  right.launches.add('cli:rust');
  expect(stackEvidence(left, right, original, rust)).toMatchObject({
    paired: ['controller', 'worker', 'cli'], missing: [], coverage: 'complete',
  });
  expect(stackEvidence(left, left, original, original).coverage).toBe('complete');
  expect(stackEvidence(run(), run(), original, original).coverage).toBe('none');
});

test('does not require unused roles and reports the actual launches on both sides', () => {
  const original = parseStack('original,original,original');
  const rust = parseStack('rust,rust,rust');
  const passed = run(caseXml('controller behavior'));
  const left = { ...passed, launches: new Set(['controller:original']) };
  const right = { ...passed, launches: new Set(['controller:rust']) };
  const observed = stackEvidence(left, right, original, rust);
  expect(observed).toEqual({
    exercised: { left: ['controller:original'], right: ['controller:rust'] },
    required: ['controller'], paired: ['controller'], missing: [], coverage: 'complete',
  });
  expect(compareSuite(left, right, undefined, observed.coverage).status).toBe('equal');
  for (const candidate of [passed, left]) {
    const missing = stackEvidence(left, candidate, original, rust);
    expect(missing).toMatchObject({ required: ['controller'], paired: [], missing: ['controller'], coverage: 'partial' });
    expect(compareSuite(left, candidate, undefined, missing.coverage).status).toBe('partial-stack');
  }
});

test('counts direct CLI spawns, not command construction, as suite launch evidence', async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'garcon-suite-cli-'));
  const file = 'tests/e2e/cli-launch.test.ts';
  const fixture = fileURLToPath(new URL('../../../integration-tests/support/cli-fixture.ts', import.meta.url));
  try {
    await mkdir(join(cwd, 'tests/e2e'), { recursive: true });
    await writeFile(join(cwd, file), `
import { expect, test } from 'bun:test';
import { cliCommand, spawnCli } from ${JSON.stringify(fixture)};
test('runs a CLI child directly', async () => {
  cliCommand();
  expect(await Bun.file(process.env.GARCON_TEST_SUITE_LAUNCH_LOG!).exists()).toBe(false);
  const child = spawnCli(['--version'], { stdout: 'pipe' });
  expect(await child.stdout.text()).not.toBe('');
  expect(await child.exited).toBe(0);
});`);
    const original = parseStack('original,original,original');
    const native = parseStack('original,original,rust');
    // Bun's own version command is a self-contained stand-in for the executable override.
    const env = { ...process.env, GARCON_TEST_RUST_CLI_BINARY: process.execPath };
    const left = await runSuite(cwd, file, join(cwd, 'original.xml'), suiteEnvironment(cwd, 'local', original, env));
    const right = await runSuite(cwd, file, join(cwd, 'native.xml'), suiteEnvironment(cwd, 'local', native, env));
    expect(left.error).toBeUndefined();
    expect(right.error).toBeUndefined();
    expect([...(left.launches ?? [])]).toEqual(['cli:original']);
    expect([...(right.launches ?? [])]).toEqual(['cli:rust']);
    expect(compareSuite(left, right, undefined, stackEvidence(left, right, original, native).coverage).status).toBe('equal');
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});

test('an original-only file stays outside equal files even if the candidate also passes', () => {
  const original = run(caseXml(preload.name), caseXml(preload.name));
  const result = compareSuite(original, run(caseXml(preload.name)), { side: 'left', tests: [{ ...preload, occurrences: 2 }] });
  expect(result.status).toBe('original-only');
  expect(result.originalOnly.map(({ name, outcome }) => [name, outcome])).toEqual([
    ['held outcome (occurrence 1)', 'pass'], ['held outcome (occurrence 2)', 'absent'],
  ]);
});

test('stale original-only entries, original failures and incomplete runs cannot be equal', () => {
  const unrelated = run(caseXml('unrelated'));
  const failed = run(caseXml(preload.name, '<failure/>'));
  const duplicate = run(caseXml(preload.name), caseXml(preload.name));
  const originalController = { side: 'left', tests: [preload] } as const;
  expect(compareSuite(unrelated, unrelated, originalController).errors[0]).toContain('held outcome');
  expect(compareSuite(failed, failed, originalController).status).toBe('differing');
  expect(compareSuite(duplicate, failed, originalController).status).toBe('differing');
  expect(compareSuite(run(), run()).status).toBe('differing');
  expect(compareSuite(unrelated, { ...unrelated, error: 'incomplete' }).status).toBe('differing');
});

test('resolves explicit paths, directories and globs once, and rejects unmatched selectors', async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'garcon-suite-select-'));
  try {
    await mkdir(join(cwd, 'tests/e2e'), { recursive: true });
    await writeFile(join(cwd, 'tests/e2e/a.test.ts'), '');
    await writeFile(join(cwd, 'tests/e2e/b.spec.js'), '');
    await writeFile(join(cwd, 'tests/e2e/helper.ts'), '');
    expect(await selectSuites(cwd, ['integration-tests/tests/e2e/a.test.ts', 'tests/e2e/*.js', 'tests/e2e'])).toEqual([
      'tests/e2e/a.test.ts', 'tests/e2e/b.spec.js',
    ]);
    await expect(selectSuites(cwd, ['tests/e2e/**/missing*.ts'])).rejects.toThrow('No suite files match');
    await expect(selectSuites(cwd, ['../outside.test.ts'])).rejects.toThrow('Path outside');
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});

test('applies the lane and stack independently of inherited fixture selectors', () => {
  const inherited = { GARCON_TEST_CONTROLLER: 'rust', GARCON_TEST_WORKER: 'original', GARCON_TEST_CLI: 'original', GARCON_TEST_RUST_CLI_BINARY: 'custom/cli' };
  const original = suiteEnvironment(process.cwd(), 'worker-dials', parseStack('original,rust,original'), inherited);
  expect(original.GARCON_TEST_EXECUTION_BACKEND).toBe('remote-executor-dials');
  expect(original.GARCON_TEST_CONTROLLER).toBe('original');
  expect(original.GARCON_TEST_WORKER).toBe('rust');
  expect(original.GARCON_TEST_CLI).toBe('original');
  expect(original.GARCON_TEST_RUST_CLI_BINARY).toBeUndefined();

  const rust = suiteEnvironment(process.cwd(), 'controller-dials', parseStack('rust,original,rust'), inherited);
  expect(rust.GARCON_TEST_EXECUTION_BACKEND).toBe('remote-controller-dials');
  expect(rust.GARCON_TEST_CONTROLLER).toBe('rust');
  expect(rust.GARCON_TEST_WORKER).toBe('original');
  expect(rust.GARCON_TEST_CLI).toBe('rust');
  expect(rust.GARCON_TEST_RUST_CLI_BINARY).toBe(join(process.cwd(), 'custom/cli'));
  const combined = suiteEnvironment(process.cwd(), 'worker-dials', parseStack('original,rust,original'), {
    GARCON_TEST_RUST_COMBINED_BINARY: 'custom/combined',
  });
  expect(combined.GARCON_TEST_RUST_COMBINED_BINARY).toBe(join(process.cwd(), 'custom/combined'));
  expect(combined.GARCON_TEST_RUST_EXECUTOR_BINARY).toBeUndefined();
  expect(() => parseStack('rust,original,original,extra')).toThrow('Invalid stack');
});

test('resolves relative Cargo output from the workspace root', () => {
  const command = process.platform === 'win32' ? 'garcon-server.exe' : 'garcon-server';
  const stack = parseStack('rust,original,original');
  for (const target of ['', 'scratch/target']) {
    const environment = suiteEnvironment(process.cwd(), 'local', stack, { CARGO_TARGET_DIR: target });
    expect(environment.GARCON_TEST_RUST_CONTROLLER_BINARY).toBe(join(process.cwd(), target, 'release', command));
  }
});

test('launches suites with pinned workspace binaries ahead of the inherited PATH', async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'garcon-suite-path-'));
  const file = 'tests/e2e/path.test.ts';
  const inherited = join(cwd, 'inherited-bin');
  try {
    await mkdir(join(cwd, 'tests/e2e'), { recursive: true });
    await writeFile(join(cwd, file), `
import { expect, test } from 'bun:test';
import { delimiter, join } from 'node:path';
test('receives the same PATH as a Bun package script', () => {
  expect(process.env.PATH?.split(delimiter)).toEqual([
    join(process.cwd(), 'node_modules', '.bin'), ${JSON.stringify(inherited)},
  ]);
});`);
    const run = await runSuite(cwd, file, join(cwd, 'suite.xml'), { PATH: inherited });
    expect(run.error).toBeUndefined();
    expect([...run.outcomes.values()]).toEqual([['pass']]);
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});

test('spawns a server suite on both stacks with the prepared lane environment', async () => {
  const cwd = await mkdtemp(join(tmpdir(), 'garcon-suite-lane-'));
  const file = 'tests/server/websocket-backpressure.test.ts';
  const recorder = fileURLToPath(new URL('../../../integration-tests/support/suite-launch-evidence.ts', import.meta.url));
  try {
    await mkdir(join(cwd, 'tests/server'), { recursive: true });
    await writeFile(join(cwd, file), `
import { expect, test } from 'bun:test';
import { recordSuiteLaunch } from ${JSON.stringify(recorder)};
test('receives the scoped setup', async () => {
  expect(process.env.SYNTHETIC_LANE_SETUP).toBe(process.env.GARCON_TEST_CONTROLLER);
  expect(process.env.GARCON_TEST_EXECUTION_BACKEND).toBe('in-process');
  if (process.env.GARCON_TEST_CONTROLLER === 'original') await recordSuiteLaunch('controller', 'original');
});`);
    for (const controller of ['original', 'rust'] as const) {
      const env = suiteEnvironment(cwd, 'local', [controller, 'original', 'original']);
      const run = await runSuite(cwd, file, join(cwd, 'suite.xml'), env, (files, inherited, launch) => {
        expect(files).toEqual([file]);
        expect(inherited.GARCON_TEST_CONTROLLER).toBe(controller);
        return launch({ ...inherited, SYNTHETIC_LANE_SETUP: controller });
      });
      expect(run.error).toBeUndefined();
      expect([...run.outcomes.values()]).toEqual([['pass']]);
      expect([...(run.launches ?? [])]).toEqual(controller === 'original' ? ['controller:original'] : []);
    }
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
});

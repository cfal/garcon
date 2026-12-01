import { expect, test } from 'bun:test';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { compareOutcomes, junitTestKey, parseJunit, readReports, type JunitFailure } from '../../compare-junit.js';

test('distinguishes same-name cases within a file and classifies their outcomes', () => {
  const xml = `<testsuites><testsuite name="a.test.ts">
    <testcase name="passes &amp; settles" classname="suite" file="tests/a.test.ts" time="0.1" />
    <testcase name="passes &amp; settles" classname="other &amp; suite" file="tests/a.test.ts"><failure type="AssertionError" /></testcase>
    <testcase name="is skipped" file="tests/a.test.ts"><skipped /></testcase>
  </testsuite></testsuites>`;
  const original = parseJunit(xml);
  expect([...original.values()].flat()).toEqual(['pass', 'fail', 'skip']);
  const candidate = parseJunit(xml.replace('<failure type="AssertionError" />', ''));
  expect(compareOutcomes(original, candidate)).toEqual({
    passedBoth: 1, failedBoth: [], skippedBoth: ['tests/a.test.ts > is skipped'], positionalPairings: [],
    differences: [{ test: 'tests/a.test.ts > other & suite > passes & settles', expected: 'fail', actual: 'pass' }],
  });
});

test('pairs repeated Bun parameterized titles by occurrence without losing failures', () => {
  const entry = (body: string) => `<testcase file="tests/executor-cli.test.ts" classname="executor" name="named=%s">${body}</testcase>`;
  const original = parseJunit(entry('<failure/>') + entry(''));
  const same = compareOutcomes(original, original);
  expect(same).toEqual({
    passedBoth: 1, failedBoth: ['tests/executor-cli.test.ts > executor > named=%s (occurrence 1)'], skippedBoth: [], differences: [],
    positionalPairings: [{ test: 'tests/executor-cli.test.ts > executor > named=%s', paired: 2, original: 2, candidate: 2 }],
  });
  const swapped = compareOutcomes(original, parseJunit(entry('') + entry('<failure/>')));
  expect(swapped.differences).toEqual([
    { test: 'tests/executor-cli.test.ts > executor > named=%s (occurrence 1)', expected: 'fail', actual: 'pass' },
    { test: 'tests/executor-cli.test.ts > executor > named=%s (occurrence 2)', expected: 'pass', actual: 'fail' },
  ]);
});

test('rejects duplicate identities across separate reports on the same side', async () => {
  const entry = '<testcase file="tests/a.test.ts" classname="suite" name="joined"/>';
  const xml = `<testsuites><testsuite>${entry}</testsuite></testsuites>`;
  const directory = await mkdtemp(join(tmpdir(), 'parity-junit-'));
  try {
    await writeFile(join(directory, 'first.xml'), xml);
    await writeFile(join(directory, 'second.xml'), xml);
    await expect(readReports(directory)).rejects.toThrow('Duplicate JUnit test across reports: tests/a.test.ts > suite > joined');
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('captures decoded assertion text against the exact JUnit occurrence', () => {
  const failures: JunitFailure[] = [];
  const entry = (body: string) => `<testcase file="tests/a.test.ts" classname="suite" name="repeat">${body}</testcase>`;
  const outcomes = parseJunit(entry('')
    + entry('<failure message="short">AssertionError: expect(&lt;x&gt;)&#10;Expected: &quot;a&quot;&#xA;Received: &amp;#10;</failure>')
    + entry('<error message="timed out" />'), failures);
  const key = junitTestKey('tests/a.test.ts', 'suite', 'repeat');
  expect(outcomes.get(key)).toEqual(['pass', 'fail', 'fail']);
  expect(failures).toEqual([
    { key, index: 1, text: 'AssertionError: expect(<x>)\nExpected: "a"\nReceived: &#10;' },
    { key, index: 2, text: 'timed out' },
  ]);
});

test('the JUnit command fails on shared failures, missing occurrences, and empty reports', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'parity-junit-'));
  try {
    const report = (kind: string) => `<testsuites><testsuite>${kind}</testsuite></testsuites>`;
    const entry = (name: string, detail = '') => `<testcase file="tests/a.test.ts" name="${name}">${detail}</testcase>`;
    const original = join(directory, 'original.xml');
    const candidate = join(directory, 'candidate.xml');
    await writeFile(original, report(entry('named=%s') + entry('named=%s') + entry('shared failure', '<failure/>')));
    await writeFile(candidate, report(entry('named=%s') + entry('shared failure', '<error/>')));
    const run = (other: string) => Bun.spawnSync([process.execPath, join(import.meta.dir, '../../compare-junit.ts'), original, other]);
    const shared = run(original);
    expect(shared.exitCode).toBe(1);
    expect(shared.stdout.toString()).toContain('FAILED BOTH tests/a.test.ts > shared failure');
    const missing = run(candidate);
    expect(missing.exitCode).toBe(1);
    expect(missing.stdout.toString()).toContain('named=%s: paired 1 by position (original=2, candidate=1)');
    expect(missing.stdout.toString()).toContain('named=%s (occurrence 2): original=pass front-door=absent');
    const empty = join(directory, 'empty.xml');
    await writeFile(empty, report(''));
    const noTests = run(empty);
    expect(noTests.exitCode).not.toBe(0);
    expect(noTests.stderr.toString()).toContain('No JUnit test cases');
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

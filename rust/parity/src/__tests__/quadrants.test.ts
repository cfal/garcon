import { expect, test } from 'bun:test';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const cli = join(import.meta.dir, '../../quadrants.ts');
const cases = (...entries: string[]) => `<testsuites><testsuite>${entries.join('')}</testsuite></testsuites>`;
const entry = (name: string, detail = '') => `<testcase file="tests/example.test.ts" name="${name}">${detail}</testcase>`;

test('reports optional quadrants, distinguishes shared failures, and lists sorted differences', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'parity-junit-'));
  try {
    const original = join(directory, 'original.xml');
    const changed = join(directory, 'changed.xml');
    await writeFile(original, cases(entry('zeta'), entry('alpha'), entry('shared failure', '<failure/>'), entry('shared skip', '<skipped/>')));
    await writeFile(changed, cases(entry('zeta', '<skipped/>'), entry('beta'), entry('shared failure', '<error/>'), entry('shared skip', '<skipped/>')));
    const run = (...args: string[]) => Bun.spawnSync([process.execPath, cli, '--original', original, ...args]);
    const diff = run('--rust-local', changed, '--rust-worker', original);
    expect(diff.exitCode).toBe(1);
    expect(diff.stdout.toString()).toBe([
      '| Quadrant | Passed in both | Different outcome | Failed in both | Skipped in both |',
      '| --- | ---: | ---: | ---: | ---: |',
      '| rust-worker | 2 | 0 | 1 | 1 |',
      '| rust-local | 0 | 3 | 1 | 1 |',
      'DIFFERS rust-local: tests/example.test.ts > alpha: original=pass quadrant=absent',
      'DIFFERS rust-local: tests/example.test.ts > beta: original=absent quadrant=pass',
      'DIFFERS rust-local: tests/example.test.ts > zeta: original=pass quadrant=skip',
      '',
    ].join('\n'));
    expect(run('--rust-controller', original, '--rust-both', original).exitCode).toBe(1);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('comparison commands reject empty reports and quadrants requires a candidate', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'parity-junit-'));
  try {
    const empty = join(directory, 'empty.xml');
    const original = join(directory, 'original.xml');
    await writeFile(empty, cases());
    await writeFile(original, cases(entry('one')));
    const run = (file: string, args: readonly string[]) => Bun.spawnSync([process.execPath, join(import.meta.dir, '../..', file), ...args]);
    for (const [file, args] of [
      ['compare-junit.ts', [empty, empty]],
      ['quadrants.ts', ['--original', original, '--rust-worker', empty]],
      ['quadrants.ts', ['--original', empty, '--rust-worker', original]],
    ] as const) {
      const result = run(file, args);
      expect(result.exitCode).not.toBe(0);
      expect(result.stderr.toString()).toContain('No JUnit test cases');
    }
    const absent = run('quadrants.ts', ['--original', original]);
    expect(absent.exitCode).not.toBe(0);
    expect(absent.stderr.toString()).toContain('Supply at least one candidate quadrant');
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

test('both commands report positional pairings and fail on an unmatched occurrence', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'parity-junit-'));
  try {
    const original = join(directory, 'original.xml');
    const shorter = join(directory, 'shorter.xml');
    await writeFile(original, cases(entry('named=%s'), entry('named=%s')));
    await writeFile(shorter, cases(entry('named=%s')));
    for (const [file, args] of [
      ['compare-junit.ts', (candidate: string) => [original, candidate]],
      ['quadrants.ts', (candidate: string) => ['--original', original, '--rust-worker', candidate]],
    ] as const) {
      const run = (candidate: string) => Bun.spawnSync([process.execPath, join(import.meta.dir, '../..', file), ...args(candidate)]);
      const same = run(original);
      expect(same.exitCode).toBe(0);
      expect(same.stdout.toString()).toContain('named=%s: paired 2 by position (original=2, candidate=2)');
      const missing = run(shorter);
      expect(missing.exitCode).toBe(1);
      expect(missing.stdout.toString()).toContain('named=%s: paired 1 by position (original=2, candidate=1)');
      expect(missing.stdout.toString()).toMatch(/named=%s \(occurrence 2\): original=pass (front-door|quadrant)=absent/);
    }
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

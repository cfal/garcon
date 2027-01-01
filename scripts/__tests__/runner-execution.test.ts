import { afterEach, expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { scanServerSuiteFiles, selectServerSuites } from '../../integration-tests/support/server-suite-inventory.ts';
import type { ExecutionBackend } from '../../integration-tests/support/execution-backend.ts';

const root = resolve(import.meta.dir, '../..');
const dirs: string[] = [];

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const SERVER_WEIGHTS = {
  local: [168000, 33000, 11000, 194000, 75000, 67000, 62000, 40000, 193000, 31000, 178000, 144000, 27000, 156000, 113000, 13000],
  'remote-controller-dials': [12000, 28000, 60000, 64000, 134000, 159000, 11000, 148000, 55000, 188000, 171000, 184000, 144000, 112000, 61000, 119000],
  'remote-executor-dials': [155000, 76000, 6000, 199000, 45000, 183000, 113000, 92000, 44000, 60000, 91000, 31000, 28000, 102000, 29000, 96000],
} as const;

const SERVER_EXPECTED: Record<ExecutionBackend, string[][]> = {
  local: [
    ['tests/server/suite-03.test.ts', 'tests/server/suite-04.test.ts', 'tests/server/suite-05.test.ts', 'tests/server/suite-06.test.ts', 'tests/server/suite-10.test.ts'],
    ['tests/server/suite-07.test.ts', 'tests/server/suite-09.test.ts', 'tests/server/suite-15.test.ts'],
    ['tests/server/suite-08.test.ts', 'tests/server/suite-11.test.ts', 'tests/server/suite-12.test.ts', 'tests/server/suite-16.test.ts'],
    ['tests/server/suite-01.test.ts', 'tests/server/suite-02.test.ts', 'tests/server/suite-13.test.ts', 'tests/server/suite-14.test.ts'],
  ],
  'remote-controller-dials': [
    ['tests/server/suite-10.test.ts', 'tests/server/suite-14.test.ts', 'tests/server/suite-16.test.ts'],
    ['tests/server/suite-01.test.ts', 'tests/server/suite-03.test.ts', 'tests/server/suite-05.test.ts', 'tests/server/suite-07.test.ts', 'tests/server/suite-12.test.ts'],
    ['tests/server/suite-02.test.ts', 'tests/server/suite-11.test.ts', 'tests/server/suite-13.test.ts', 'tests/server/suite-15.test.ts'],
    ['tests/server/suite-04.test.ts', 'tests/server/suite-06.test.ts', 'tests/server/suite-08.test.ts', 'tests/server/suite-09.test.ts'],
  ],
  'remote-executor-dials': [
    ['tests/server/suite-02.test.ts', 'tests/server/suite-03.test.ts', 'tests/server/suite-04.test.ts', 'tests/server/suite-05.test.ts', 'tests/server/suite-12.test.ts', 'tests/server/suite-16.test.ts'],
    ['tests/server/suite-06.test.ts', 'tests/server/suite-09.test.ts', 'tests/server/suite-11.test.ts', 'tests/server/suite-14.test.ts', 'tests/server/suite-15.test.ts'],
    ['tests/server/suite-01.test.ts', 'tests/server/suite-07.test.ts', 'tests/server/suite-08.test.ts', 'tests/server/suite-10.test.ts', 'tests/server/suite-13.test.ts'],
  ],
};

const CHROMIUM_WEIGHTS = [100000, 15000, 90000, 20000, 80000, 25000, 70000, 30000, 60000, 35000];
const CHROMIUM_EXPECTED = [
  ['tests/chromium/c-01.test.ts', 'tests/chromium/c-02.test.ts', 'tests/chromium/c-08.test.ts', 'tests/chromium/c-10.test.ts'],
  ['tests/chromium/c-03.test.ts', 'tests/chromium/c-06.test.ts', 'tests/chromium/c-09.test.ts'],
  ['tests/chromium/c-04.test.ts', 'tests/chromium/c-05.test.ts', 'tests/chromium/c-07.test.ts'],
];

function laneWeights(names: string[], values: readonly number[]): Record<string, number> {
  return Object.fromEntries(names.map((name, index) => [name, values[index]!]));
}

function makeSandbox(): { dir: string; integration: string; bin: string; log: string } {
  const dir = mkdtempSync(join(tmpdir(), 'garcon-runner-exec-'));
  dirs.push(dir);
  const integration = join(dir, 'integration-tests');
  const scripts = join(dir, 'scripts');
  const bin = join(dir, 'bin');
  mkdirSync(join(integration, 'tests/server'), { recursive: true });
  mkdirSync(join(integration, 'tests/chromium'), { recursive: true });
  mkdirSync(scripts, { recursive: true });
  mkdirSync(bin, { recursive: true });
  const log = join(dir, 'bun-calls.log');

  const stub = join(bin, 'bun');
  writeFileSync(stub, '#!/bin/sh\nfor a in "$@"; do printf \'%s\\t\' "$a" >> "$BUN_STUB_LOG"; done\nprintf \'\\n\' >> "$BUN_STUB_LOG"\nexit 0\n', { mode: 0o755 });

  writeFileSync(join(scripts, 'suite-shards.ts'), readFileSync(join(root, 'scripts/suite-shards.ts')));
  writeFileSync(join(scripts, 'run-test-files.js'), readFileSync(join(root, 'scripts/run-test-files.js')));
  writeFileSync(join(integration, 'run-server-tests.ts'), readFileSync(join(root, 'integration-tests/run-server-tests.ts')));
  symlinkSync(join(root, 'integration-tests/support'), join(integration, 'support'), 'dir');

  const serverFiles = Array.from({ length: 16 }, (_, i) => `tests/server/suite-${String(i + 1).padStart(2, '0')}.test.ts`);
  const chromiumFiles = Array.from({ length: 10 }, (_, i) => `tests/chromium/c-${String(i + 1).padStart(2, '0')}.test.ts`);
  for (const file of [...serverFiles, ...chromiumFiles]) {
    writeFileSync(join(integration, file), 'throw new Error("synthetic suite must never execute for real");\n');
  }
  writeFileSync(join(scripts, 'suite-durations.json'), JSON.stringify({
    version: 1,
    generatedFrom: { repository: 'synthetic', runIds: [1] },
    lanes: {
      local: laneWeights(serverFiles, SERVER_WEIGHTS.local),
      'remote-controller-dials': laneWeights(serverFiles, SERVER_WEIGHTS['remote-controller-dials']),
      'remote-executor-dials': laneWeights(serverFiles, SERVER_WEIGHTS['remote-executor-dials']),
      chromium: laneWeights(chromiumFiles, CHROMIUM_WEIGHTS),
    },
  }));
  return { dir, integration, bin, log };
}

function spawnRunner(cwd: string, bin: string, log: string, args: string[], env: Record<string, string> = {}) {
  writeFileSync(log, '');
  const result = Bun.spawnSync([process.execPath, ...args], {
    cwd,
    env: {
      ...process.env,
      ...env,
      PATH: `${bin}:${process.env.PATH ?? ''}`,
      BUN_STUB_LOG: log,
    },
    stdout: 'pipe',
    stderr: 'pipe',
  });
  const calls = readFileSync(log, 'utf8').split('\n').filter(Boolean).map(line => line.split('\t').slice(0, -1));
  return { exitCode: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString(), calls };
}

test('server runner executes and lists exactly each backend weighted shard files without passing --shard to Bun', () => {
  const box = makeSandbox();
  const script = join(box.integration, 'run-server-tests.ts');
  for (const backend of ['local', 'remote-controller-dials', 'remote-executor-dials'] as const) {
    const expected = SERVER_EXPECTED[backend];
    const inventory = selectServerSuites(scanServerSuiteFiles(box.integration), backend);
    expect(inventory.length).toBe(16);

    const listedUnion: string[] = [];
    for (let index = 1; index <= expected.length; index++) {
      const listed = spawnRunner(box.integration, box.bin, box.log, [script, `--shard=${index}/${expected.length}`, '--list'], { GARCON_TEST_EXECUTION_BACKEND: backend });
      expect(listed.exitCode, listed.stderr).toBe(0);
      expect(listed.calls).toEqual([]);
      const files = listed.stdout.trim().split('\n').filter(Boolean);
      expect(files).toEqual(expected[index - 1]!);
      listedUnion.push(...files);

      const ran = spawnRunner(box.integration, box.bin, box.log, [script, `--shard=${index}/${expected.length}`, '--max-concurrency=2'], { GARCON_TEST_EXECUTION_BACKEND: backend });
      expect(ran.exitCode, ran.stderr).toBe(0);
      const expectedArgv = [
        'test', '--max-concurrency=1', '--timeout=30000', '--max-concurrency=2',
        ...expected[index - 1]!.map(file => resolve(box.integration, file)),
      ];
      expect(ran.calls).toEqual([expectedArgv]);
      expect(ran.stdout).toContain(`Server integration: ${backend} shard ${index}/${expected.length}, ${expected[index - 1]!.length} of 16 suites`);
    }
    expect([...listedUnion].sort()).toEqual(inventory);
  }
});

test('Chromium runner spawns one Bun process per expected weighted shard file and never passes --shard', () => {
  const box = makeSandbox();
  const script = join(box.dir, 'scripts/run-test-files.js');
  const union: string[] = [];
  for (let index = 1; index <= CHROMIUM_EXPECTED.length; index++) {
    const files = CHROMIUM_EXPECTED[index - 1]!;
    const result = spawnRunner(box.integration, box.bin, box.log, [
      script, 'tests/chromium/*.test.ts', `--shard=${index}/3`, '--max-concurrency=1', '--timeout=120000',
    ]);
    expect(result.exitCode, result.stderr).toBe(0);
    expect(result.stdout).toContain(`Test shard ${index}/3: ${files.length} of 10 files`);
    const expectedCalls = files.map(file => ['test', '--max-concurrency=1', '--timeout=120000', resolve(box.integration, file)]);
    expect(result.calls).toEqual(expectedCalls);
    for (const call of result.calls) expect(call.some(arg => arg.startsWith('--shard'))).toBe(false);
    union.push(...files);
  }
  expect(union.length).toBe(10);
  expect(new Set(union).size).toBe(10);
});

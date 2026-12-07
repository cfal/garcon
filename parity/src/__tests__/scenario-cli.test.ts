import { expect, test } from 'bun:test';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';

const recordingEnv = { ...process.env, TMPDIR: '/tmp' };

for (const mode of ['record', 'replay']) {
  test(`${mode} rejects an unknown scenario`, () => {
    const command = [process.execPath, resolve(import.meta.dir, '../../cli.ts'), mode, '--scenario', 'not-a-scenario'];
    const result = Bun.spawnSync(command, { env: recordingEnv });
    expect(result.exitCode).not.toBe(0);
    expect(result.stderr.toString()).toContain('Unknown scenario: not-a-scenario');
  });
}

const probe = resolve(import.meta.dir, 'fixtures/probe-server.ts');
const cli = resolve(import.meta.dir, '../../cli.ts');
const build = [process.execPath, probe, '--settings-error'].join(' ');
const replay = [process.execPath, cli, 'replay', '--build', build, '--scenario', 'duplicate-http-headers'];

test('native replay under /tmp fails wire mismatches', () => {
  const result = Bun.spawnSync(replay, { env: recordingEnv });
  expect(result.exitCode).toBe(1);
  expect(result.stdout.toString()).toContain('Build: `native`');
  expect(result.stdout.toString()).toContain('FAIL duplicate-http-headers/');
});

test('replay retains an incomplete report and raw frames when the peer closes before the reload terminal', () => {
  const root = mkdtempSync(resolve(tmpdir(), 'parity-replay-evidence-'));
  try {
    const report = resolve(root, 'replay.md');
    const reloads = resolve(root, 'reloads.jsonl');
    const scenario = 'chat-run-reload-seeded';
    const step = 'reject-reload-unknown-chat';
    const result = Bun.spawnSync([process.execPath, cli, 'replay', '--build', `${process.execPath} ${probe} --close-reload`,
      '--scenario', scenario, '--report', report, '--reload-jsonl', reloads], { env: recordingEnv });
    expect(result.exitCode).toBe(1);
    const failure = `scenario ${scenario} failed: ${step}: missing chat-reloaded or client-request-error after peer close 4001 (no reply)`;
    expect(result.stderr.toString()).toContain(failure);
    const evidence = JSON.parse(readFileSync(reloads, 'utf8').trim());
    expect(evidence).toMatchObject({
      scenario, step, stop: 'peer close', rawCount: 1, close: { code: 4001, reason: 'no reply' },
      frames: [{ elapsedMs: expect.any(Number), frame: { type: 'chat-reload-progress', phase: 'preparing', rows: 0 } }],
    });
    const contents = readFileSync(report, 'utf8');
    expect(contents).toContain('Incomplete replay');
    expect(contents).toContain(failure);
    expect(contents).toContain('last phase preparing');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('scenario replay refuses a longer temporary root before comparing any cases', () => {
  const root = mkdtempSync(resolve(tmpdir(), 'parity-scenario-root-'));
  try {
    const result = Bun.spawnSync(replay, { env: { ...process.env, TMPDIR: root } });
    expect(result.exitCode).toBe(2);
    expect(result.stdout.toString()).toBe('');
    expect(result.stderr.toString()).toContain('the recordings assume a 4-byte temporary root (/tmp)');
    expect(result.stderr.toString()).toContain('The root length affects recorded HEAD Content-Length values.');
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test('replay rejects retired differential flags', () => {
  const result = Bun.spawnSync([...replay, '--left', 'original'], { env: recordingEnv });
  expect(result.exitCode).not.toBe(0);
  expect(result.stderr.toString()).toContain('--left');
});

test('record refuses to overwrite the entire corpus', () => {
  const result = Bun.spawnSync([process.execPath, cli, 'record', '--build', build], { env: recordingEnv });
  expect(result.exitCode).toBe(2);
  expect(result.stderr.toString()).toContain('record requires --scenario');
});

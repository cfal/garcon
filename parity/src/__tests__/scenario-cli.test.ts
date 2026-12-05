import { expect, test } from 'bun:test';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';

const recordingEnv = { ...process.env, TMPDIR: '/tmp' };

for (const mode of ['record', 'replay']) {
  test(`${mode} rejects an unknown scenario`, () => {
    const command = [process.execPath, resolve(import.meta.dir, '../../cli.ts'), mode, '--scenario', 'not-a-scenario'];
    if (mode === 'record') command.push('--any-bun');
    const result = Bun.spawnSync(command, { env: recordingEnv });
    expect(result.exitCode).not.toBe(0);
    expect(result.stderr.toString()).toContain('Unknown scenario: not-a-scenario');
  });
}

const probe = resolve(import.meta.dir, 'fixtures/probe-server.ts');
const cli = resolve(import.meta.dir, '../../cli.ts');
const build = [process.execPath, probe, '--settings-error'].join(' ');
const replay = [process.execPath, cli, 'replay', '--build', build, '--scenario', 'duplicate-http-headers'];

test('replay under /tmp uses the native approval label and still fails real mismatches', () => {
  const result = Bun.spawnSync(replay, { env: recordingEnv });
  expect(result.exitCode).toBe(1);
  expect(result.stdout.toString()).toContain('Build: `native`');
  expect(result.stdout.toString()).toContain('FAIL duplicate-http-headers/');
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

test('replay does not allow changing the native approval label', () => {
  for (const option of [['--label', 'garcon-server']]) {
    const result = Bun.spawnSync([...replay, ...option]);
    expect(result.exitCode).not.toBe(0);
    expect(result.stderr.toString()).toContain(option[0]!);
  }
});

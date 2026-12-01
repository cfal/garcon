import { expect, test } from 'bun:test';
import { resolve } from 'node:path';

for (const mode of ['record', 'replay']) {
  test(`${mode} rejects an unknown scenario`, () => {
    const command = [process.execPath, resolve(import.meta.dir, '../../cli.ts'), mode, '--scenario', 'not-a-scenario'];
    if (mode === 'record') command.push('--any-bun');
    const result = Bun.spawnSync(command);
    expect(result.exitCode).not.toBe(0);
    expect(result.stderr.toString()).toContain('Unknown scenario: not-a-scenario');
  });
}

const probe = resolve(import.meta.dir, 'fixtures/probe-server.ts');
const cli = resolve(import.meta.dir, '../../cli.ts');
const build = [process.execPath, probe, '--settings-error'].join(' ');
const replay = [process.execPath, cli, 'replay', '--build', build, '--scenario', 'duplicate-http-headers'];

test('a native build takes the native approval label implicitly and still fails mismatches', () => {
  const result = Bun.spawnSync(replay);
  expect(result.exitCode).toBe(1);
  expect(result.stdout.toString()).toContain('Build: `native`');
  expect(result.stdout.toString()).toContain('FAIL duplicate-http-headers/');
});

test('replay does not allow changing the native approval label or excusing mismatches', () => {
  for (const option of [['--label', 'garcon-server'], ['--allow-unported']]) {
    const result = Bun.spawnSync([...replay, ...option]);
    expect(result.exitCode).not.toBe(0);
    expect(result.stderr.toString()).toContain(option[0]!);
  }
});

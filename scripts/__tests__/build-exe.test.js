import { describe, expect, test } from 'bun:test';
import path from 'node:path';
import { compileOptionsForTarget } from '../build-exe.js';
import { rustLaunch, selectRustBinaries } from '../rust-packaging.js';

describe('compileOptionsForTarget', () => {
  test('uses Bun target resolution when no executable is configured', () => {
    expect(compileOptionsForTarget('linux-x64', 'dist/garcon', {})).toEqual({
      target: 'bun-linux-x64-baseline',
      outfile: 'dist/garcon',
    });
  });

  test('uses the configured executable for the requested target', () => {
    expect(compileOptionsForTarget('linux-x64', 'dist/garcon', {
      GARCON_BUN_COMPILE_LINUX_X64_EXECUTABLE: ' ./targets/bun ',
      GARCON_BUN_COMPILE_WINDOWS_X64_EXECUTABLE: './targets/bun.exe',
    })).toEqual({
      target: 'bun-linux-x64-baseline',
      outfile: 'dist/garcon',
      executablePath: path.resolve('./targets/bun'),
    });
  });
});

describe('Rust packaging', () => {
  const target = (name, kind) => ({ name, targets: [{ name, kind: [kind] }] });
  const packages = [
    target('garcon-server', 'bin'),
    target('garcon-executor', 'bin'),
    target('garcon-controller', 'bin'),
    target('garcon-cli', 'lib'),
  ];

  test('packages the CLI when its executable target lands, not while it is library-only', () => {
    const required = ['garcon-server', 'garcon-executor', 'garcon-controller'];
    expect(selectRustBinaries(packages, required, ['garcon-cli'])).toEqual(required);
    expect(selectRustBinaries([...packages, target('garcon-cli', 'bin')], required, ['garcon-cli']))
      .toEqual([...required, 'garcon-cli']);
  });

  test('an explicitly requested role must have an executable target', () => {
    expect(() => selectRustBinaries(packages, ['garcon-cli'])).toThrow('This checkout has no garcon-cli binary target.');
  });

  test('the combined server starts in native mode and keeps its arguments and environment', () => {
    const args = ['--port', '0'];
    const env = { GARCON_RS_CONTROLLER: 'original', GARCON_CONFIG_DIR: '/workspace' };
    expect(rustLaunch(args, env)).toEqual({
      binary: 'garcon-server', args, env: { ...env, GARCON_RS_CONTROLLER: 'native' },
    });
  });

  test.each(['executor', 'controller', 'cli'])('runs the standalone %s without its launcher selector', (role) => {
    const env = { GARCON_CONFIG_DIR: '/workspace' };
    expect(rustLaunch([role, '--help'], env)).toEqual({
      binary: `garcon-${role}`, args: ['--help'], env,
    });
  });
});

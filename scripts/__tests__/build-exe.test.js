import { describe, expect, test } from 'bun:test';
import path from 'node:path';
import { compileOptionsForTarget } from '../build-exe.js';
import { rustLaunch, selectRustBinaries, shippedRustProfile } from '../rust-packaging.js';

const repoRoot = path.resolve(import.meta.dir, '../..');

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
    const env = { GARCON_CONFIG_DIR: '/workspace' };
    expect(rustLaunch(args, env)).toEqual({
      binary: 'garcon-server', args, env,
    });
  });

  test.each(['executor', 'controller', 'cli'])('runs the standalone %s without its launcher selector', (role) => {
    const env = { GARCON_CONFIG_DIR: '/workspace' };
    expect(rustLaunch([role, '--help'], env)).toEqual({
      binary: `garcon-${role}`, args: ['--help'], env,
    });
  });

  test('shipped builds use a dist profile that keeps unwinding and symbols and leaves release at its defaults', async () => {
    const manifest = Bun.TOML.parse(await Bun.file(path.join(repoRoot, 'rust/Cargo.toml')).text());
    expect(manifest.profile).toEqual({
      [shippedRustProfile]: { inherits: 'release', lto: 'thin', 'codegen-units': 1, panic: 'unwind' },
    });
  });

  test('CI smoke-tests and replays the binaries built with the shipped profile', async () => {
    const workflow = Bun.YAML.parse(await Bun.file(path.join(repoRoot, '.github/workflows/rust-parity.yml')).text());
    const packaging = workflow.jobs['rust-dist'];
    const run = (name) => packaging.steps.find((step) => step.name === name);
    const binaries = `rust/target/${shippedRustProfile}`;
    expect(run('Build the shipped binaries').run).toEndWith(
      `--profile ${shippedRustProfile} --bin garcon-server --bin garcon-executor --bin garcon-controller --bin garcon-cli`);
    expect(run('Run native smoke suites').env.GARCON_SMOKE_RELEASE_DIR).toBe(`\${{ github.workspace }}/${binaries}`);
    expect(run('Package the static Linux executor').run).toBe('bun scripts/build-exe.js --rust --static-executor');
    expect(run('Verify and smoke-test the static executor with the host controller').run)
      .toContain(`bun scripts/smoke-rust-processes.js ${binaries} --static-executor "$binary"`);
    expect(run('Replay recordings against the original').run).toBe('bun run parity:replay');
    expect(run('Replay recordings against the native controller').run)
      .toBe(`bun rust/parity/cli.ts replay --build ${binaries}/garcon-server --report rust/parity/replay-report-native.md`);
    expect(JSON.stringify(packaging)).not.toContain('target/release');
    const tests = workflow.jobs['rust-parity'].steps.filter((step) => step.run?.startsWith('cargo test'));
    expect(tests.length).toBeGreaterThan(0);
    for (const step of tests) expect(step.run).toMatch(/ --release(?: |$)/);
  });
});

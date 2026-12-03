import { describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { compileOptionsForTarget } from '../build-exe.js';
import { requireRustBinaries, rustBundleBinaries, shippedRustProfile, writeBundleChecksums } from '../rust-packaging.js';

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

  test('the bundle requires all four executable targets', () => {
    expect(rustBundleBinaries).toEqual(['garcon-server', 'garcon-controller', 'garcon-executor', 'garcon-cli']);
    const workspace = [...packages, target('garcon-cli', 'bin')];
    expect(requireRustBinaries(workspace, rustBundleBinaries)).toEqual(rustBundleBinaries);
    expect(() => requireRustBinaries(packages, rustBundleBinaries)).toThrow('This checkout has no garcon-cli binary target.');
  });

  test('the bundle checksums cover bin and web/build and verify from the bundle root', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'garcon-bundle-sums-'));
    try {
      const files = ['bin/garcon-server', 'bin/garcon-cli', 'web/build/index.html', 'web/build/_app/immutable/app.js'];
      for (const file of files) {
        await mkdir(path.dirname(path.join(root, file)), { recursive: true });
        await writeFile(path.join(root, file), `synthetic ${file}`);
      }
      await writeBundleChecksums(root);
      const listed = (await readFile(path.join(root, 'SHA256SUMS'), 'utf8')).trimEnd().split('\n').map((line) => line.split('  ')[1]);
      expect(listed).toEqual([...files].sort());
      const check = Bun.spawnSync(['sha256sum', '--check', '--strict', 'SHA256SUMS'], { cwd: root, stdout: 'pipe', stderr: 'pipe' });
      expect(check.exitCode).toBe(0);
      await writeFile(path.join(root, 'bin/garcon-cli'), 'changed');
      expect(Bun.spawnSync(['sha256sum', '--check', '--strict', '--quiet', 'SHA256SUMS'], { cwd: root, stdout: 'pipe', stderr: 'pipe' }).exitCode).not.toBe(0);
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });

  test('plain start points at the native binary instead of starting the TypeScript server', async () => {
    const { scripts } = JSON.parse(await Bun.file(path.join(repoRoot, 'package.json')).text());
    const result = Bun.spawnSync([process.execPath, 'run', 'start'], { cwd: repoRoot, stdout: 'pipe', stderr: 'pipe' });
    expect(result.exitCode).not.toBe(0);
    expect(result.stderr.toString()).toContain('cargo run --release -p garcon-server --');
    for (const name of ['server', 'help', 'cli', 'build-exe:rust']) expect(scripts[name]).toBeUndefined();
    expect(scripts['start:original']).toBe('bun scripts/start.js');
    expect(scripts['server:original']).toBe('bun legacy/server/main.ts');
    expect(Object.entries(scripts).filter(([, command]) => /server\/main\.ts|scripts\/start\.js|--original/.test(command))
      .every(([name]) => name.includes(':original'))).toBe(true);
  });

  test('shipped builds use a dist profile that keeps unwinding and symbols and leaves release at its defaults', async () => {
    const manifest = Bun.TOML.parse(await Bun.file(path.join(repoRoot, 'Cargo.toml')).text());
    expect(manifest.profile).toEqual({
      [shippedRustProfile]: { inherits: 'release', lto: 'thin', 'codegen-units': 1, panic: 'unwind' },
    });
  });

  test('all four shipped binaries select mimalloc only on musl', async () => {
    const musl = 'cfg(target_env = "musl")';
    for (const name of rustBundleBinaries) {
      const crate = path.join(repoRoot, 'crates', name);
      const manifest = Bun.TOML.parse(await Bun.file(path.join(crate, 'Cargo.toml')).text());
      const tables = [['unconditional', manifest], ...Object.entries(manifest.target ?? {})];
      const allocatorDependencies = tables.flatMap(([target, table]) =>
        ['dependencies', 'build-dependencies', 'dev-dependencies'].flatMap(kind =>
          table[kind]?.mimalloc ? [[target, kind, table[kind].mimalloc]] : []));
      expect(allocatorDependencies).toEqual([[musl, 'dependencies', { workspace: true }]]);

      const source = await Bun.file(path.join(crate, 'src/main.rs')).text();
      expect(source.match(/#\[\s*global_allocator\s*\]/g)).toHaveLength(1);
      expect(source).toContain(`#[${musl}]\n#[global_allocator]\nstatic ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;`);
    }
  });

  test('CI smoke-tests and replays the binaries built with the shipped profile', async () => {
    const workflow = Bun.YAML.parse(await Bun.file(path.join(repoRoot, '.github/workflows/rust-parity.yml')).text());
    const packaging = workflow.jobs['rust-dist'];
    const run = (name) => packaging.steps.find((step) => step.name === name);
    const binaries = `target/${shippedRustProfile}`;
    expect(run('Build the shipped binaries')['working-directory']).toBeUndefined();
    expect(run('Build the shipped binaries').run).toEndWith(
      `--profile ${shippedRustProfile} --bin garcon-server --bin garcon-executor --bin garcon-controller --bin garcon-cli`);
    expect(run('Run native smoke suites').env.GARCON_SMOKE_RELEASE_DIR).toBe(`\${{ github.workspace }}/${binaries}`);
    expect(run('Package the static Linux executor').run).toBe('bun scripts/build-exe.js --static-executor');
    expect(run('Verify and smoke-test the static executor with the host controller').run)
      .toContain(`bun scripts/smoke-rust-processes.js ${binaries} --static-executor "$binary"`);
    expect(run('Replay recordings against the original').run).toBe('bun run parity:replay');
    expect(run('Replay recordings against the native controller').run)
      .toBe(`bun parity/cli.ts replay --build ${binaries}/garcon-server --report parity/replay-report-native.md`);
    expect(JSON.stringify(packaging)).not.toContain('target/release');
    const tests = workflow.jobs['rust-parity'].steps.filter((step) => step.run?.startsWith('cargo test'));
    expect(tests.length).toBeGreaterThan(0);
    for (const step of tests) {
      expect(step['working-directory']).toBeUndefined();
      expect(step.run).toMatch(/ --release(?: |$)/);
    }
  });

  test('Rust formatting and Linux and Windows GNU Clippy run independently of parity', async () => {
    const workflow = async (name) => Bun.YAML.parse(await Bun.file(path.join(repoRoot, `.github/workflows/${name}.yml`)).text());
    const parity = await workflow('rust-parity');
    const lint = await workflow('rust-lint');
    expect(lint.on).toEqual(parity.on);
    expect(lint.permissions).toEqual({ contents: 'read' });
    expect(Object.keys(lint.jobs)).toEqual(['rust-lint']);
    const job = lint.jobs['rust-lint'];
    expect(job['runs-on']).toBe('ubuntu-latest');
    expect(job.needs).toBeUndefined();
    expect(job.if).toBeUndefined();
    expect(job.permissions).toBeUndefined();
    expect(job['continue-on-error']).toBeUndefined();
    for (const step of job.steps) {
      expect(step.if).toBeUndefined();
      expect(step.permissions).toBeUndefined();
      expect(step['continue-on-error']).toBeUndefined();
    }
    const commands = job.steps.map(step => step.run ?? '');
    expect(commands).toContain('cargo fmt --all --check');
    expect(commands).toContain('cargo clippy --locked --release --all-targets -- -D warnings');
    expect(commands).toContain('cargo clippy --locked --release --target x86_64-pc-windows-gnu --all-targets -- -D warnings');
    expect(job.steps.find(step => step.name === 'Set up Rust').with.targets).toBe('x86_64-pc-windows-gnu');
    expect(parity.jobs['rust-parity'].steps.map(step => step.run ?? '').join('\n')).not.toMatch(/cargo (?:fmt|clippy)\b/);
  });
});

import { describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { compileOptionsForTarget } from '../build-exe.js';
import { requireRustBinaries, rustBundleBinaries, shippedRustProfile, writeBundleChecksums } from '../rust-packaging.js';

const repoRoot = path.resolve(import.meta.dir, '../..');
const readWorkflow = async (name) => Bun.YAML.parse(await Bun.file(path.join(repoRoot, `.github/workflows/${name}.yml`)).text());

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

  test('CI smoke-tests and replays the binaries built with the shipped profile', async () => {
    const parity = await readWorkflow('rust-parity');
    const packaging = (await readWorkflow('rust-dist')).jobs['rust-dist'];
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
    const tests = parity.jobs['rust-parity'].steps.filter((step) => step.run?.startsWith('cargo test'));
    expect(tests.length).toBeGreaterThan(0);
    for (const step of tests) {
      expect(step['working-directory']).toBeUndefined();
      expect(step.run).toMatch(/ --release(?: |$)/);
    }
  });

  test('PR distribution validation uses only verified same-run inputs and builds just the test probe', async () => {
    const build = await readWorkflow('build-exe');
    const parity = await readWorkflow('rust-parity');
    const dist = await readWorkflow('rust-dist');
    const uses = './.github/workflows/rust-dist.yml';
    const permissions = { contents: 'read' };
    const pullRequest = "github.event_name == 'pull_request'";
    const notPullRequest = "github.event_name != 'pull_request'";
    expect(build.jobs['rust-dist']).toEqual({
      needs: ['version', 'build-exe'], if: pullRequest, permissions, uses,
      with: { 'artifact-version': '${{ needs.version.outputs.version }}' },
    });
    expect(parity.jobs['rust-dist']).toEqual({ if: notPullRequest, permissions, uses });
    for (const [name, job] of Object.entries(build.jobs)) {
      if (name !== 'rust-dist') expect([job.needs].flat()).not.toContain('rust-dist');
    }
    expect(Object.keys(dist.on)).toEqual(['workflow_call']);
    expect(Object.keys(dist.on.workflow_call)).toEqual(['inputs']);
    expect(Object.keys(dist.jobs)).toEqual(['rust-dist']);
    const job = dist.jobs['rust-dist'];
    expect(job.permissions).toEqual(permissions);
    expect(job.if).toBeUndefined();
    expect(job['continue-on-error']).toBeUndefined();
    const steps = job.steps;
    expect(steps[0].with).toEqual({ 'persist-credentials': false });
    const downloads = steps.filter((step) => step.uses?.startsWith('actions/download-artifact@'));
    expect(downloads.map(step => step.with)).toEqual([
      { name: 'garcon-v${{ inputs.artifact-version }}-linux-x64', path: 'dist-input/bundle' },
      { name: 'garcon-executor-v${{ inputs.artifact-version }}-linux-x86_64-musl', path: 'dist-input/static-executor' },
    ]);
    const prOnly = [...downloads.map(step => step.name), 'Verify and stage the downloaded binaries'];
    const buildOnly = ['Build the shipped binaries', 'Install the x86-64 musl toolchain', 'Package the static Linux executor'];
    expect(steps.filter(step => step.if === pullRequest).map(step => step.name)).toEqual(prOnly);
    expect(steps.filter(step => step.if === notPullRequest).map(step => step.name)).toEqual(buildOnly);
    expect(steps.filter(step => step.if).map(step => step.name).sort()).toEqual([...prOnly, ...buildOnly].sort());
    for (const step of steps) expect(step['continue-on-error']).toBeUndefined();
    expect(steps.filter(step => step.run?.startsWith('cargo build')).map(step => [step.name, step.if])).toEqual([
      ['Build the shipped binaries', notPullRequest], ['Build the CLI IPC test probe', undefined],
    ]);
    const probe = steps.findIndex(step => step.name === 'Build the CLI IPC test probe');
    expect(steps[probe].run).toBe('cargo build --locked --profile dist -p garcon-cli --example ipc-restart-probe');
    expect(steps.slice(probe + 1, probe + 5).map(step => step.name)).toEqual([
      ...prOnly, 'Exercise native CLI discovery over Unix sockets',
    ]);
    expect(steps[probe + 3].run).toBe('bun scripts/stage-rust-dist-inputs.js dist-input/bundle dist-input/static-executor');
  });

  test('Rust formatting and Linux and Windows GNU Clippy run independently of parity', async () => {
    const parity = await readWorkflow('rust-parity');
    const lint = await readWorkflow('rust-lint');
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

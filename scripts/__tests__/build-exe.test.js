import { describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import { requireRustBinaries, rustBundleBinaries, shippedRustProfile, stageIsolatedCli, writeBundleChecksums } from '../rust-packaging.js';

for (const name of ['garcon-cli', 'garcon-cli.exe']) {
  test(`source builds stage and refresh only ${name}`, async () => {
    const bin = await mkdtemp(path.join(os.tmpdir(), 'garcon-source-'));
    try {
      const cli = path.join(bin, name);
      const isolated = path.join(bin, 'garcon-cli-only');
      await writeFile(path.join(bin, 'other-tool'), 'unrelated');
      for (const version of ['first', 'updated']) {
        await writeFile(cli, version, { mode: 0o755 });
        await stageIsolatedCli(cli);
        expect(await readdir(isolated)).toEqual([name]);
        expect(await readFile(path.join(isolated, name), 'utf8')).toBe(version);
      }
      expect(await readFile(path.join(bin, 'other-tool'), 'utf8')).toBe('unrelated');
    } finally {
      await rm(bin, { recursive: true, force: true });
    }
  });
}

const repoRoot = path.resolve(import.meta.dir, '../..');
const readWorkflow = async (name) => Bun.YAML.parse(await Bun.file(path.join(repoRoot, `.github/workflows/${name}.yml`)).text());

const pullRequest = "github.event_name == 'pull_request'";
const notPullRequest = "github.event_name != 'pull_request'";

function expectDistSteps(steps) {
  const run = (name, command, options) => ({ name, run: command, ...options });
  const action = (name, id, inputs, options) => ({
    ...(name && { name }),
    uses: expect.stringMatching(new RegExp(`^${id}@[0-9a-f]{40}$`)),
    with: inputs,
    ...options,
  });
  const workspace = '${{ github.workspace }}';
  const binaries = `target/${shippedRustProfile}`;
  const ipcSmoke = `bun crates/garcon-cli/tests/oracles/ipc-controller-smoke.ts ${binaries}/garcon-controller ${binaries}/garcon-cli`;
  expect(steps).toEqual([
    action('Check out repository', 'actions/checkout', { 'persist-credentials': false }),
    action('Set up Bun', 'oven-sh/setup-bun', { 'bun-version': '1.4.3' }),
    action('Set up Rust', 'dtolnay/rust-toolchain', { toolchain: '1.99.1' }),
    action(undefined, 'Swatinem/rust-cache', { key: `\${{ ${pullRequest} && 'dist-probe' || 'dist-build' }}` }),
    run('Install dependencies', 'bun install --frozen-lockfile'),
    run('Install pinned scripted CLI fixtures', 'bun install --cwd integration-tests --frozen-lockfile'),
    run('Build the shipped binaries',
      `cargo build --locked --profile ${shippedRustProfile} --bin garcon-executor --bin garcon-controller --bin garcon-cli`,
      { if: notPullRequest }),
    run('Build the CLI IPC test probe', `cargo build --locked --profile ${shippedRustProfile} -p garcon-cli --example ipc-restart-probe`),
    action('Download the same-run Linux x64 Rust bundle', 'actions/download-artifact',
      { name: 'garcon-v${{ inputs.artifact-version }}-linux-x64', path: 'dist-input/bundle' }, { if: pullRequest }),
    action('Download the same-run static Linux executor', 'actions/download-artifact',
      { name: 'garcon-executor-v${{ inputs.artifact-version }}-linux-x86_64-musl', path: 'dist-input/static-executor' }, { if: pullRequest }),
    run('Verify and stage the downloaded binaries', 'bun scripts/stage-rust-dist-inputs.js dist-input/bundle dist-input/static-executor',
      { if: pullRequest }),
    run('Exercise native CLI discovery over Unix sockets', `bun crates/garcon-cli/tests/oracles/ipc-client.ts ${binaries}/garcon-cli`),
    run('Check private controller IPC and public browser isolation', `${ipcSmoke}\n${ipcSmoke} --configured-origin\n`),
    run('Test independent native CLI restarts in both dial directions', String.raw`set -o pipefail
log="$RUNNER_TEMP/cli-ipc-restart.log"
bun test --max-concurrency=1 integration-tests/tests/server/executor-cli-ipc-restart.test.ts 2>&1 | tee "$log"
grep -Eq '^\s*4 pass\s*$' "$log"
if grep -Eq '^\s*[1-9][0-9]* skip\s*$' "$log"; then
  echo 'No native CLI restart case may be skipped' >&2
  exit 1
fi
`, {
      env: {
        GARCON_TEST_CONTROLLER: 'rust', GARCON_TEST_WORKER: 'rust',
        GARCON_TEST_RUST_CONTROLLER_BINARY: `${workspace}/${binaries}/garcon-controller`,
        GARCON_TEST_RUST_EXECUTOR_BINARY: `${workspace}/${binaries}/garcon-executor`,
        GARCON_TEST_RUST_CLI_BINARY: `${workspace}/${binaries}/garcon-cli`,
        GARCON_TEST_RUST_CLI_PROBE: `${workspace}/${binaries}/examples/ipc-restart-probe`,
      },
    }),
    run('Verify remote provider credential release on the shipped controller without Local', String.raw`set -euo pipefail
test "$GARCON_TEST_CONTROLLER:$GARCON_TEST_WORKER" = rust:rust
sha256sum "$GARCON_TEST_RUST_CONTROLLER_BINARY" "$GARCON_TEST_RUST_EXECUTOR_BINARY"
fresh='releases an assigned Direct Chat Completions credential without a Local integration'
handoff='continues on the assigned Direct Chat Completions profile after a promptless handoff'
for lane in remote-controller-dials remote-executor-dials; do
  log="$RUNNER_TEMP/remote-provider-credentials-$lane.log"
  bun test --max-concurrency=1 tests/server/remote-provider-credential-release.test.ts \
    -t "($fresh|$handoff).*\($lane\)$" 2>&1 | tee "$log"
  grep -Eq '^\s*2 pass\s*$' "$log"
  if grep -Eq '^\s*[1-9][0-9]* skip\s*$' "$log"; then exit 1; fi
  grep -Fq "(pass) $fresh ($lane)" "$log"
  grep -Fq "(pass) $handoff ($lane)" "$log"
done
`, {
      'working-directory': 'integration-tests',
      env: {
        GARCON_TEST_CONTROLLER: 'rust', GARCON_TEST_WORKER: 'rust',
        GARCON_TEST_RUST_CONTROLLER_BINARY: `${workspace}/${binaries}/garcon-controller`,
        GARCON_TEST_RUST_EXECUTOR_BINARY: `${workspace}/${binaries}/garcon-executor`,
      },
    }),
    run('Verify executor capabilities with and without Local in both dial directions', String.raw`set -euo pipefail
sha256sum "$GARCON_TEST_RUST_CONTROLLER_BINARY" "$GARCON_TEST_RUST_EXECUTOR_BINARY"
log="$RUNNER_TEMP/standalone-remote-capabilities.log"
bun test --max-concurrency=1 tests/server/standalone-remote-capabilities.test.ts 2>&1 | tee "$log"
grep -Eq '^\s*3 pass\s*$' "$log"
if grep -Eq '^\s*[1-9][0-9]* skip\s*$' "$log"; then exit 1; fi
`, {
      'working-directory': 'integration-tests',
      env: {
        GARCON_TEST_CONTROLLER: 'rust', GARCON_TEST_WORKER: 'rust',
        GARCON_TEST_RUST_CONTROLLER_BINARY: `${workspace}/${binaries}/garcon-controller`,
        GARCON_TEST_RUST_EXECUTOR_BINARY: `${workspace}/${binaries}/garcon-executor`,
      },
    }),
    run('Verify executor continuity on the shipped controller in both dial directions', String.raw`set -euo pipefail
test "$GARCON_TEST_CONTROLLER:$GARCON_TEST_WORKER" = rust:rust
sha256sum "$GARCON_TEST_RUST_CONTROLLER_BINARY" "$GARCON_TEST_RUST_EXECUTOR_BINARY" "$GARCON_TEST_RUST_CLI_BINARY"
suites=(
  tests/server/executor-rpc-continuity.test.ts
  tests/server/executor-scripted-permission-reconnect.test.ts
  tests/server/executor-scripted-steer-reconnect.test.ts
  tests/server/executor-queue-reconnect.test.ts
  tests/server/executor-restart.test.ts
  tests/server/executor-bulk-reconnect.test.ts
  tests/server/executor-scripted-worker-replacement.test.ts
)
for lane in remote-controller-dials remote-executor-dials; do
  log="$RUNNER_TEMP/standalone-continuity-$lane.log"
  bun test --max-concurrency=1 "${'${suites[@]}'}" -t "\($lane\)$" 2>&1 | tee "$log"
  grep -Eq '^\s*12 pass\s*$' "$log"
  if grep -Eq '^\s*[1-9][0-9]* skip\s*$' "$log"; then exit 1; fi
done
`, {
      'working-directory': 'integration-tests',
      env: {
        GARCON_TEST_CONTROLLER: 'rust', GARCON_TEST_WORKER: 'rust',
        GARCON_TEST_RUST_CONTROLLER_BINARY: `${workspace}/${binaries}/garcon-controller`,
        GARCON_TEST_RUST_EXECUTOR_BINARY: `${workspace}/${binaries}/garcon-executor`,
        GARCON_TEST_RUST_CLI_BINARY: `${workspace}/${binaries}/garcon-cli`,
      },
    }),
    run('Verify the managed Local worker on the shipped controller', String.raw`set -euo pipefail
test "$GARCON_TEST_CONTROLLER:$GARCON_TEST_WORKER" = rust:rust
sha256sum "$GARCON_TEST_RUST_CONTROLLER_BINARY" "$GARCON_TEST_RUST_EXECUTOR_BINARY" "$GARCON_TEST_RUST_CLI_BINARY"
log="$RUNNER_TEMP/managed-local.log"
bun test --max-concurrency=1 tests/server/support-contract.test.ts tests/server/claude-scripted-interrupt.test.ts \
  -t 'root removal \(local\)$|TLV5-L07\.03-CLAUDE-SCRIPTED-01' 2>&1 | tee "$log"
grep -Eq '^\s*2 pass\s*$' "$log"
if grep -Eq '^\s*[1-9][0-9]* skip\s*$' "$log"; then exit 1; fi
grep -Fq '(pass) integration support contracts > runs cleanup after controller and worker termination but before root removal (local)' "$log"
grep -Fq '(pass) scripted Claude interrupt lifecycle > [TLV5-L07.03-CLAUDE-SCRIPTED-01] fences a held Claude reply at the applicable Reload boundary' "$log"
`, {
      'working-directory': 'integration-tests',
      env: {
        GARCON_TEST_CONTROLLER: 'rust', GARCON_TEST_WORKER: 'rust',
        GARCON_TEST_RUST_CONTROLLER_BINARY: `${workspace}/${binaries}/garcon-controller`,
        GARCON_TEST_RUST_EXECUTOR_BINARY: `${workspace}/${binaries}/garcon-executor`,
        GARCON_TEST_RUST_CLI_BINARY: `${workspace}/${binaries}/garcon-cli`,
      },
    }),
    run('Install the x86-64 musl toolchain', [
      'sudo apt-get update', 'sudo apt-get install -y --no-install-recommends build-essential musl-tools binutils file',
      'rustup target add --toolchain 1.99.1 x86_64-unknown-linux-musl', '',
    ].join('\n'), { if: notPullRequest }),
    run('Package the static Linux executor', 'bun scripts/build-exe.js --static-executor', { if: notPullRequest }),
    run('Verify and smoke-test the static executor with the host controller', String.raw`set -euo pipefail
directory=dist/rust-static-executor
name=garcon-executor-linux-x86_64-musl
binary="$directory/$name"
(cd "$directory" && sha256sum --check --strict "$name.sha256")
file "$binary"
ldd "$binary" || true
headers=$(readelf -lW -dW "$binary")
printf '%s\n' "$headers"
if grep -Eq '^[[:space:]]*INTERP[[:space:]]|\(NEEDED\)' <<< "$headers"; then
  echo "Static executor has an ELF interpreter or a shared library dependency" >&2
  exit 1
fi
bun scripts/smoke-rust-processes.js ${binaries} --static-executor "$binary"
`),
    action('Upload the static Linux executor', 'actions/upload-artifact', {
      name: 'garcon-executor-linux-x86_64-musl', path: 'dist/rust-static-executor/', 'if-no-files-found': 'error',
    }),
    run('Replay recordings against the native controller',
      `bun parity/cli.ts replay --build ${binaries}/garcon-controller --report "$RUNNER_TEMP/replay-native.md" --reload-jsonl "$RUNNER_TEMP/replay-native-reloads.jsonl"`,
      { id: 'replay_native' }),
    action('Upload native replay failure evidence', 'actions/upload-artifact', {
      name: 'native-replay-failure-${{ github.run_attempt }}',
      path: '${{ runner.temp }}/replay-native.md\n${{ runner.temp }}/replay-native-reloads.jsonl\n',
      'if-no-files-found': 'error',
    }, { if: "failure() && steps.replay_native.outcome == 'failure'" }),
    run('Check the committed native replay report', 'diff -u parity/replay-report-native.md "$RUNNER_TEMP/replay-native.md"'),
  ]);
}

const codeModeReleaseStep = {
  name: 'Test deep Code Mode programs on the release stack budgets',
  shell: 'bash',
  run: String.raw`set -o pipefail
cargo test --locked --release -p garcon-agent-codex --lib code_mode_command_parser | tee "$RUNNER_TEMP/code-mode-lib.log"
grep -q '^test result: ok\. 28 passed; 0 failed; 0 ignored;' "$RUNNER_TEMP/code-mode-lib.log"
cargo test --locked --release -p garcon-agent-codex --test cases code_mode_command_parser | tee "$RUNNER_TEMP/code-mode-cases.log"
grep -q '^test result: ok\. 10 passed; 0 failed; 0 ignored;' "$RUNNER_TEMP/code-mode-cases.log"
`,
};

function expectParityTestProfiles(steps) {
  const build = steps.findIndex(step => step.run === 'cargo build --locked --release --workspace');
  expect(build).toBeGreaterThanOrEqual(0);
  expect(steps[build + 1]).toEqual(codeModeReleaseStep);
  const commands = steps.filter(step => step.name !== codeModeReleaseStep.name).flatMap(step =>
    (step.run ?? '').split('\n').filter(line => /^\s*cargo test\b/.test(line)).map(line => ({ step, line })));
  expect(commands.length).toBeGreaterThan(0);
  for (const { step, line } of commands) {
    expect(step['working-directory']).toBeUndefined();
    expect(line).toMatch(/ --profile ci-test(?: |$)/);
    expect(line).not.toMatch(/ --release(?: |$)/);
  }
}

describe('Rust packaging', () => {
  const target = (name, kind) => ({ name, targets: [{ name, kind: [kind] }] });
  const packages = [
    target('garcon-executor', 'bin'),
    target('garcon-controller', 'bin'),
    target('garcon-cli', 'lib'),
  ];

  test('the bundle requires all three executable targets', () => {
    expect(rustBundleBinaries).toEqual(['garcon-controller', 'garcon-executor', 'garcon-cli']);
    const workspace = [...packages, target('garcon-cli', 'bin')];
    expect(requireRustBinaries(workspace, rustBundleBinaries)).toEqual(rustBundleBinaries);
    expect(() => requireRustBinaries(packages, rustBundleBinaries)).toThrow('This checkout has no garcon-cli binary target.');
  });

  test('the bundle checksums cover bin and web/build and verify from the bundle root', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'garcon-bundle-sums-'));
    try {
      const files = ['bin/garcon-controller', 'bin/garcon-cli', 'web/build/index.html', 'web/build/_app/immutable/app.js'];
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

  test('plain start points at the native binary and no scripts offer the original server', async () => {
    const { scripts } = JSON.parse(await Bun.file(path.join(repoRoot, 'package.json')).text());
    const result = Bun.spawnSync([process.execPath, 'run', 'start'], { cwd: repoRoot, stdout: 'pipe', stderr: 'pipe' });
    expect(result.exitCode).not.toBe(0);
    expect(result.stderr.toString()).toContain('target/release/garcon-controller [options]');
    for (const name of ['server', 'help', 'cli', 'build-exe:rust']) expect(scripts[name]).toBeUndefined();
    expect(Object.keys(scripts).filter(name => name.includes(':original'))).toEqual([]);
  });

  test('rejects the retired packaging mode', () => {
    const result = Bun.spawnSync([process.execPath, 'scripts/build-exe.js', '--original'], { cwd: repoRoot });
    expect(result.exitCode).toBe(1);
    expect(result.stderr.toString()).toContain('Use no options for the Rust bundle or --static-executor');
  });

  test('shipped builds use a dist profile that keeps unwinding and symbols and leaves release at its defaults', async () => {
    const manifest = Bun.TOML.parse(await Bun.file(path.join(repoRoot, 'Cargo.toml')).text());
    expect(manifest.profile).toEqual({
      [shippedRustProfile]: { inherits: 'release', lto: 'thin', 'codegen-units': 1, panic: 'unwind' },
      'ci-test': { inherits: 'release', 'debug-assertions': true, 'overflow-checks': true },
    });
  });

  test('every shipped binary selects mimalloc only on musl', async () => {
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

  test('Rust Parity runs workspace tests on the overflow-checked CI profile without differential replay', async () => {
    const parity = await readWorkflow('rust-parity');
    const steps = parity.jobs['rust-parity'].steps;
    expectParityTestProfiles(steps);
    expect(steps.map(step => step.run ?? '').join('\n')).not.toMatch(/unit replay-all|known-differences-inventory/);
  });

  test.each([
    ['drops the release Code Mode stack step', steps => steps.filter(step => step.name !== codeModeReleaseStep.name)],
    ['runs the Code Mode stack step on ci-test', steps => steps.map(step => step.name === codeModeReleaseStep.name
      ? { ...step, run: step.run.replaceAll('--release', '--profile ci-test') } : step)],
    ['runs the Code Mode stack step before the release build', steps => {
      const step = steps.find(({ name }) => name === codeModeReleaseStep.name);
      return [step, ...steps.filter(other => other !== step)];
    }],
    ['runs the workspace unit tests on release', steps => steps.map(step => step.name === 'Run Rust unit tests'
      ? { ...step, run: step.run.replace('cargo test --locked --profile ci-test', 'cargo test --locked --release') } : step)],
  ])('rejects a Rust Parity workflow that %s', async (_, plant) => {
    const steps = (await readWorkflow('rust-parity')).jobs['rust-parity'].steps;
    const planted = plant(steps);
    expect(planted).not.toEqual(steps);
    expect(() => expectParityTestProfiles(planted)).toThrow();
  });

  test('PR distribution validation uses only verified same-run inputs and builds just the test probe', async () => {
    const build = await readWorkflow('build-exe');
    const parity = await readWorkflow('rust-parity');
    const dist = await readWorkflow('rust-dist');
    const uses = './.github/workflows/rust-dist.yml';
    const permissions = { contents: 'read' };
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
    expectDistSteps(job.steps);
  });

  test.each([
    'Check private controller IPC and public browser isolation',
    'Test independent native CLI restarts in both dial directions',
    'Verify remote provider credential release on the shipped controller without Local',
    'Verify executor capabilities with and without Local in both dial directions',
    'Verify executor continuity on the shipped controller in both dial directions',
    'Verify the managed Local worker on the shipped controller',
    'Upload the static Linux executor',
    'Replay recordings against the native controller',
    'Upload native replay failure evidence',
    'Check the committed native replay report',
  ])('rejects a reusable dist workflow without %s', async (removed) => {
    const dist = await readWorkflow('rust-dist');
    const steps = dist.jobs['rust-dist'].steps;
    const planted = steps.filter(step => step.name !== removed);
    expect(planted).toHaveLength(steps.length - 1);
    expect(() => expectDistSteps(planted)).toThrow();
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

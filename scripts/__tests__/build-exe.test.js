import { describe, expect, test } from 'bun:test';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { requireRustBinaries, rustBundleBinaries, shippedRustProfile } from '../rust-packaging.js';

const repoRoot = path.resolve(import.meta.dir, '../..');
const readWorkflow = async (name) => Bun.YAML.parse(await Bun.file(path.join(repoRoot, `.github/workflows/${name}.yml`)).text());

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
    action(undefined, 'Swatinem/rust-cache', { key: 'dist-probe' }),
    run('Install dependencies', 'bun install --frozen-lockfile'),
    run('Install pinned scripted CLI fixtures', 'bun install --cwd integration-tests --frozen-lockfile'),
    run('Build the packaged worker probe', 'bun scripts/packaged-worker-probe.js'),
    run('Build the CLI IPC test probe', `cargo build --locked --profile ${shippedRustProfile} -p garcon-cli --example ipc-restart-probe`),
    action('Download the same-run Linux x64 Rust bundle', 'actions/download-artifact',
      { name: 'garcon-v${{ inputs.artifact-version }}-linux-x86_64-glibc', path: 'dist-input/bundle' }),
    action('Download the same-run static Linux executor', 'actions/download-artifact',
      { name: 'garcon-executor-v${{ inputs.artifact-version }}-linux-x86_64-musl', path: 'dist-input/static-executor' }),
    run('Verify and stage the downloaded binaries', 'bun scripts/stage-rust-dist-inputs.js dist-input/bundle dist-input/static-executor'),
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
bun scripts/smoke-rust-processes.js ${binaries} --static-executor "$directory/garcon-executor-linux-x86_64-musl"
`),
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
bun scripts/check-cargo-test-names.ts "$RUNNER_TEMP/code-mode-lib.log" \
  code_mode_command_parser::deep_input_tests::on_a_1_mib_stack::arrays_max \
  code_mode_command_parser::deep_input_tests::on_a_1_mib_stack::blocks_max \
  code_mode_command_parser::deep_input_tests::on_a_1_mib_stack::call_args_max \
  code_mode_command_parser::deep_input_tests::on_a_1_mib_stack::not_chain_max \
  code_mode_command_parser::deep_input_tests::on_a_1_mib_stack::parens_1000 \
  code_mode_command_parser::deep_input_tests::on_a_1_mib_stack::parens_4000 \
  code_mode_command_parser::deep_input_tests::on_a_1_mib_stack::parens_max \
  code_mode_command_parser::deep_input_tests::on_a_1_mib_stack::ternary_max \
  code_mode_command_parser::deep_input_tests::on_a_2_mib_stack::arrays_max \
  code_mode_command_parser::deep_input_tests::on_a_2_mib_stack::blocks_max \
  code_mode_command_parser::deep_input_tests::on_a_2_mib_stack::call_args_max \
  code_mode_command_parser::deep_input_tests::on_a_2_mib_stack::not_chain_max \
  code_mode_command_parser::deep_input_tests::on_a_2_mib_stack::parens_1000 \
  code_mode_command_parser::deep_input_tests::on_a_2_mib_stack::parens_4000 \
  code_mode_command_parser::deep_input_tests::on_a_2_mib_stack::parens_max \
  code_mode_command_parser::deep_input_tests::on_a_2_mib_stack::ternary_max \
  code_mode_command_parser::deep_input_tests::on_an_8_mib_stack::arrays_max \
  code_mode_command_parser::deep_input_tests::on_an_8_mib_stack::blocks_max \
  code_mode_command_parser::deep_input_tests::on_an_8_mib_stack::call_args_max \
  code_mode_command_parser::deep_input_tests::on_an_8_mib_stack::not_chain_max \
  code_mode_command_parser::deep_input_tests::on_an_8_mib_stack::parens_1000 \
  code_mode_command_parser::deep_input_tests::on_an_8_mib_stack::parens_4000 \
  code_mode_command_parser::deep_input_tests::on_an_8_mib_stack::parens_max \
  code_mode_command_parser::deep_input_tests::on_an_8_mib_stack::ternary_max \
  code_mode_command_parser::tests::a_panic_on_the_inline_path_yields_no_projection_and_the_next_call_projects \
  code_mode_command_parser::tests::a_panic_on_the_projection_thread_yields_no_projection \
  code_mode_command_parser::tests::a_projection_thread_that_cannot_start_yields_no_projection \
  code_mode_command_parser::tests::recursive_shapes_just_below_the_inline_cutoff_run_inline_on_every_caller_stack
cargo test --locked --release -p garcon-agent-codex --test cases code_mode_command_parser | tee "$RUNNER_TEMP/code-mode-cases.log"
bun scripts/check-cargo-test-names.ts "$RUNNER_TEMP/code-mode-cases.log" \
  code_mode_command_parser::code_mode_projection_matches_acorn \
  code_mode_command_parser::deep_sources_without_a_command_return_none_on_every_caller_stack \
  code_mode_command_parser::deepest_reporters_at_the_size_limit_project_on_every_caller_stack \
  code_mode_command_parser::fork_rewrite_cuts_a_deep_projected_batch_on_the_smallest_stack \
  code_mode_command_parser::fork_rewrite_keeps_deep_input_as_a_plain_exec_entry \
  code_mode_command_parser::hostile_input_stream_child \
  code_mode_command_parser::hostile_inputs_in_sequence_release_each_grown_stack \
  code_mode_command_parser::live_conversion_renders_deep_input_as_a_plain_exec_row \
  code_mode_command_parser::regex_literals_project_up_to_the_bracket_bound \
  code_mode_command_parser::rollout_import_renders_deep_input_as_a_plain_exec_row
`,
};

const paritySteps = jobs => Object.values(jobs).flatMap(job => job.steps);

function expectParityTestProfiles(jobs) {
  const release = jobs['release-checks'].steps;
  const build = release.findIndex(step => step.run === 'cargo build --locked --release --workspace');
  expect(build).toBeGreaterThanOrEqual(0);
  expect(release[build + 1]).toEqual(codeModeReleaseStep);
  const commands = paritySteps(jobs).filter(step => step.name !== codeModeReleaseStep.name).flatMap(step =>
    (step.run ?? '').split('\n').filter(line => /^\s*cargo test\b/.test(line)).map(line => ({ step, line })));
  expect(commands.length).toBeGreaterThan(0);
  for (const { step, line } of commands) {
    expect(step['working-directory']).toBeUndefined();
    expect(line).toMatch(/ --profile ci-test(?: |$)/);
    expect(line).not.toMatch(/ --release(?: |$)/);
    expect(line).not.toMatch(/ (?:-p|--package)[ =]/);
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

  test('plain start points at the native binary and no scripts offer the original server', async () => {
    const { scripts } = JSON.parse(await Bun.file(path.join(repoRoot, 'package.json')).text());
    expect(scripts['rust:test']).toBe('cargo build --locked --profile dev -p garcon-monty-worker --example garcon-eval-test-host && cargo test --locked');
    const result = Bun.spawnSync([process.execPath, 'run', 'start'], { cwd: repoRoot, stdout: 'pipe', stderr: 'pipe' });
    expect(result.exitCode).not.toBe(0);
    expect(result.stderr.toString()).toContain('target/release/garcon-controller [options]');
    for (const name of ['server', 'help', 'cli', 'build-exe:rust']) expect(scripts[name]).toBeUndefined();
    expect(Object.keys(scripts).filter(name => name.includes(':original'))).toEqual([]);
  });

  test('shipped builds use a dist profile that keeps unwinding and symbols and leaves release at its defaults', async () => {
    const manifest = Bun.TOML.parse(await Bun.file(path.join(repoRoot, 'Cargo.toml')).text());
    expect(manifest.profile).toEqual({
      [shippedRustProfile]: { inherits: 'release', lto: 'thin', 'codegen-units': 1, panic: 'unwind' },
      'ci-test': {
        inherits: 'release',
        'opt-level': 0,
        'debug-assertions': true,
        'overflow-checks': true,
        package: { '*': { 'opt-level': 1 } },
      },
    });
  });

  test('both hosts dispatch script workers and only the worker and CLI select jemalloc on musl', async () => {
    const musl = 'cfg(target_env = "musl")';
    const allocator = 'tikv-jemallocator';
    for (const name of [...rustBundleBinaries, 'garcon-monty-worker']) {
      const crate = path.join(repoRoot, 'crates', name);
      const worker = name === 'garcon-monty-worker';
      const source = await Bun.file(path.join(crate, worker ? 'src/allocator.rs' : 'src/main.rs')).text();
      const manifest = Bun.TOML.parse(await Bun.file(path.join(crate, 'Cargo.toml')).text());
      const tables = [['unconditional', manifest], ...Object.entries(manifest.target ?? {})];
      const allocatorDependencies = tables.flatMap(([target, table]) =>
        ['dependencies', 'build-dependencies', 'dev-dependencies'].flatMap(kind =>
          table[kind]?.[allocator] ? [[target, kind, table[kind][allocator]]] : []));
      if (name === 'garcon-controller' || name === 'garcon-executor') {
        expect(source).toContain('garcon_monty_worker::dispatch();');
        expect(source).not.toMatch(/#\[\s*global_allocator\s*\]/);
        expect(allocatorDependencies).toEqual([]);
        continue;
      }
      expect(source.match(/#\[\s*global_allocator\s*\]/g)).toHaveLength(1);
      expect(allocatorDependencies).toEqual([[musl, 'dependencies', { workspace: true }]]);
      if (worker) {
        expect(source).toContain(`#[${musl}]\nstatic HEAP: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;`);
        expect(source).toContain('#[cfg(not(target_env = "musl"))]\nstatic HEAP: std::alloc::System = std::alloc::System;');
        expect(source).toContain('#[global_allocator]\nstatic ALLOCATOR: MeteredAllocator = MeteredAllocator;');
        continue;
      }
      expect(source).toContain(`#[${musl}]\n#[global_allocator]\nstatic ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;`);
    }
  });

  test.skipIf(process.platform === 'win32')('smoke checks both installed hosts and fails when the second probe runs no tests', async () => {
    const directory = await mkdtemp(path.join(tmpdir(), 'garcon probe '));
    try {
      const controller = path.join(directory, 'garcon-controller');
      const executor = path.join(directory, 'garcon-executor-linux-x86_64-musl');
      const log = path.join(directory, 'calls');
      for (const host of [controller, executor]) {
        await writeFile(host, `#!/bin/sh
echo "$0 $*" >> "$CALLS"
cat "$NOTICES"
`, { mode: 0o755 });
      }
      await mkdir(path.join(directory, 'smoke'));
      await writeFile(path.join(directory, 'smoke/packaged_worker'), `#!/bin/sh
echo "$PACKAGED_WORKER $*" >> "$CALLS"
passed=0
if [ "$PACKAGED_WORKER" = "$CONTROLLER" ]; then passed=1; fi
echo "test result: ok. $passed passed; 0 failed;"
`, { mode: 0o755 });
      const result = Bun.spawnSync([process.execPath, 'scripts/smoke-rust-processes.js', directory, '--static-executor', executor], {
        cwd: repoRoot, timeout: 15000, stdout: 'pipe', stderr: 'pipe',
        env: { ...process.env, CARGO_TARGET_DIR: directory, CALLS: log, CONTROLLER: controller,
          NOTICES: path.join(repoRoot, 'THIRD_PARTY_NOTICES.txt') },
      });
      expect(result.exitCode).not.toBe(0);
      expect(result.stderr.toString()).toContain('0 passed');
      expect((await readFile(log, 'utf8')).trim().split('\n')).toEqual([controller, executor].flatMap(host =>
        [`${host} --licenses`, `${host} --ignored --exact packaged_worker`]));
    } finally {
      await rm(directory, { recursive: true, force: true });
    }
  });

  test.each([
    ['rust-parity', 'rust-parity', 'ci-test'],
    ['rust-windows', 'windows-smoke', 'dev'],
    ['rust-macos', 'macos-smoke', 'dev'],
    ['rust-property-exploration', 'explore', 'ci-test'],
    ['storage-decision-gate', 'capture-storage-evidence', 'release'],
    ['rust-coverage', 'rust-coverage', 'dev'],
  ])('%s builds the profile-specific script evaluation test host before Rust tests', async (workflow, job, profile) => {
    const { steps } = (await readWorkflow(workflow)).jobs[job];
    const stage = steps.findIndex(step => step.run === `cargo build --locked --profile ${profile} -p garcon-monty-worker --example garcon-eval-test-host`);
    expect(stage).toBeGreaterThanOrEqual(0);
    if (workflow === 'rust-coverage') {
      expect(steps[stage].env.CARGO_TARGET_DIR).toBe('${{ github.workspace }}/target/llvm-cov-target');
    }
    if (workflow === 'storage-decision-gate') {
      expect(steps[stage].if).toBe('inputs.capture');
      const capture = steps.find(step => step.run?.includes('docker run')).run;
      expect(capture).toContain('target=/usr/local/bin/storage-gate,readonly');
      expect(capture).toContain('/usr/local/bin/storage-gate storage_decision_gate::direct::captures_direct_storage');
      expect(capture).not.toContain('garcon-eval-test-host');
    }
    expect(stage).toBeLessThan(steps.findIndex(step => /cargo (test|llvm-cov) /.test(step.run ?? '')));
  });

  test.each([
    ['rust-macos', 'macos-smoke'],
    ['rust-windows', 'windows-smoke'],
  ])('%s runs native confinement and parent loss probes', async (workflow, job) => {
    const { steps } = (await readWorkflow(workflow)).jobs[job];
    const build = steps.findIndex(step => step.run === 'bun scripts/packaged-worker-probe.js');
    expect(build).toBeGreaterThanOrEqual(0);
    expect(build).toBeLessThan(steps.findIndex(step => step.run?.includes('scripts/smoke-rust-processes.js')));
    expect(steps).toContainEqual({
      name: 'Test worker confinement and cleanup on parent loss',
      run: 'cargo test --locked -p garcon-eval-client --lib --test supervision',
    });
  });

  test('Rust Parity saves a new test build cache when the workspace profiles change', async () => {
    const { jobs } = await readWorkflow('rust-parity');
    const cache = jobs['rust-parity'].steps.find(step => step.uses?.startsWith('Swatinem/rust-cache@'));
    expect(cache.with).toEqual({ key: "${{ hashFiles('Cargo.toml') }}" });
  });

  test('Rust Parity runs workspace tests on the overflow-checked CI profile without differential replay', async () => {
    const parity = await readWorkflow('rust-parity');
    expectParityTestProfiles(parity.jobs);
    expect(paritySteps(parity.jobs).map(step => step.run ?? '').join('\n')).not.toMatch(/unit replay-all|known-differences-inventory/);
  });

  test.each([
    ['drops the release Code Mode stack step', steps => steps.filter(step => step.name !== codeModeReleaseStep.name)],
    ['runs the Code Mode stack step on ci-test', steps => steps.map(step => step.name === codeModeReleaseStep.name
      ? { ...step, run: step.run.replaceAll('--release', '--profile ci-test') } : step)],
    ['runs the Code Mode stack step before the release build', steps => {
      const step = steps.find(({ name }) => name === codeModeReleaseStep.name);
      return step ? [step, ...steps.filter(other => other !== step)] : steps;
    }],
    ['runs the workspace unit tests on release', steps => steps.map(step => step.name === 'Run Rust unit tests'
      ? { ...step, run: step.run.replace('cargo test --locked --profile ci-test', 'cargo test --locked --release') } : step)],
    ['recompiles the workspace for one package', steps => steps.map(step => step.name === 'Run the long transcript render comparisons'
      ? { ...step, run: step.run.replace('--profile ci-test', '--profile ci-test -p garcon-chats') } : step)],
  ])('rejects a Rust Parity workflow that %s', async (_, plant) => {
    const { jobs } = await readWorkflow('rust-parity');
    const planted = Object.fromEntries(Object.entries(jobs).map(([name, job]) =>
      [name, { ...job, steps: plant(job.steps) }]));
    expect(planted).not.toEqual(jobs);
    expect(() => expectParityTestProfiles(planted)).toThrow();
  });

  test('distribution validation uses only verified same-run inputs and builds only test probes', async () => {
    const build = await readWorkflow('build-exe');
    const parity = await readWorkflow('rust-parity');
    const dist = await readWorkflow('rust-dist');
    const uses = './.github/workflows/rust-dist.yml';
    const permissions = { contents: 'read' };
    expect(build.jobs['rust-dist']).toEqual({
      needs: ['version', 'build-exe'], permissions, uses,
      if: "(github.event_name == 'pull_request' && !contains(needs.version.outputs.skip, ',linux_dist,')) || (github.event_name == 'push' && github.ref_type == 'branch') || github.event_name == 'workflow_dispatch'",
      with: { 'artifact-version': '${{ needs.version.outputs.version }}' },
    });
    expect(parity.jobs['rust-dist']).toBeUndefined();
    for (const [name, job] of Object.entries(build.jobs)) {
      expect([job.needs].flat().includes('rust-dist')).toBe(name === 'canary');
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
    for (const [index, step] of job.steps.entries()) {
      expect(step.if).toBe(index < 2 ? undefined : "${{ !contains(steps.plan.outputs.skip, ',rust_lint,') }}");
      expect(step.permissions).toBeUndefined();
      expect(step['continue-on-error']).toBeUndefined();
    }
    const commands = job.steps.map(step => step.run ?? '');
    expect(commands).toContain('cargo fmt --all --check');
    expect(commands).toContain('cargo clippy --locked --release --all-targets -- -D warnings');
    expect(commands).toContain('cargo clippy --locked --release --target x86_64-pc-windows-gnu --all-targets -- -D warnings');
    expect(job.steps.find(step => step.name === 'Set up Rust').with.targets).toBe('x86_64-pc-windows-gnu');
    expect(paritySteps(parity.jobs).map(step => step.run ?? '').join('\n')).not.toMatch(/cargo (?:fmt|clippy)\b/);
  });
});

test('ARM smoke packaging is dispatch-only and isolated from build-exe', async () => {
  const smoke = await readWorkflow('rust-windows');
  const job = smoke.jobs['linux-aarch64-musl'];
  expect(job.if).toBe("github.event_name == 'workflow_dispatch' && inputs.smoke == 'linux-aarch64-musl'");
  expect(smoke.permissions).toEqual({ contents: 'read' });
  expect(job.steps.at(-1).with.name).toBe('smoke-aarch64-musl');
  expect(JSON.stringify(await readWorkflow('build-exe'))).not.toContain('smoke-aarch64-musl');
});

test('Windows dist smoke is manual and cannot upload a release bundle', async () => {
  const smoke = await readWorkflow('rust-windows');
  const job = smoke.jobs['windows-x64-dist'];
  expect(job.if).toBe("github.event_name == 'workflow_dispatch' && inputs.smoke == 'windows-x64-dist'");
  expect(smoke.on.workflow_dispatch.inputs.smoke.default).toBe('windows-smoke');
  const build = job.steps.find(step => step.name === 'Build Windows x64 dist bundle');
  expect(build.shell).toBe('bash');
  expect(build.run).toContain('git_bash=$(cygpath -am "$BASH")');
  expect(build.run).toContain('GARCON_XTASK_BASH="$git_bash" cargo xtask dist windows-x64');
  expect(job.steps.at(-1).with.name).toBe('smoke-windows-x64');
  expect(JSON.stringify(await readWorkflow('build-exe'))).not.toContain('smoke-windows-x64');
});

import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import ts from 'typescript';
import { scenarios } from '../../integration-tests/acceptance/catalog.ts';
import { DISTRIBUTION_SERVER_SUITES } from '../../integration-tests/support/server-suite-inventory.ts';

const root = resolve(import.meta.dir, '../..');
const scripts = directory => JSON.parse(readFileSync(resolve(root, directory, 'package.json'), 'utf8')).scripts;
const rootScripts = scripts('.');
const integrationScripts = scripts('integration-tests');
const distributionSuites = Object.keys(DISTRIBUTION_SERVER_SUITES).map(name =>
  `integration-tests/tests/server/${name}.test.ts`);
const directoryLanes = [
  { directory: 'sacs', timeout: 120000 },
  { directory: 'e2e', timeout: 60000 },
  { directory: 'live/claude', timeout: 120000 },
  { directory: 'live/codex', timeout: 240000 },
  { directory: 'live/opencode', timeout: 180000 },
  { directory: 'bombadil', timeout: 180000 },
];
const lanes = [
  { name: 'contract', include: ['contract/__tests__/*.test.js'] },
  { name: 'scripts', include: ['scripts/__tests__/*.test.js'] },
  { name: 'scripts typescript', include: ['scripts/__tests__/*.test.ts'] },
  { name: 'parity', include: ['parity/src/__tests__/*.test.ts'] },
  { name: 'native launcher', include: ['native/tests/*.test.js'] },
  { name: 'web logic', include: ['web/src/**/*.logic.test.ts'] },
  { name: 'web ui', include: ['web/src/**/*.test.ts'], exclude: ['web/src/**/*.logic.test.ts'] },
  { name: 'integration server', include: ['integration-tests/tests/server/*.test.{ts,js}'], exclude: distributionSuites },
  { name: 'integration distribution', include: distributionSuites },
  ...directoryLanes.map(({ directory }) => ({
    name: directory, include: [`integration-tests/tests/${directory}/**/*.{test,spec}.{js,jsx,ts,tsx}`],
  })),
  { name: 'acceptance', include: ['integration-tests/tests/acceptance/*.test.ts'] },
  { name: 'chromium', include: ['integration-tests/tests/chromium/*.test.ts'] },
  { name: 'webkit', include: ['integration-tests/tests/webkit/*.test.ts'] },
  { name: 'windows teardown probe', include: ['integration-tests/tests/windows/ipc-teardown-probe.test.ts'] },
  { name: 'search scale', include: ['integration-tests/tests/search-gate/transcript-search-v9-scale-gate.test.ts'] },
  { name: 'search endurance', include: ['integration-tests/tests/search-gate/transcript-search-v9-endurance.test.ts'] },
];
const pattern = name => lanes.find(lane => lane.name === name).include[0];
const integrationPattern = name => pattern(name).replace(/^integration-tests\//, '');

function owners(file, definitions = lanes) {
  return definitions.filter(lane => lane.include.some(pattern => new Bun.Glob(pattern).match(file))
    && !lane.exclude?.some(pattern => new Bun.Glob(pattern).match(file))).map(lane => lane.name);
}

test('inventory patterns match the executable discovery commands', () => {
  expect(rootScripts.test).toBe('bun run test:server && bun run --cwd native test && bun run --cwd web test');
  expect(rootScripts['test:server']).toBe(`bun test ./${pattern('contract')} && bun test ./${pattern('scripts')} && bun test ./${pattern('scripts typescript')} && bun test ./${pattern('parity')} && bun run test:transcript-inventory`);
  expect(rootScripts.acceptance).toBe('bun scripts/acceptance-run.ts');
  expect([...new Bun.Glob(pattern('acceptance')).scanSync({ cwd: root })].sort())
    .toEqual(scenarios
      .map(({ id }) => pattern('acceptance').replace('*', id)).sort());
  expect(scripts('web').test).toBe('vitest run');
  expect(scripts('native').test).toBe(`bun test ${pattern('native launcher').replace(/^native\//, '')}`);
  for (const [name, target] of [
    ['integration', 'test'], ['integration:server', 'test:server'], ['integration:e2e', 'test:e2e'],
    ['integration:chromium', 'test:chromium'], ['integration:webkit', 'test:webkit'], ['search-gate', 'test:search-gate'],
    ['search-endurance', 'test:search-endurance'], ['live', 'test:live'],
    ['bombadil', 'test:bombadil'],
    ...['claude', 'codex', 'opencode'].map(agent => [`live:${agent}`, `test:live:${agent}`]),
  ]) {
    expect(rootScripts[`test:${name}`]).toBe(`bun scripts/prepare-integration-binaries.js && bun run --cwd integration-tests ${target}`);
  }
  expect(integrationScripts).toMatchObject({
    test: 'bun run test:server',
    'test:server': 'bun run test:server:lane && bun run test:sacs',
    'test:server:lane': 'bun run run-server-tests.ts',
    'test:chromium': `bun ../scripts/run-test-files.js '${integrationPattern('chromium')}' --max-concurrency=1 --timeout=120000`,
    'test:webkit': `bun ../scripts/run-test-files.js '${integrationPattern('webkit')}' --max-concurrency=1 --timeout=120000`,
    'test:search-gate': `bun test --max-concurrency=1 --timeout=900000 ${integrationPattern('search scale')}`,
    'test:search-endurance': `bun test --max-concurrency=1 --timeout=2400000 ${integrationPattern('search endurance')}`,
    'test:live': 'bun run test:live:claude && bun run test:live:codex && bun run test:live:opencode',
  });
  for (const { directory, timeout } of directoryLanes) {
    expect(integrationScripts[`test:${directory.replace('/', ':')}`])
      .toBe(`bun test --max-concurrency=1 --timeout=${timeout} tests/${directory}`);
  }
  const windowsSmoke = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/rust-windows.yml'), 'utf8'));
  expect(windowsSmoke.jobs['windows-smoke'].steps.some(({ run }) =>
    run?.split('\n').includes(`bun test ${pattern('windows teardown probe')}`))).toBe(true);
  const cwd = resolve(root, 'integration-tests');
  const runner = Bun.spawnSync([process.execPath, 'run-server-tests.ts', '--list'], {
    cwd, env: { ...process.env, GARCON_TEST_EXECUTION_BACKEND: 'local', GARCON_TEST_CONTROLLER: 'rust' },
  });
  expect(runner.exitCode).toBe(0);
  expect(runner.stdout.toString().trim().split('\n')).toEqual(
    [...new Bun.Glob(integrationPattern('integration server')).scanSync({ cwd })]
      .filter(file => owners(`integration-tests/${file}`).includes('integration server')).sort(),
  );

  const config = ts.createSourceFile('vitest.config.ts', readFileSync(resolve(root, 'web/vitest.config.ts'), 'utf8'), ts.ScriptTarget.Latest, true);
  const patterns = [];
  function visit(node) {
    if (ts.isPropertyAssignment(node) && node.name.getText(config) === 'coverage') return;
    if (ts.isPropertyAssignment(node) && ['include', 'exclude'].includes(node.name.getText(config))
      && ts.isArrayLiteralExpression(node.initializer)) {
      const values = node.initializer.elements.filter(ts.isStringLiteral).map(value => value.text);
      if (values.some(value => value.startsWith('src/'))) patterns.push([node.name.getText(config), values]);
    }
    ts.forEachChild(node, visit);
  }
  visit(config);
  expect(patterns).toEqual([
    ['include', [pattern('web logic').replace(/^web\//, '')]],
    ['exclude', lanes.find(lane => lane.name === 'web ui').exclude.map(value => value.replace(/^web\//, ''))],
    ['include', [pattern('web ui').replace(/^web\//, '')]],
  ]);
});

test('every repository test file belongs to exactly one primary lane', () => {
  const result = Bun.spawnSync(['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard'], { cwd: root });
  expect(result.exitCode).toBe(0);
  const files = [...new Set(result.stdout.toString().split('\0'))]
    .filter(file => /\.(?:test|spec)\.[cm]?[jt]sx?$/.test(file));
  expect(files.length).toBeGreaterThan(1200);
  expect(files.flatMap(file => owners(file).length === 1 ? [] : [`${file}: ${owners(file).join(', ') || 'UNDISCOVERED'}`]))
    .toEqual([]);
});

test('native Linux and Windows CI require the three workspace-write shutdown topologies', () => {
  const parityBuild = 'cargo build --locked --profile ci-test --workspace --bins --example workspace-shutdown-process';
  for (const [workflow, job, profile, fixtureBuild, guards, executorBuild] of [
    ['rust-parity', 'rust-parity', 'ci-test', parityBuild, [], parityBuild],
    ['rust-windows', 'windows-smoke', 'debug', 'cargo build --locked -p garcon-controller --example workspace-shutdown-process',
      ['if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }'],
      'cargo build --locked -p garcon-controller -p garcon-executor -p garcon-cli'],
  ]) {
    const { jobs } = Bun.YAML.parse(readFileSync(resolve(root, `.github/workflows/${workflow}.yml`), 'utf8'));
    const commands = [
      fixtureBuild,
      ...guards,
      `bun scripts/test-workspace-writes-shutdown.ts target/${profile}`,
    ];
    const steps = jobs[job].steps.filter(step => step.if === undefined
      && step.run?.trimEnd() === commands.join('\n'));
    expect(steps, `${workflow}/${job}`).toHaveLength(1);
    const built = jobs[job].steps.findIndex(step => step.if === undefined
      && step.run?.split('\n').includes(executorBuild));
    expect(built, `${workflow}/${job} builds garcon-executor`).toBeGreaterThanOrEqual(0);
    expect(built, `${workflow}/${job} builds garcon-executor first`).toBeLessThanOrEqual(jobs[job].steps.indexOf(steps[0]));
  }
});

test('Windows runs both managed Local cases', () => {
  const { jobs } = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/rust-windows.yml'), 'utf8'));
  const { steps } = jobs['windows-smoke'];
  const managed = steps.findIndex(step => step.run?.includes('managed_local::'));
  expect(managed).toBeGreaterThanOrEqual(0);
  const step = steps[managed];
  expect(step.if).toBeUndefined();
  expect(step.shell).toBe('bash');
  expect(step.run.trimEnd()).toBe(String.raw`set -euo pipefail
cargo test --locked -p garcon-executor --test integration -- --exact \
  managed_local::managed_local_runs_the_same_bulk_script_step_without_a_provider \
  managed_local::closing_stdin_stops_a_connected_worker_on_every_platform | tee "$RUNNER_TEMP/managed-local.log"
bun scripts/check-cargo-test-names.ts "$RUNNER_TEMP/managed-local.log" \
  managed_local::closing_stdin_stops_a_connected_worker_on_every_platform \
  managed_local::managed_local_runs_the_same_bulk_script_step_without_a_provider`);
});

test('native Windows CI runs all seven provider job witnesses', () => {
  const { jobs } = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/rust-windows.yml'), 'utf8'));
  const commands = String.raw`log="$RUNNER_TEMP/provider-jobs.log"
status=0
cargo test --locked -p garcon-agents-common --lib lifecycle::process_group::windows_tests:: -- --test-threads=1 --show-output > "$log" 2>&1 || status=$?
cat "$log"
if [ "$status" -ne 0 ]; then exit "$status"; fi
grep -Fxq 'test lifecycle::process_group::windows_tests::both_constructors_assign_before_resume ... ok' "$RUNNER_TEMP/provider-jobs.log"
grep -Fxq 'test lifecycle::process_group::windows_tests::assignment_denied_never_runs_provider ... ok' "$RUNNER_TEMP/provider-jobs.log"
grep -Fxq 'test lifecycle::process_group::windows_tests::cancelled_launch_never_resumes ... ok' "$RUNNER_TEMP/provider-jobs.log"
grep -Fxq 'test lifecycle::process_group::windows_tests::cancel_drop_and_reader_unwind_close_the_job ... ok' "$RUNNER_TEMP/provider-jobs.log"
grep -Fxq 'test lifecycle::process_group::windows_tests::leader_exit_sweeps_pipe_holder ... ok' "$RUNNER_TEMP/provider-jobs.log"
grep -Fxq 'test lifecycle::process_group::windows_tests::nested_job_preserves_outer_sibling ... ok' "$RUNNER_TEMP/provider-jobs.log"
grep -Fxq 'test lifecycle::process_group::windows_tests::worker_exit_closes_last_handle ... ok' "$RUNNER_TEMP/provider-jobs.log"
grep -q '^test result: ok\. 7 passed; 0 failed; 0 ignored;' "$RUNNER_TEMP/provider-jobs.log"`;
  expect(jobs['windows-smoke'].steps.filter(step => step.if === undefined
    && step.shell === 'bash' && step.run?.trimEnd() === commands)).toHaveLength(1);
});

test('native Windows CI runs all four provider CLI custody witnesses', () => {
  const { jobs } = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/rust-windows.yml'), 'utf8'));
  const commands = String.raw`failed=0
log="$RUNNER_TEMP/single_query.log"
cargo test --locked -p garcon-agent-codex --lib app_server::run_single_query::single_query_exit_sweeps_descendants -- --exact >"$log" 2>&1 || failed=1
cat "$log"
grep -Fxq 'test app_server::run_single_query::single_query_exit_sweeps_descendants ... ok' "$log" || failed=1
grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log" || failed=1
log="$RUNNER_TEMP/login_status.log"
cargo test --locked -p garcon-agent-codex --lib auth::login_status_exit_sweeps_descendants -- --exact >"$log" 2>&1 || failed=1
cat "$log"
grep -Fxq 'test auth::login_status_exit_sweeps_descendants ... ok' "$log" || failed=1
grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log" || failed=1
log="$RUNNER_TEMP/model_discovery.log"
cargo test --locked -p garcon-agent-pi --lib models::model_discovery_exit_sweeps_descendants -- --exact >"$log" 2>&1 || failed=1
cat "$log"
grep -Fxq 'test models::model_discovery_exit_sweeps_descendants ... ok' "$log" || failed=1
grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log" || failed=1
log="$RUNNER_TEMP/browser_login.log"
cargo test --locked -p garcon-agents-common --lib auth::cli_login_controller::browser_login_exit_sweeps_descendants -- --exact >"$log" 2>&1 || failed=1
cat "$log"
grep -Fxq 'test auth::cli_login_controller::browser_login_exit_sweeps_descendants ... ok' "$log" || failed=1
grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log" || failed=1
exit "$failed"`;
  expect(jobs['windows-smoke'].steps.filter(step => step.if === undefined
    && step.shell === 'bash' && step.run?.trimEnd() === commands)).toHaveLength(1);
});

test('native Windows CI runs all three provider CLI update custody witnesses', () => {
  const { jobs } = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/rust-windows.yml'), 'utf8'));
  const commands = `log="$RUNNER_TEMP/cli-update-custody.log"
suite=cli_update::cli_update_service::custody
cargo test --locked -p garcon-agents-common --lib "$suite::" >"$log" 2>&1 || { cat "$log"; exit 1; }
cat "$log"
for case in leader_exit cancellation timeout; do
  grep -Fxq "test \${suite}::\${case}_sweeps_descendants ... ok" "$log"
done
grep -q '^test result: ok\\. 3 passed; 0 failed; 0 ignored;' "$log"`;
  expect(jobs['windows-smoke'].steps.filter(step => step.if === undefined
    && step.name === 'Test provider CLI update descendant custody'
    && step.shell === 'bash' && step.run?.trimEnd() === commands)).toHaveLength(1);
});

test('native Windows CI runs both provider server custody witnesses', () => {
  const { jobs } = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/rust-windows.yml'), 'utf8'));
  const commands = String.raw`log="$RUNNER_TEMP/codex-custody.log"
cargo test --locked -p garcon-agent-codex --lib app_server::client::tests::app_server_exit_sweeps_descendants -- --exact >"$log" 2>&1 || { cat "$log"; exit 1; }
cat "$log"
grep -Fxq 'test app_server::client::tests::app_server_exit_sweeps_descendants ... ok' "$log"
grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"
log="$RUNNER_TEMP/opencode-custody.log"
cargo test --locked -p garcon-agent-opencode --lib server_instance::server_exit_sweeps_descendants -- --exact >"$log" 2>&1 || { cat "$log"; exit 1; }
cat "$log"
grep -Fxq 'test server_instance::server_exit_sweeps_descendants ... ok' "$log"
grep -q '^test result: ok\. 1 passed; 0 failed; 0 ignored;' "$log"`;
  expect(jobs['windows-smoke'].steps.filter(step => step.if === undefined
    && step.shell === 'bash' && step.run?.trimEnd() === commands)).toHaveLength(1);
});

test('native Windows CI runs the Codex app-server reaper witness', () => {
  const { jobs } = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/rust-windows.yml'), 'utf8'));
  const commands = String.raw`set -o pipefail
cargo test --locked -p garcon-agent-codex --lib app_server::client::tests::reaper_observes_a_real_exit_or_reports_loss_on_a_live_child -- --exact | tee "$RUNNER_TEMP/codex-app-server-reaper.log"
bun scripts/check-cargo-test-names.ts "$RUNNER_TEMP/codex-app-server-reaper.log" app_server::client::tests::reaper_observes_a_real_exit_or_reports_loss_on_a_live_child`;
  expect(jobs['windows-smoke'].steps.filter(step => step.if === undefined
    && step.shell === 'bash' && step.run?.trimEnd() === commands)).toHaveLength(1);
});

test('native Windows CI runs both scheduled-prompt backup lookup witnesses', () => {
  const { jobs } = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/rust-windows.yml'), 'utf8'));
  const commands = String.raw`set -o pipefail
cargo test --locked -p garcon-stores --features test-support --lib scheduled_prompts::store::tests::backup_lookup_ | tee "$RUNNER_TEMP/scheduled-backup-lookup.log"
grep -Fx 'test scheduled_prompts::store::tests::backup_lookup_does_not_confuse_an_unpaired_surrogate_basename_with_its_lossy_alias ... ok' "$RUNNER_TEMP/scheduled-backup-lookup.log"
grep -Fx 'test scheduled_prompts::store::tests::backup_lookup_prefers_utf16_order_over_utf8_byte_order ... ok' "$RUNNER_TEMP/scheduled-backup-lookup.log"
grep -q '^test result: ok\. 2 passed; 0 failed; 0 ignored;' "$RUNNER_TEMP/scheduled-backup-lookup.log"`;
  expect(jobs['windows-smoke'].steps.filter(step => step.if === undefined
    && step.shell === 'bash' && step.run?.trimEnd() === commands)).toHaveLength(1);
});

test('inventory matching catches unsupported extensions, nesting and overlapping lanes', () => {
  for (const file of ['contract/__tests__/new.test.ts', 'scripts/__tests__/nested/new.test.ts',
    'web/src/new.test.js', 'integration-tests/tests/unknown/new.test.ts']) {
    expect(owners(file), file).toEqual([]);
  }
  expect(owners('web/src/new.logic.test.ts')).toEqual(['web logic']);
  expect(owners('web/src/new.test.ts')).toEqual(['web ui']);
  expect(owners('contract/__tests__/new.test.js', [...lanes, lanes[0]])).toEqual(['contract', 'contract']);
});

import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { buildPlan, githubOutput } from '../ci-plan.ts';
import { parseTestArguments, selectTestFiles } from '../run-test-files.js';

const root = resolve(import.meta.dir, '../..');
const workflow = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/integration-tests.yml'), 'utf8'));
const lane = workflow.jobs['chromium-e2e-shard'];

test('native parity requires both named OpenCode permission-limit cases in all three lanes', () => {
  const native = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/rust-parity.yml'), 'utf8'));
  const steps = native.jobs['release-checks'].steps;
  const build = steps.find(step => step.run === 'cargo build --locked --release --workspace');
  const step = steps.find(step => step.name === 'Verify OpenCode pending request limits on the native stack');
  expect(build).toBeDefined();
  expect(steps.indexOf(step)).toBeGreaterThan(steps.indexOf(build));
  expect(step).toEqual({
    name: 'Verify OpenCode pending request limits on the native stack',
    env: { GARCON_TEST_CONTROLLER: 'rust', GARCON_TEST_WORKER: 'rust', NO_COLOR: '1' },
    run: String.raw`set -euo pipefail
test "$GARCON_TEST_CONTROLLER:$GARCON_TEST_WORKER" = rust:rust
suite='scripted OpenCode pending request limit'
questions='rejects only the excess question and refills the slot on the same turn'
approvals='auto-denies the excess approval and frees the cascaded slots before turn settlement'
for lane in local remote-controller-dials remote-executor-dials; do
  log="$RUNNER_TEMP/opencode-permission-limit-$lane.log"
  GARCON_TEST_EXECUTION_BACKEND="$lane" bun test --max-concurrency=1 \
    integration-tests/tests/server/opencode-scripted-permission-limit.test.ts \
    -t "($questions|$approvals)$" 2>&1 | tee "$log"
  grep -Fq "(pass) $suite > $questions [" "$log"
  grep -Fq "(pass) $suite > $approvals [" "$log"
  grep -Eq '^\s*2 pass\s*$' "$log"
  if grep -Eq '^\s*[1-9][0-9]* skip\s*$' "$log"; then
    echo 'No native OpenCode permission-limit case may be skipped' >&2
    exit 1
  fi
done
`,
  });
});

const readWorkflow = name => Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows', name + '.yml'), 'utf8'));
const browserJobs = ['lightpanda-e2e', 'chromium-e2e-shard', 'webkit-e2e'];

test('integration tests are type-checked once, by the server tests that every pull request runs', () => {
  const typechecks = ['integration-tests', 'server-tests'].map(name => Object.values(readWorkflow(name).jobs)
    .flatMap(job => job.steps).filter(step => step.run === 'bun run typecheck').map(step => step['working-directory']));
  expect(typechecks).toEqual([[], ['integration-tests']]);
  const protocol = workflow.jobs['server-integration-lane'];
  expect(protocol.env.GARCON_TEST_EXECUTION_BACKEND).toBe('${{ matrix.execution_backend }}');
  expect(JSON.stringify(protocol)).not.toContain('GARCON_TEST_TRACE_DIR');
  expect(JSON.stringify(protocol)).not.toContain('traces coverage');
});

test('server-backed PR jobs share a Rust build and verify launch receipts after their tests', () => {
  expect(workflow.env).toMatchObject({ GARCON_TEST_CONTROLLER: 'rust', GARCON_TEST_WORKER: 'rust' });
  const build = workflow.jobs['build-rust'];
  expect(build['runs-on']).toBe('ubuntu-latest');
  expect(build.steps).toEqual(expect.arrayContaining([
    expect.objectContaining({ uses: 'Swatinem/rust-cache@v2' }),
    expect.objectContaining({ run: 'cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli' }),
    expect.objectContaining({ run: 'cargo build --locked --release -p garcon-cli --example ipc-restart-probe' }),
  ]));
  const upload = build.steps.find(step => step.uses === 'actions/upload-artifact@v4');
  expect(upload.with.path.trim().split('\n')).toEqual([
    'target/release/garcon-controller', 'target/release/garcon-executor',
    'target/release/garcon-cli', 'target/release/examples/ipc-restart-probe',
  ]);
  for (const [name, testStep, guard] of [
    ['server-integration-lane', 'Run server integration tests'],
    ['claude-live', 'Run live Claude conformance tests', 'claude-config'],
    ['codex-live', 'Run live Codex conformance tests', 'codex-key'],
    ['opencode-live', 'Run live OpenCode conformance tests', 'opencode-key'],
    ['lightpanda-e2e', 'Run Lightpanda E2E tests'],
    ['chromium-e2e-shard', 'Run Chromium E2E'],
    ['webkit-e2e', 'Run WebKit E2E'],
    ['transcript-search-scale-gate', 'Run transcript search scale gate'],
  ]) {
    const job = workflow.jobs[name];
    expect(job.needs, name).toEqual(['plan', 'build-rust', ...browserJobs.includes(name) ? ['build-web'] : []]);
    const download = job.steps.find(step => step.uses === 'actions/download-artifact@v4');
    const stage = job.steps.find(step => step.name === 'Stage Rust test binaries');
    const run = job.steps.find(step => step.name === testStep);
    const verify = job.steps.find(step => step.run === 'bash scripts/verify-native-test-launches.sh');
    expect(download?.with).toEqual({ name: upload.with.name, path: 'target/release' });
    expect(stage?.run, name).toBe('bash scripts/stage-rust-test-binaries.sh');
    expect(job.steps.indexOf(stage)).toBeGreaterThan(job.steps.indexOf(download));
    expect(job.steps.indexOf(run)).toBeGreaterThan(job.steps.indexOf(stage));
    expect(job.steps.indexOf(verify)).toBeGreaterThan(job.steps.indexOf(run));
    for (const step of [download, stage, verify]) {
      expect(step.if).toBe(guard ? `steps.${guard}.outputs.available == 'true'` : undefined);
    }
  }
});

test('Rust artifact staging restores executable permissions and fails before exporting an incomplete build', () => {
  const directory = mkdtempSync(join(tmpdir(), 'garcon-stage-native-'));
  try {
    const output = join(directory, 'env');
    const bin = join(directory, 'target/release');
    const binaries = ['garcon-controller', 'garcon-executor', 'garcon-cli', 'examples/ipc-restart-probe'];
    mkdirSync(join(bin, 'examples'), { recursive: true });
    for (const binary of binaries.slice(0, -1)) writeFileSync(join(bin, binary), '', { mode: 0o644 });
    writeFileSync(output, '');
    const stage = () => Bun.spawnSync(['bash', 'scripts/stage-rust-test-binaries.sh'], {
      cwd: root,
      env: { ...process.env, GITHUB_WORKSPACE: directory, RUNNER_TEMP: directory, GITHUB_ENV: output },
      stdout: 'pipe', stderr: 'pipe',
    }).exitCode;
    expect(stage()).toBe(1);
    expect(readFileSync(output, 'utf8')).toBe('');
    writeFileSync(join(bin, binaries.at(-1)), '', { mode: 0o644 });
    expect(stage()).toBe(0);
    const prepare = () => Bun.spawnSync([process.execPath, 'scripts/prepare-integration-binaries.js'], {
      env: { ...process.env, GARCON_TEST_RUST_CONTROLLER_BINARY: join(bin, 'garcon-controller'),
        GARCON_TEST_RUST_EXECUTOR_BINARY: join(bin, 'garcon-executor') }, stderr: 'pipe',
    }).exitCode;
    expect(prepare()).toBe(0);
    rmSync(join(bin, 'garcon-executor'));
    expect(prepare()).not.toBe(0);
    writeFileSync(join(bin, 'garcon-executor'), '', { mode: 0o755 });
    for (const binary of binaries) expect(statSync(join(bin, binary)).mode & 0o100).toBe(0o100);
    expect(readFileSync(output, 'utf8')).toBe([
      `GARCON_TEST_RUST_CONTROLLER_BINARY=${bin}/garcon-controller`,
      `GARCON_TEST_RUST_EXECUTOR_BINARY=${bin}/garcon-executor`,
      `GARCON_TEST_RUST_CLI_BINARY=${bin}/garcon-cli`,
      `GARCON_TEST_RUST_CLI_PROBE=${bin}/examples/ipc-restart-probe`,
      `GARCON_TEST_SUITE_LAUNCH_LOG=${directory}/native-launches.log`,
      '',
    ].join('\n'));
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test('native launch receipt check rejects absent or mixed launches and requires workers on both remote lanes', () => {
  const directory = mkdtempSync(join(tmpdir(), 'garcon-native-launches-'));
  try {
    const log = join(directory, 'launches.log');
    const verify = (backend, receipts) => {
      if (receipts === undefined) rmSync(log, { force: true });
      else writeFileSync(log, receipts);
      return Bun.spawnSync(['bash', 'scripts/verify-native-test-launches.sh'], {
        cwd: root, env: { ...process.env, GARCON_TEST_SUITE_LAUNCH_LOG: log, GARCON_TEST_EXECUTION_BACKEND: backend },
        stdout: 'pipe', stderr: 'pipe',
      }).exitCode;
    };
    for (const backend of ['local', 'remote-controller-dials', 'remote-executor-dials']) {
      expect(verify(backend, undefined)).toBe(1);
      expect(verify(backend, 'worker:rust\n')).toBe(1);
      expect(verify(backend, 'controller:rust\nworker:rust\ncli:original\n')).toBe(1);
      expect(verify(backend, 'controller:rust\n')).toBe(backend === 'local' ? 0 : 1);
      expect(verify(backend, 'controller:rust\nworker:rust\ncli:rust\n')).toBe(0);
    }
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test('scheduled exploration and endurance build and verify the native stack', () => {
  for (const [file, job, command] of [
    ['bombadil', 'explore', 'test:bombadil'],
    ['search-endurance', 'endurance', 'test:search-endurance'],
  ]) {
    const { jobs } = Bun.YAML.parse(readFileSync(resolve(root, `.github/workflows/${file}.yml`), 'utf8'));
    const lane = jobs[job];
    expect(lane.env).toMatchObject({
      GARCON_TEST_CONTROLLER: 'rust',
      GARCON_TEST_WORKER: 'rust',
      GARCON_TEST_RUST_CONTROLLER_BINARY: expect.stringMatching(/\/target\/release\/garcon-controller$/),
      GARCON_TEST_RUST_EXECUTOR_BINARY: expect.stringMatching(/\/target\/release\/garcon-executor$/),
      GARCON_TEST_RUST_CLI_BINARY: expect.stringMatching(/\/target\/release\/garcon-cli$/),
    });
    const steps = lane.steps.map(step => step.run);
    const build = steps.indexOf('cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli');
    const run = steps.findIndex(step => step?.includes(`bun run ${command}`));
    const verify = steps.findLastIndex(step => step?.includes('bash scripts/verify-native-test-launches.sh'));
    expect(build).toBeGreaterThanOrEqual(0);
    expect(run).toBeGreaterThan(build);
    expect(verify).toBeGreaterThanOrEqual(run);
  }
});

test('Chromium matrix covers the entire inventory once with serial file isolation', () => {
  expect(lane.strategy['fail-fast']).toBe(false);
  const step = lane.steps.find(step => step.name === 'Run Chromium E2E');
  const shards = lane.strategy.matrix.shard;
  expect(step.env.CHROMIUM_SHARD).toBe('${{ matrix.shard }}/' + shards.length);
  expect(shards).toEqual([1, 2, 3]);
  expect(lane.name).toBe('Chromium E2E / ${{ matrix.shard }} of 3');
  expect(step.run).toBe('bun run test:integration:chromium --shard="$CHROMIUM_SHARD"');
  expect(lane['continue-on-error']).toBeUndefined();
  expect(step['continue-on-error']).toBeUndefined();

  const files = [...new Bun.Glob('integration-tests/tests/chromium/*.test.ts').scanSync({ cwd: root })];
  const selected = shards.flatMap(index => {
    const { shard } = parseTestArguments([`--shard=${index}/${shards.length}`]);
    return selectTestFiles(files, shard);
  });
  expect(selected.sort()).toEqual(files.sort());
  expect(new Set(selected).size).toBe(files.length);

  const scripts = JSON.parse(readFileSync(resolve(root, 'integration-tests/package.json'), 'utf8')).scripts;
  expect(scripts['test:chromium']).toBe("bun ../scripts/run-test-files.js 'tests/chromium/*.test.ts' --max-concurrency=1 --timeout=120000");
});

test('Chromium diagnostics remain separate for each failing shard', () => {
  const upload = lane.steps.find(step => step.name === 'Upload Chromium diagnostics');
  expect(upload.if).toBe('${{ failure() }}');
  expect(upload.with.name).toBe('chromium-e2e-diagnostics-${{ matrix.shard }}-of-3');
  expect(upload.with.path).toBe('integration-tests/artifacts/chromium/');
});

test.each([
  ['server-integration', 'Server protocol integration', 'server-integration-lane', 'LANES_RESULT'],
  ['chromium-e2e', 'Chromium E2E', 'chromium-e2e-shard', 'SHARDS_RESULT'],
])('%s stops on workflow cancellation and rejects every non-success matrix result', (id, name, needs, variable) => {
  const gate = workflow.jobs[id];
  expect(gate.name).toBe(name);
  expect(gate.needs).toEqual(['plan', needs]);
  expect(gate['continue-on-error']).toBeUndefined();
  const step = gate.steps[0];
  expect(step.env[variable]).toBe('${{ needs.' + needs + '.result }}');
  expect(step['continue-on-error']).toBeUndefined();
  for (const outcome of ['success', 'failure', 'cancelled', 'skipped', '']) {
    const result = Bun.spawnSync(['bash', '-e', '-c', step.run], {
      env: { ...process.env, PLAN_RESULT: 'success', [variable]: outcome },
      stdout: 'pipe', stderr: 'pipe',
    });
    expect(result.exitCode, outcome).toBe(outcome === 'success' ? 0 : 1);
  }
});

test.each([
  ['server-integration-lane', 'Run server integration tests', '${{ matrix.suite.script }}'],
  ['webkit-e2e', 'Run WebKit E2E', undefined],
])('%s starts Chrome once before running executor browser tests', (job, runName, condition) => {
  const { steps } = workflow.jobs[job];
  const setup = steps.find(step => step.name === 'Locate Chrome for executor browser tests');
  expect(setup).toBeDefined();
  expect(setup.if).toBe(condition);
  expect(setup['continue-on-error']).toBeUndefined();
  expect(setup.run).toBe('bash scripts/prepare-test-chrome.sh');
  expect(steps.indexOf(setup)).toBeLessThan(steps.findIndex(step => step.name === runName));

  const directory = mkdtempSync(join(tmpdir(), 'garcon-executor-chrome-'));
  try {
    const stubs = join(directory, 'bin');
    const chromeBin = join(directory, 'chrome-bin');
    mkdirSync(stubs);
    mkdirSync(chromeBin);
    const output = join(directory, 'env');
    const log = join(directory, 'chrome.log');
    const chrome = join(chromeBin, 'google-chrome');
    for (const tool of ['bash', 'mktemp', 'rm', 'sleep']) symlinkSync(Bun.which(tool), join(stubs, tool));
    writeFileSync(join(stubs, 'timeout'), [
      '#!/bin/sh',
      'if [ "$1" = "-k" ]; then shift 2; fi',
      'shift',
      'exec /usr/bin/timeout -k 1 1 "$@"',
    ].join('\n'), { mode: 0o755 });
    writeFileSync(chrome, [
      '#!/bin/sh',
      'printf \'%s\\n\' "$@" >> "$STUB_LOG"',
      'printf \'%s\\n\' \'---\' >> "$STUB_LOG"',
      'if [ "$CHROME_MODE" = fail ]; then exit 1; fi',
      'if [ "$CHROME_MODE" = hang ]; then sleep 10; fi',
      'printf "<html><head></head><body></body></html>\\n"',
    ].join('\n'), { mode: 0o755 });

    const locate = mode => {
      writeFileSync(output, '');
      writeFileSync(log, '');
      const result = Bun.spawnSync([Bun.which('bash'), '--noprofile', '--norc', '-eo', 'pipefail', '-c', setup.run], {
        cwd: root,
        env: {
          PATH: mode === 'missing' ? stubs : `${chromeBin}:${stubs}`,
          GITHUB_ENV: output,
          STUB_LOG: log,
          CHROME_MODE: mode,
        },
        stdout: 'pipe',
        stderr: 'pipe',
      });
      const invocations = readFileSync(log, 'utf8').split('---\n')
        .map(part => part.trim()).filter(Boolean).map(part => part.split('\n'));
      return {
        exitCode: result.exitCode,
        output: readFileSync(output, 'utf8'),
        log: `${result.stdout.toString()}${result.stderr.toString()}`,
        invocations,
      };
    };

    const missing = locate('missing');
    expect(missing.exitCode).not.toBe(0);
    expect(missing.output).toBe('');
    expect(missing.invocations).toEqual([]);
    expect(missing.log).toContain('Missing google-chrome');

    for (const mode of ['fail', 'hang']) {
      const failed = locate(mode);
      expect(failed.exitCode).not.toBe(0);
      expect(failed.output).toBe('');
      expect(failed.invocations).toHaveLength(1);
      expect(failed.log).toContain('::error::');
      expect(failed.log).toContain('Chrome did not start');
    }

    const started = locate('ok');
    expect(started.exitCode).toBe(0);
    expect(started.output).toBe(`GARCON_TEST_BROWSER_EXECUTABLE=${chrome}\n`);
    expect(started.invocations).toHaveLength(1);
    expect(started.invocations[0].some(arg => arg === '--headless' || arg.startsWith('--headless='))).toBe(true);
    expect(started.invocations[0]).toContain('about:blank');
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test('Playwright install steps bound system packages, switch mirrors on failure, then install the browser', () => {
  const chromiumInstall = lane.steps.find(step => step.name === 'Install Chromium');
  const webkitInstall = workflow.jobs['webkit-e2e'].steps.find(step => step.name === 'Install WebKit');
  expect(chromiumInstall.run).toBe('bash scripts/install-playwright-browser.sh chromium');
  expect(chromiumInstall['timeout-minutes']).toBe(10);
  expect(lane.steps.indexOf(chromiumInstall)).toBeLessThan(lane.steps.findIndex(step => step.name === 'Run Chromium E2E'));
  const bombadil = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/bombadil.yml'), 'utf8')).jobs.explore;
  const bombadilRuns = bombadil.steps.map(step => step.run);
  expect(bombadilRuns).toContain('bash scripts/install-playwright-browser.sh chromium');
  expect(bombadilRuns.indexOf('bash scripts/install-playwright-browser.sh chromium'))
    .toBeLessThan(bombadilRuns.indexOf('bun run test:bombadil'));

  const originalMirrors = [
    'https://azure.archive.ubuntu.com/ubuntu/',
    'https://archive.ubuntu.com/ubuntu/',
    '',
  ].join('\n');
  const switchedMirrors = 'https://archive.ubuntu.com/ubuntu/\n';

  const install = (run, mode, dpkgMode = '', dpkgWaitSeconds) => {
    const directory = mkdtempSync(join(tmpdir(), 'garcon-playwright-install-'));
    try {
      const stubs = join(directory, 'bin');
      const tmp = join(directory, 'tmp');
      mkdirSync(stubs);
      mkdirSync(tmp);
      const log = join(directory, 'calls.log');
      const attempts = join(directory, 'attempts');
      const mirrors = join(directory, 'apt-mirrors.txt');
      writeFileSync(log, '');
      writeFileSync(attempts, '0\n');
      writeFileSync(mirrors, originalMirrors);
      const stub = (name, body) => writeFileSync(join(stubs, name), `#!/bin/sh\n${body}\n`, { mode: 0o755 });
      stub('sudo', 'printf "sudo %s\\n" "$*" >> "$STUB_LOG"\nexec "$@"');
      stub('dpkg', [
        'printf "dpkg %s\\n" "$*" >> "$STUB_LOG"',
        'if [ "$DPKG_MODE" = always-fail ]; then exit 1; fi',
        'if [ "$DPKG_MODE" = busy-once ] && [ ! -e "$STUB_DPKG_BUSY" ]; then',
        '  printf "busy\\n" > "$STUB_DPKG_BUSY"',
        '  echo "dpkg: error: dpkg frontend lock was locked by another process" >&2',
        '  exit 1',
        'fi',
      ].join('\n'));
      stub('bunx', 'printf "bunx %s\\n" "$*" >> "$STUB_LOG"');
      stub('timeout', [
        'printf "timeout %s\\n" "$*" >> "$STUB_LOG"',
        'if [ "$1" = "-k" ]; then shift 2; fi',
        'shift',
        'exec /usr/bin/timeout -k 1 1 "$@"',
      ].join('\n'));
      stub('node', [
        'printf "node %s\\n" "$*" >> "$STUB_LOG"',
        'count=$(cat "$STUB_ATTEMPTS")',
        'count=$((count + 1))',
        'printf "%s\\n" "$count" > "$STUB_ATTEMPTS"',
        'case "$DEPS_MODE" in',
        '  normal) exit 0 ;;',
        '  fail-once) if [ "$count" -gt 1 ]; then exit 0; fi; exit 100 ;;',
        '  hang-once) if [ "$count" -eq 1 ]; then sleep 5; fi; exit 0 ;;',
        '  always-fail) exit 100 ;;',
        'esac',
        'exit 1',
      ].join('\n'));

      const result = Bun.spawnSync(['bash', '--noprofile', '--norc', '-eo', 'pipefail', '-c', run], {
        cwd: root,
        env: {
          PATH: `${stubs}:/usr/bin:/bin`,
          HOME: directory,
          TMPDIR: tmp,
          STUB_LOG: log,
          STUB_ATTEMPTS: attempts,
          APT_MIRRORS_FILE: mirrors,
          DEPS_MODE: mode,
          DPKG_MODE: dpkgMode,
          STUB_DPKG_BUSY: join(directory, 'dpkg-busy'),
          ...(dpkgWaitSeconds !== undefined ? { DPKG_WAIT_SECONDS: dpkgWaitSeconds } : {}),
        },
        stdout: 'pipe',
        stderr: 'pipe',
      });
      return {
        exitCode: result.exitCode,
        output: `${result.stdout.toString()}${result.stderr.toString()}`,
        calls: readFileSync(log, 'utf8').split('\n').filter(Boolean),
        mirrors: readFileSync(mirrors, 'utf8'),
      };
    } finally {
      rmSync(directory, { recursive: true, force: true });
    }
  };

  const browserCalls = result => result.calls.filter(call => call.startsWith('bunx '));
  const depsCalls = result => result.calls.filter(call => call.startsWith('node '));

  for (const browser of ['webkit', 'chromium']) {
    const stepRun = browser === 'webkit' ? webkitInstall.run : chromiumInstall.run;
    const normal = install(stepRun, 'normal');
    expect(normal.exitCode).toBe(0);
    expect(depsCalls(normal)).toHaveLength(1);
    expect(depsCalls(normal)[0].endsWith(`install-deps ${browser}`)).toBe(true);
    expect(browserCalls(normal)).toEqual([`bunx playwright install ${browser}`]);
    expect(normal.mirrors).toBe(originalMirrors);
    expect(normal.output).not.toContain('::warning::');
    expect(normal.calls.some(call => call.startsWith('dpkg '))).toBe(false);
    expect(normal.calls.some(call => call.startsWith('sudo ') && call.includes(' timeout '))).toBe(true);

    for (const mode of ['fail-once', 'hang-once']) {
      const recovered = install(stepRun, mode);
      expect(recovered.exitCode).toBe(0);
      expect(depsCalls(recovered)).toHaveLength(2);
      expect(depsCalls(recovered).every(call => call.endsWith(`install-deps ${browser}`))).toBe(true);
      expect(browserCalls(recovered)).toEqual([`bunx playwright install ${browser}`]);
      expect(recovered.mirrors).toBe(switchedMirrors);
      expect(recovered.output).toContain('::warning::');
      const timeouts = recovered.calls.filter(call => call.startsWith('timeout '));
      expect(timeouts[0]).toContain('120s');
      expect(timeouts[1]).toContain('360s');
      expect(recovered.calls).toContain('sudo dpkg --configure -a');
      const repair = recovered.calls.indexOf('dpkg --configure -a');
      const nodeIndices = recovered.calls
        .map((call, index) => call.startsWith('node ') ? index : -1).filter(index => index !== -1);
      const browserInstall = recovered.calls.indexOf(`bunx playwright install ${browser}`);
      expect(nodeIndices).toHaveLength(2);
      expect(repair).toBeGreaterThan(nodeIndices[0]);
      expect(repair).toBeLessThan(nodeIndices[1]);
      expect(nodeIndices[1]).toBeLessThan(browserInstall);
    }

    const failed = install(stepRun, 'always-fail');
    expect(failed.exitCode).not.toBe(0);
    expect(depsCalls(failed)).toHaveLength(2);
    expect(failed.mirrors).toBe(switchedMirrors);
    expect(failed.output).toContain('::warning::');
    expect(browserCalls(failed)).toEqual([]);
  }

  const busy = install(webkitInstall.run, 'fail-once', 'busy-once');
  expect(busy.exitCode).toBe(0);
  const busyRepairs = busy.calls.map((call, index) => call === 'dpkg --configure -a' ? index : -1).filter(index => index !== -1);
  expect(busyRepairs).toHaveLength(2);
  const busyDeps = busy.calls.map((call, index) => call.startsWith('node ') ? index : -1).filter(index => index !== -1);
  expect(busyDeps).toHaveLength(2);
  const busyBrowserInstall = busy.calls.indexOf('bunx playwright install webkit');
  expect(busyRepairs[1]).toBeLessThan(busyDeps[1]);
  expect(busyDeps[1]).toBeLessThan(busyBrowserInstall);

  const dpkgDownRecovered = install(webkitInstall.run, 'fail-once', 'always-fail', '0');
  expect(dpkgDownRecovered.exitCode).toBe(0);
  const failedRepairs = dpkgDownRecovered.calls.map((call, index) => call === 'dpkg --configure -a' ? index : -1).filter(index => index !== -1);
  expect(failedRepairs).toHaveLength(1);
  const recoveredDeps = dpkgDownRecovered.calls.map((call, index) => call.startsWith('node ') ? index : -1).filter(index => index !== -1);
  expect(recoveredDeps).toHaveLength(2);
  expect(failedRepairs.at(-1)).toBeLessThan(recoveredDeps[1]);
  expect(dpkgDownRecovered.calls).toContain('bunx playwright install webkit');

  const dpkgDownFailed = install(webkitInstall.run, 'always-fail', 'always-fail', '0');
  expect(dpkgDownFailed.exitCode).not.toBe(0);
  expect(depsCalls(dpkgDownFailed)).toHaveLength(2);
  expect(browserCalls(dpkgDownFailed)).toEqual([]);
}, 20000);

test('WebKit smoke runs independently with bounded setup, tests and diagnostics', () => {
  const webkit = workflow.jobs['webkit-e2e'];
  expect(webkit.name).toBe('WebKit E2E');
  expect(webkit['runs-on']).toBe('ubuntu-latest');
  expect(webkit['continue-on-error']).toBeUndefined();
  const install = webkit.steps.find(step => step.name === 'Install WebKit');
  expect(install.run).toBe('bash scripts/install-playwright-browser.sh webkit');
  expect(install['working-directory']).toBeUndefined();
  expect(install.if).toBeUndefined();
  expect(install['timeout-minutes']).toBe(10);
  const run = webkit.steps.find(step => step.name === 'Run WebKit E2E');
  expect(run.run).toBe('bun run test:integration:webkit');
  expect(run['timeout-minutes']).toBe(5);
  expect(run['continue-on-error']).toBeUndefined();
  expect(run.if).toBeUndefined();
  const upload = webkit.steps.find(step => step.name === 'Upload WebKit diagnostics');
  expect(upload.if).toBe('${{ failure() || cancelled() }}');
  expect(upload['timeout-minutes']).toBe(2);
  expect(upload.with.name).toBe('webkit-e2e-diagnostics');
  expect(upload.with.path).toContain('integration-tests/artifacts/webkit/');
});

test.each([
  ['chromium-e2e-shard', 'chromium'],
  ['webkit-e2e', 'webkit'],
])('%s browser cache separates OS releases and architectures', (job, browser) => {
  const steps = workflow.jobs[job].steps;
  const cache = steps.find(step => step.uses === 'actions/cache@v4');
  const os = steps.find(step => step.id === 'browser-cache-os');
  expect(os).toBeDefined();
  expect(steps.indexOf(os)).toBeLessThan(steps.indexOf(cache));
  expect(os.run.trim()).toBe([
    '. /etc/os-release',
    'printf \'id=%s-%s\\n\' "$ID" "$VERSION_ID" >> "$GITHUB_OUTPUT"',
  ].join('\n'));
  expect(cache.with.key).toBe(
    `playwright-${browser}-` + '${{ steps.browser-cache-os.outputs.id }}-${{ runner.arch }}-${{ hashFiles(\'integration-tests/bun.lock\') }}',
  );
  expect(cache.with['restore-keys']).toBeUndefined();
});

test('live lanes fail closed without configuration except on credential-free PRs', () => {
  const directory = mkdtempSync(join(tmpdir(), 'garcon-live-ci-contract-'));
  try {
    for (const agent of ['claude', 'codex', 'opencode']) {
      const check = workflow.jobs[`${agent}-live`].steps[0];
      expect(check.env).toMatchObject({
        EVENT_NAME: '${{ github.event_name }}',
        HEAD_REPO: '${{ github.event.pull_request.head.repo.full_name }}',
        REPO: '${{ github.repository }}', ACTOR: '${{ github.actor }}',
      });
      const keys = Object.keys(check.env).filter(key => key.includes('TESTING'));
      const configurations = [[], ...keys.map(key => keys.filter(other => other !== key)), keys];
      for (const configured of configurations) {
        for (const [event, head, actor, credentialFree] of [
          ['push', '', 'owner', false],
          ['workflow_dispatch', '', 'owner', false],
          ['pull_request', 'owner/repo', 'owner', false],
          ['pull_request', '', 'owner', false],
          ['pull_request', 'fork/repo', 'contributor', true],
          ['pull_request', 'owner/repo', 'dependabot[bot]', true],
          ['push', '', 'dependabot[bot]', false],
        ]) {
          const output = join(directory, 'output');
          writeFileSync(output, '');
          const result = Bun.spawnSync(['bash', '-eu', '-c', check.run], {
            env: {
              PATH: process.env.PATH, GITHUB_OUTPUT: output,
              EVENT_NAME: event, HEAD_REPO: head, REPO: 'owner/repo', ACTOR: actor,
              ...Object.fromEntries(keys.map(key => [key, configured.includes(key) ? 'synthetic-test-value' : ''])),
            }, stdout: 'pipe', stderr: 'pipe',
          });
          const complete = configured.length === keys.length;
          expect(result.exitCode, `${agent}: ${event}/${head}/${actor}, ${configured}`)
            .toBe(complete || credentialFree ? 0 : 1);
          expect(readFileSync(output, 'utf8')).toBe(complete ? 'available=true\n' : '');
        }
      }
    }
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test('Lightpanda install verifies the pinned SHA-256 on the release, image-fallback and cached paths', () => {
  const job = workflow.jobs['lightpanda-e2e'];
  expect(job.env.LIGHTPANDA_IMAGE).toMatch(/^lightpanda\/browser@sha256:[0-9a-f]{64}$/);
  const step = job.steps.find(step => step.name === 'Install pinned Lightpanda');
  expect(step.shell).toBe('bash');
  const version = String(job.env.LIGHTPANDA_VERSION);
  const directory = mkdtempSync(join(tmpdir(), 'garcon-lightpanda-install-'));
  try {
    const stubs = join(directory, 'bin');
    mkdirSync(stubs);
    writeFileSync(join(stubs, 'curl'), [
      '#!/bin/sh',
      'printf "curl %s\\n" "$*" >> "$STUB_LOG"',
      'while [ "$#" -gt 0 ]; do [ "$1" = --output ] && out=$2; shift; done',
      'if [ "$RELEASE_BYTES" = fail ]; then printf partial > "$out"; exit 22; fi',
      'printf "%s" "$RELEASE_BYTES" > "$out"',
    ].join('\n'), { mode: 0o755 });
    writeFileSync(join(stubs, 'docker'), [
      '#!/bin/sh',
      'printf "docker %s\\n" "$*" >> "$STUB_LOG"',
      'case "$1" in create) echo synthetic-container ;; cp) printf "%s" "$IMAGE_BYTES" > "$3" ;; esac',
    ].join('\n'), { mode: 0o755 });
    const release = '#!/bin/sh\necho release\n';
    const image = '#!/bin/sh\necho image\n';
    const sha256 = text => new Bun.CryptoHasher('sha256').update(text).digest('hex');
    const home = join(directory, 'home');
    const binary = join(home, '.cache/garcon-lightpanda', version, 'lightpanda');
    const install = ({ releaseBytes, imageBytes = '', pinned, cached }) => {
      rmSync(home, { recursive: true, force: true });
      if (cached !== undefined) {
        mkdirSync(join(binary, '..'), { recursive: true });
        writeFileSync(binary, cached);
      }
      const log = join(directory, 'stub.log');
      const githubEnv = join(directory, 'github-env');
      writeFileSync(log, '');
      writeFileSync(githubEnv, '');
      const result = Bun.spawnSync(['bash', '--noprofile', '--norc', '-eo', 'pipefail', '-c', step.run], {
        env: {
          PATH: `${stubs}:/usr/bin:/bin`, HOME: home, GITHUB_ENV: githubEnv, STUB_LOG: log,
          LIGHTPANDA_VERSION: version, LIGHTPANDA_SHA256: pinned, LIGHTPANDA_IMAGE: job.env.LIGHTPANDA_IMAGE,
          RELEASE_BYTES: releaseBytes, IMAGE_BYTES: imageBytes,
        },
        stdout: 'pipe', stderr: 'pipe',
      });
      return {
        exitCode: result.exitCode,
        calls: readFileSync(log, 'utf8').split('\n').filter(Boolean),
        exported: readFileSync(githubEnv, 'utf8'),
      };
    };
    const releaseUrl = `https://github.com/lightpanda-io/browser/releases/download/${version}/lightpanda-x86_64-linux`;
    const download = `curl --fail --location --retry 5 --retry-all-errors --retry-delay 10 --output ${binary} ${releaseUrl}`;
    const fallback = [
      `docker pull --quiet ${job.env.LIGHTPANDA_IMAGE}`,
      `docker create ${job.env.LIGHTPANDA_IMAGE}`,
      `docker cp synthetic-container:/usr/bin/lightpanda ${binary}`,
      'docker rm synthetic-container',
    ];

    expect(install({ releaseBytes: release, pinned: sha256(release) }))
      .toEqual({ exitCode: 0, calls: [download], exported: `LIGHTPANDA_BIN=${binary}\n` });
    expect(install({ releaseBytes: 'fail', imageBytes: image, pinned: sha256(image) }))
      .toEqual({ exitCode: 0, calls: [download, ...fallback], exported: `LIGHTPANDA_BIN=${binary}\n` });
    expect(install({ releaseBytes: release, pinned: sha256(image) }))
      .toEqual({ exitCode: 1, calls: [download], exported: '' });
    expect(install({ releaseBytes: 'fail', imageBytes: image, pinned: sha256(release) }))
      .toEqual({ exitCode: 1, calls: [download, ...fallback], exported: '' });
    expect(install({ releaseBytes: release, pinned: sha256(release), cached: release }))
      .toEqual({ exitCode: 0, calls: [], exported: `LIGHTPANDA_BIN=${binary}\n` });
    expect(install({ releaseBytes: release, pinned: sha256(release), cached: image }))
      .toEqual({ exitCode: 1, calls: [], exported: '' });
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test('browser jobs unpack the one production build before their tests', () => {
  const upload = workflow.jobs['build-web'].steps.at(-1).with;
  expect(upload).toMatchObject({ 'include-hidden-files': true, 'if-no-files-found': 'error' });
  expect(Object.values(workflow.jobs).flatMap(job => job.steps).filter(step => step.run === 'bun run build')).toHaveLength(1);
  for (const id of [...browserJobs, 'acceptance']) {
    const { steps } = workflow.jobs[id];
    const download = steps.findIndex(step => step.with?.name === upload.name);
    expect(steps[download + 1].run).toBe('tar -xf garcon-web.tar -C web/build');
    expect(steps.findIndex(step => /bun run (?:test:integration:|acceptance)/.test(step.run))).toBeGreaterThan(download);
  }
});

test('only main saves the Rust binaries, under a key that covers every file they compile in', () => {
  const { steps } = workflow.jobs['build-rust'];
  const save = steps.find(step => step.uses?.startsWith('actions/cache/save@'));
  expect(save.if).toBe("steps.binaries.outputs.cache-hit != 'true' && github.event_name == 'push' && github.ref == 'refs/heads/main'");
  const inputs = steps.find(step => step.id === 'inputs').run.match(/ls-tree HEAD -- ([^|]+)\|/)[1].split(/\s+/);
  const external = new Set(['.cargo', 'Cargo.toml', 'Cargo.lock', 'crates', 'rust-toolchain.toml']);
  for (const file of new Bun.Glob('crates/*/src/**/*.rs').scanSync({ cwd: root })) {
    if (/[/_]tests\.rs$/.test(file)) continue;
    const source = readFileSync(join(root, file), 'utf8');
    for (const [, fromCrate, path] of source.matchAll(/include(?:_str|_bytes)?!\s*\(\s*(concat!\(\s*env!\("CARGO_MANIFEST_DIR"\),\s*)?"([^"]+)"/g)) {
      const base = fromCrate ? file.split('/').slice(0, 2).join('/') : dirname(file);
      const target = relative(root, join(root, base, path));
      if (!target.startsWith('crates/')) external.add(target);
    }
  }
  expect([...external]).toEqual(expect.arrayContaining(['docs/garcon_script.pyi', 'THIRD_PARTY_NOTICES.txt']));
  expect(inputs).toEqual(expect.arrayContaining([...external]));
});

const requiredChecks = [
  'server-tests', 'web-tests', 'build-exe', 'Lightpanda E2E', 'transcript-search-scale-gate',
  'Server protocol integration', 'rust-lint', 'Chromium E2E', 'WebKit E2E', 'rust-parity',
  'release-checks', 'change-guards', 'macos-smoke', 'UI acceptance',
];

test.each(Object.entries({
  'integration-tests': {
    'build-rust': 'integration', 'build-web': 'lightpanda chromium webkit acceptance',
    'server-integration-lane': 'server_matrix', 'server-integration': 'server_matrix',
    'claude-live': 'live_providers', 'codex-live': 'live_providers', 'opencode-live': 'live_providers',
    'lightpanda-e2e': 'lightpanda', 'transcript-search-scale-gate': 'search_scale',
    'chromium-e2e-shard': 'chromium', 'chromium-e2e': 'chromium', 'webkit-e2e': 'webkit', acceptance: 'acceptance',
  },
  'rust-parity': { 'rust-parity': 'rust_tests', 'release-checks': 'rust_tests' },
  'rust-macos': { 'macos-smoke': 'macos_smoke' },
  'rust-windows': { 'windows-smoke': 'windows_smoke' },
}))('%s skips a job only when the plan excludes it, and a broken plan fails the required checks', (file, planned) => {
  const { jobs } = readWorkflow(file);
  expect(jobs.plan.steps).toEqual([
    { uses: expect.stringMatching(/^actions\/checkout@/), with: { 'fetch-depth': 2, 'persist-credentials': false } },
    { uses: './.github/actions/ci-plan', id: 'plan' },
  ]);
  for (const [id, selection] of Object.entries(planned)) {
    const { name = id, needs, if: condition, steps } = jobs[id];
    const keys = selection.split(' ');
    for (const key of keys) expect(jobs.plan.outputs[key]).toBe('${{ steps.plan.outputs.' + key + ' }}');
    expect([needs].flat()).toContain('plan');
    const selected = keys.map(key => `needs.plan.outputs.${key} != 'false'`).join(' || ');
    if (!requiredChecks.includes(name)) {
      expect(condition, id).toEndWith(selected + ' }}');
      continue;
    }
    expect(condition, id).toStartWith('${{ !cancelled() && ');
    expect(condition, id).toEndWith(`(needs.plan.result != 'success' || ${selected}) }}`);
    const { env, run } = steps[0];
    expect(Object.values(env).toSorted()).toEqual([needs].flat().map(job => '${{ needs.' + job + '.result }}').toSorted());
    for (const variable of Object.keys(env)) {
      for (const result of ['success', 'failure', 'cancelled', 'skipped', '']) {
        const results = { ...Object.fromEntries(Object.keys(env).map(key => [key, 'success'])), [variable]: result };
        expect(Bun.spawnSync(['bash', '-ec', run], { env: results }).exitCode, `${id} ${variable} ${result}`).toBe(result === 'success' ? 0 : 1);
      }
    }
  }
});

test.each([['web-tests', 'web'], ['rust-lint', 'rust_lint']])('%s plans first and skips all later steps together', (file, key) => {
  const [checkout, plan, ...work] = readWorkflow(file).jobs[file].steps;
  expect(checkout.with).toMatchObject({ 'fetch-depth': 2 });
  expect(plan).toEqual({ uses: './.github/actions/ci-plan', id: 'plan' });
  expect(new Set(work.map(step => step.if))).toEqual(new Set([`steps.plan.outputs.${key} != 'false'`]));
});

test('the plan action passes on every planner output', () => {
  const { outputs, runs } = Bun.YAML.parse(readFileSync(resolve(root, '.github/actions/ci-plan/action.yml'), 'utf8'));
  const keys = githubOutput(buildPlan([])).trim().split('\n').map(line => line.split('=')[0]);
  expect(Object.entries(outputs).map(([key, { value }]) => [key, value])).toEqual(keys.map(key => [key, '${{ steps.plan.outputs.' + key + ' }}']));
  expect(runs.steps.at(-1).env).toEqual({ CI_PLAN_FULL: "${{ contains(github.event.pull_request.labels.*.name, 'full-ci') }}" });
});

test('pull request workflows plan their checks or are known not to, and nothing hides a failure', () => {
  const workflows = readdirSync(resolve(root, '.github/workflows')).map(file => [file.split('.')[0], readWorkflow(file.split('.')[0])])
    .filter(([, { on }]) => 'pull_request' in on);
  const jobs = workflows.flatMap(([file, { jobs }]) => Object.entries(jobs).map(([id, job]) => ({ file, id, ...job })));
  const planned = new Set(jobs.filter(job => job.steps?.some(step => step.uses === './.github/actions/ci-plan')).map(job => job.file));
  expect(workflows.map(([file]) => file).filter(file => !planned.has(file)).sort())
    .toEqual(['code-health', 'docker-publish', 'docs', 'native-app', 'server-tests']);
  for (const check of requiredChecks) expect(jobs.filter(({ id, name = id }) => name === check).map(job => job.file), check).toHaveLength(1);
  expect(jobs.filter(job => job['continue-on-error']).map(job => job.id)).toEqual(['acceptance-comment']);
  expect(jobs.filter(job => job.steps?.some(step => step['continue-on-error'])).map(job => job.id)).toEqual(['desktop', 'android', 'ios']);
});

function runStep(run, stub, env) {
  const cwd = mkdtempSync(join(tmpdir(), 'acceptance-workflow-'));
  try {
    const result = Bun.spawnSync(['bash', '-e', '-c', stub + '\n' + run], {
      cwd, env: { PATH: process.env.PATH, GITHUB_OUTPUT: join(cwd, 'output'), GITHUB_REPOSITORY: 'org/repo', PR_HEAD_SHA: 'abcdef0123', ...env },
    });
    return {
      exitCode: result.exitCode, stdout: result.stdout.toString(),
      output: readFileSync(join(cwd, 'output'), { encoding: 'utf8', flag: 'a+' }),
    };
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}

test('UI acceptance records the planned journeys and keeps the clips of a failed run', () => {
  const { steps } = workflow.jobs.acceptance;
  const record = steps.find(step => step.id === 'record');
  const stub = `bun() {
    printf '%s\\n' "$*"
    mkdir -p integration-tests/artifacts/acceptance
    touch integration-tests/artifacts/acceptance/{queue-edit,search}.webm
    return "$STATUS"
  }`;
  const selection = JSON.stringify({ scenarios: ['chat-send', 'queue-edit', 'search'].map(id => ({ id })), gaps: [] });
  for (const STATUS of ['0', '7']) {
    expect(runStep(record.run, stub, { STATUS, SELECTION: selection, GITHUB_RUN_ATTEMPT: '2' })).toEqual({
      exitCode: Number(STATUS),
      stdout: 'run acceptance --record --scenario=chat-send --scenario=queue-edit --scenario=search\n',
      output: 'clip2=acceptance-queue-edit-abcdef0-2.webm\nclip3=acceptance-search-abcdef0-2.webm\n',
    });
  }
  const clips = steps.filter(step => step.with?.archive === false);
  expect(clips).toEqual([1, 2, 3, 4, 5, 6].map(n => ({
    id: `clip${n}`,
    if: '${{ !cancelled() && steps.record.outputs.clip' + n + ' }}',
    uses: expect.stringMatching(/^actions\/upload-artifact@[a-f0-9]{40}$/),
    with: { path: 'integration-tests/artifacts/acceptance/${{ steps.record.outputs.clip' + n + ' }}', archive: false, 'retention-days': 14 },
  })));
});

test.each([
  ['integration-tests', 'acceptance-comment', '<!-- garcon-ui-acceptance -->'],
  ['native-clips', 'native-clip-comment', '<!-- garcon-native-recordings -->'],
])('%s keeps one comment for the current commit of a same-repository pull request', (file, id, marker) => {
  const { if: condition, steps } = readWorkflow(file).jobs[id];
  expect(condition).toMatch(/head_?(?:\.repo|repository)\.full_name == github\.repository/);
  expect(steps).toHaveLength(1);
  const ours = { id: 3, user: { login: 'github-actions[bot]' }, body: marker + '\nolder' };
  const publish = (head, ...comments) => runStep(steps[0].run, `gh() {
    case "$*" in
      *--silent*) printf '%s\\n' "$*" ;;
      *pulls/7*) echo "$HEAD" ;;
      *artifacts*) jq -r "\${@: -1}" <<< '{"artifacts":[{"id":5,"name":"native-linux-1.mp4"},{"id":6,"name":"native-android-debug"}]}' ;;
      *--paginate*) jq -r "\${@: -1}" <<< "$COMMENTS" ;;
    esac
  }`, { HEAD: head, COMMENTS: JSON.stringify(comments), PR_NUMBER: '7', MARKDOWN: 'report', RUN_ID: '9', RUN_URL: 'https://run' }).stdout;
  const created = publish('abcdef0123', { ...ours, user: { login: 'someone' } }, { ...ours, body: 'other' });
  expect(created).toContain(`--method POST repos/org/repo/issues/7/comments -f body=${marker}\n`);
  expect(created).toEndWith(file === 'native-clips' ? '- [native-linux-1.mp4](https://run/artifacts/5)\n' : 'report\n');
  expect(publish('abcdef0123', ours)).toContain('--method PATCH repos/org/repo/issues/comments/3');
  expect(publish('newer', ours)).toBe('');
});

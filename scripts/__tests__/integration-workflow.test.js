import { expect, test } from 'bun:test';
import { mkdirSync, readdirSync, mkdtempSync, readFileSync, rmSync, statSync, symlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { buildPlan, githubOutput } from '../ci-plan.ts';
import { CHECK_IDS } from '../ci-policy.ts';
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

test('server tests typecheck integration tests once independently of the Rust matrix', () => {
  const protocol = workflow.jobs['server-integration-lane'];
  const matrix = protocol.strategy.matrix;
  expect(matrix.execution_backend.filter(backend => backend === 'local')).toHaveLength(1);
  expect(matrix.suite.filter(suite => suite.name === 'server-1-of-4')).toHaveLength(1);
  const server = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/server-tests.yml'), 'utf8'));
  const job = server.jobs['server-tests'];
  expect(job.if).toBeUndefined();
  expect(job.needs).toBeUndefined();
  const typecheck = job.steps.findIndex(step => step.run === 'bun run typecheck');
  expect(job.steps.slice(0, typecheck)).toContainEqual({
    name: 'Install test dependencies',
    run: "bun install --frozen-lockfile --filter '!garcon-native'",
  });
  expect(job.steps.slice(0, typecheck)).toContainEqual({
    name: 'Install integration-test dependencies',
    'working-directory': 'integration-tests',
    run: 'bun install --frozen-lockfile',
  });
  expect(protocol.steps.filter(step => step.run?.startsWith('bun install'))).toHaveLength(1);
  const typechecks = [...Object.values(workflow.jobs), ...Object.values(server.jobs)]
    .flatMap(job => job.steps).filter(step => step.run === 'bun run typecheck');
  expect(typechecks).toEqual([{
    name: 'Type-check integration tests',
    'working-directory': 'integration-tests',
    run: 'bun run typecheck',
  }]);
  expect(job.steps[typecheck]).toBe(typechecks[0]);
  expect(protocol.needs).toEqual(['plan', 'build-rust']);
  expect(protocol.env.GARCON_TEST_EXECUTION_BACKEND).toBe('${{ matrix.execution_backend }}');
  expect(JSON.stringify(protocol)).not.toContain('GARCON_TEST_TRACE_DIR');
  expect(JSON.stringify(protocol)).not.toContain('traces coverage');
});

const browserJobs = ['lightpanda-e2e', 'chromium-e2e-shard', 'webkit-e2e'];

test('browser jobs restore one production archive and its hidden freshness marker', () => {
  const producer = workflow.jobs['build-web'];
  expect(producer.needs).toBe('plan');
  const builds = Object.values(workflow.jobs).flatMap(job => job.steps).filter(step => step.run === 'bun run build');
  expect(builds).toHaveLength(1);
  expect(producer.steps).toContain(builds[0]);
  const upload = producer.steps.at(-1);
  expect(upload.uses).toBe('actions/upload-artifact@v4');
  expect(upload.with['include-hidden-files']).toBe(true);
  expect(upload.with['if-no-files-found']).toBe('error');
  const paths = upload.with.path.trim().split('\n');
  expect(paths).toContain('garcon-web.tar');
  expect(paths).toContain('web/build/.garcon-build-input-hash');
  const sources = new Bun.Glob('**/*.{js,ts}');
  const outputs = new Set();
  for (const directory of ['support', 'tests/chromium', 'tests/e2e', 'tests/webkit']) {
    const cwd = join(root, 'integration-tests', directory);
    for (const file of sources.scanSync({ cwd, absolute: true })) {
      const source = readFileSync(file, 'utf8');
      for (const [path] of source.matchAll(/web\/\.svelte-kit\/[^'"`\s]+/g)) outputs.add(path);
    }
  }
  expect(outputs.size).toBeGreaterThan(0);
  for (const path of outputs) expect(paths).toContain(path);
  for (const id of browserJobs) {
    const { steps } = workflow.jobs[id];
    const download = steps.findIndex(step => step.uses === 'actions/download-artifact@v4' && step.with.name === upload.with.name);
    expect(download).toBeGreaterThan(steps.findIndex(step => step.uses === 'actions/checkout@v4'));
    expect(steps[download + 1].run).toBe('tar -xf garcon-web.tar -C web/build');
    expect(steps.findIndex(step => step.run?.startsWith('bun run test:integration:'))).toBeGreaterThan(download + 1);
    expect(steps.some(step => step.run === 'bun run i18n:compile')).toBe(id !== 'lightpanda-e2e');
  }
});

test('server-backed PR jobs share a Rust build and verify launch receipts after their tests', () => {
  expect(workflow.env).toMatchObject({ GARCON_TEST_CONTROLLER: 'rust', GARCON_TEST_WORKER: 'rust' });
  const build = workflow.jobs['build-rust'];
  expect(build['runs-on']).toBe('ubuntu-latest');
  expect(build.needs).toBe('plan');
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
  expect(workflow.jobs['lightpanda-e2e']).toMatchObject({ name: 'Lightpanda E2E' });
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
    expect(job.needs, name).toEqual(browserJobs.includes(name) ? ['plan', 'build-rust', 'build-web'] : ['plan', 'build-rust']);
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
    const run = steps.indexOf(`bun run ${command}`);
    const verify = steps.indexOf('bash scripts/verify-native-test-launches.sh');
    expect(build).toBeGreaterThanOrEqual(0);
    expect(run).toBeGreaterThan(build);
    expect(verify).toBeGreaterThan(run);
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
  const matrix = workflow.jobs[needs];
  expect(matrix.steps[0].uses).toBe('actions/checkout@v4');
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

test('only main pushes populate the exact integration binary cache', () => {
  const { steps } = workflow.jobs['build-rust'];
  const restore = steps.find(step => step.uses === 'actions/cache/restore@v4');
  const save = steps.find(step => step.uses === 'actions/cache/save@v4');
  const miss = "steps.binaries.outputs.cache-hit != 'true'";
  expect(restore.id).toBe('binaries');
  expect(restore.with).toEqual({ key: '${{ steps.inputs.outputs.key }}', path: steps.at(-1).with.path });
  expect(save.with).toEqual(restore.with);
  expect(save.if).toBe(miss + " && github.event_name == 'push' && github.ref == 'refs/heads/main'");
  for (const step of steps.filter(step => step.run?.startsWith('cargo build') || step.uses === 'Swatinem/rust-cache@v2')) {
    expect(steps.indexOf(step)).toBeGreaterThan(steps.indexOf(restore));
    expect(steps.indexOf(step)).toBeLessThan(steps.indexOf(save));
    expect(step.if).toBe(miss);
  }
  expect(steps.at(-1).if).toBeUndefined();
});

test('the binary cache covers Rust sources and their compile-time includes', () => {
  const recipe = workflow.jobs['build-rust'].steps.find(step => step.id === 'inputs').run;
  expect(recipe).toContain('integration-rust-$RUNNER_OS-$RUNNER_ARCH-$ID-$VERSION_ID-${digest%% *}');
  const inputs = recipe.match(/digest=\$\(git ls-tree HEAD -- ([^|]+)\| sha256sum\)/)[1].split(/\s+/);
  expect(inputs).toEqual(expect.arrayContaining([
    '.cargo', '.gitattributes', 'Cargo.toml', 'Cargo.lock', 'rust-toolchain', 'rust-toolchain.toml', 'crates',
    'docs/garcon_script.pyi', 'THIRD_PARTY_NOTICES.txt', '.github/workflows/integration-tests.yml',
  ]));
  for (const fixture of ['package.json', 'contract/fixtures/browser-preview-frame.bin', 'contract/__tests__/script-presets.json']) {
    expect(inputs).not.toContain(fixture);
  }
  const probeSupport = 'crates/garcon-cli/tests/support/';
  const sources = new Map();
  const testModules = new Set();
  for (const file of new Bun.Glob('crates/*/**/*.rs').scanSync({ cwd: root })) {
    if (file.split('/')[2] === 'tests' && !file.startsWith(probeSupport)) continue;
    const source = readFileSync(join(root, file), 'utf8');
    const directory = /\/(lib|main|mod)\.rs$/.test(file) ? dirname(file) : file.slice(0, -3);
    for (const [, name] of source.matchAll(/#\[cfg\(test\)\]\s+mod (\w+);/g)) {
      testModules.add(directory + '/' + name + '.rs');
    }
    if (source.includes('include') || file.startsWith(probeSupport)) sources.set(file, source);
  }
  expect(sources.has(probeSupport + 'ipc_restart_probe.rs')).toBe(true);
  const external = new Set();
  for (const [file, source] of sources) {
    if (testModules.has(file)) continue;
    for (const match of source.matchAll(/\binclude(?:_str|_bytes)?\s*!\s*[(\[{]\s*/g)) {
      const argument = source.slice(match.index + match[0].length);
      if (argument.startsWith('concat!(env!("OUT_DIR"), "/abi")')) continue;
      const literal = argument.match(/^"([^"\\]+)"\s*,?\s*[)\]}]/);
      const manifest = argument.match(/^concat!\(\s*env!\("CARGO_MANIFEST_DIR"\),\s*"\/([^"\\]+)"\s*,?\s*\)/);
      expect(literal ?? manifest, file + ': ' + argument.slice(0, 100)).toBeTruthy();
      const target = literal
        ? resolve(root, dirname(file), literal[1])
        : resolve(root, ...file.split('/').slice(0, 2), manifest[1]);
      const path = relative(root, target).replaceAll('\\', '/');
      if (path.startsWith('crates/')) continue;
      external.add(path);
      expect(inputs.includes(path), file + ' includes ' + path).toBe(true);
    }
  }
  expect(external.has('THIRD_PARTY_NOTICES.txt')).toBe(true);
  const dockerfile = readFileSync(join(root, 'Dockerfile'), 'utf8');
  const rustStage = dockerfile.split(/^FROM /m).find(stage => / AS rust-build$/m.test(stage));
  const copied = [...rustStage.matchAll(/^COPY (.+)$/gm)].flatMap(([, args]) => {
    const paths = args.split(/\s+/);
    const destination = paths.pop();
    return paths.filter(path => join(destination, path.split('/').at(-1)).replaceAll('\\', '/') === path);
  });
  for (const path of external) expect(copied, 'Docker Rust stage needs ' + path).toContain(path);
});

test.each(['lightpanda-e2e', 'webkit-e2e', 'transcript-search-scale-gate'])(
  '%s rejects every unsuccessful prerequisite before checkout', id => {
    const job = workflow.jobs[id];
    expect(job['continue-on-error']).toBeUndefined();
    const first = job.steps[0];
    expect(first.if).toBeUndefined();
    expect(first['continue-on-error']).toBeUndefined();
    const builds = { PLAN_RESULT: '${{ needs.plan.result }}', BUILD_RESULT: '${{ needs.build-rust.result }}' };
    if (browserJobs.includes(id)) builds.WEB_RESULT = '${{ needs.build-web.result }}';
    expect(first.env).toEqual(builds);
    for (const variable of Object.keys(builds)) {
      for (const outcome of ['success', 'failure', 'cancelled', 'skipped', '']) {
        const result = Bun.spawnSync(['bash', '-e', '-c', first.run], {
          env: { ...process.env, PLAN_RESULT: 'success', BUILD_RESULT: 'success', WEB_RESULT: 'success', [variable]: outcome },
        });
        expect(result.exitCode, variable + ': ' + outcome).toBe(outcome === 'success' ? 0 : 1);
      }
    }
  },
);

test.each(['code-health', 'docs'])('%s cancels only superseded runs of the same PR', name => {
  const file = resolve(root, `.github/workflows/${name}.yml`);
  expect(Bun.YAML.parse(readFileSync(file, 'utf8')).concurrency).toEqual({
    group: "${{ github.workflow }}-${{ github.event_name == 'pull_request' && github.ref || github.run_id }}",
    'cancel-in-progress': "${{ github.event_name == 'pull_request' }}",
  });
});

const planAction = Bun.YAML.parse(readFileSync(resolve(root, '.github/actions/ci-plan/action.yml'), 'utf8'));

test('the composite action exposes every planner output and only adds coverage for full-ci', () => {
  const plan = buildPlan([], { base: 'base', head: 'head', forced: 'full' });
  const keys = githubOutput(plan).trim().split('\n').map(line => line.split('=')[0]);
  expect(keys).toEqual([...CHECK_IDS, 'integration', 'scenarios']);
  expect(Object.keys(planAction.outputs).sort()).toEqual(keys.sort());
  for (const key of keys) expect(planAction.outputs[key].value).toBe('${{ steps.plan.outputs.' + key + ' }}');
  const [bun, planner] = planAction.runs.steps;
  expect(bun.uses).toMatch(/^oven-sh\/setup-bun@[a-f0-9]{40}$/);
  expect(planner).toEqual({
    id: 'plan',
    shell: 'bash',
    env: { CI_PLAN_FULL: "${{ contains(github.event.pull_request.labels.*.name, 'full-ci') }}" },
    run: 'bun scripts/ci-plan.ts --github',
  });
});

const plannedJobs = {
  'integration-tests': {
    'build-rust': 'integration',
    'build-web': 'lightpanda chromium webkit acceptance',
    'server-integration-lane': 'server_matrix',
    'server-integration': 'server_matrix',
    'claude-live': 'live_providers',
    'codex-live': 'live_providers',
    'opencode-live': 'live_providers',
    'lightpanda-e2e': 'lightpanda',
    'transcript-search-scale-gate': 'search_scale',
    'chromium-e2e-shard': 'chromium',
    'chromium-e2e': 'chromium',
    'webkit-e2e': 'webkit',
  },
  'rust-parity': { 'rust-parity': 'rust_tests', 'release-checks': 'rust_tests' },
  'rust-macos': { 'macos-smoke': 'macos_smoke' },
  'rust-windows': { 'windows-smoke': 'windows_smoke' },
};

const requiredNames = new Set([
  'server-tests', 'web-tests', 'build-exe', 'Lightpanda E2E', 'transcript-search-scale-gate',
  'Server protocol integration', 'rust-lint', 'Chromium E2E', 'WebKit E2E', 'rust-parity',
  'release-checks', 'change-guards', 'macos-smoke',
]);

const readWorkflow = name => Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows', name + '.yml'), 'utf8'));

function expectPlanner(job) {
  const [checkout, action] = job.steps;
  expect(checkout.uses).toStartWith('actions/checkout@');
  expect(checkout.with).toEqual({ 'fetch-depth': 2, 'persist-credentials': false });
  expect(checkout.if).toBeUndefined();
  expect(action).toEqual({ uses: './.github/actions/ci-plan', id: 'plan' });
  expect(job.if).toBeUndefined();
  expect(job.needs).toBeUndefined();
  expect(job['runs-on']).toBe('ubuntu-latest');
  expect(job['continue-on-error']).toBeUndefined();
}

test.each(Object.entries(plannedJobs))('%s forwards every selection and fails required checks on a broken plan', (file, jobs) => {
  const { on, jobs: actual } = readWorkflow(file);
  expect(on.pull_request).toEqual(null);
  expectPlanner(actual.plan);
  const keys = new Set(Object.values(jobs).flatMap(value => value.split(' ')));
  if (file === 'integration-tests') keys.add('scenarios');
  expect(Object.keys(actual.plan.outputs).sort()).toEqual([...keys].sort());
  for (const key of keys) {
    expect(planAction.outputs[key]).toBeDefined();
    expect(actual.plan.outputs[key]).toBe('${{ steps.plan.outputs.' + key + ' }}');
  }
  for (const [id, selection] of Object.entries(jobs)) {
    const job = actual[id];
    expect([job.needs].flat()).toContain('plan');
    const condition = selection.split(' ').map(key => "needs.plan.outputs." + key + " != 'false'").join(' || ');
    if (!requiredNames.has(job.name ?? id)) {
      const dispatch = id === 'windows-smoke'
        ? "(github.event_name != 'workflow_dispatch' || inputs.smoke == 'windows-smoke') && " : '';
      expect(job.if).toBe('${{ ' + dispatch + condition + ' }}');
      continue;
    }
    expect(job.if).toBe("${{ !cancelled() && (needs.plan.result != 'success' || " + condition + ") }}");
    expect(job['continue-on-error']).toBeUndefined();
    const [first] = job.steps;
    expect(first.if).toBeUndefined();
    expect(first['continue-on-error']).toBeUndefined();
    expect(first.env.PLAN_RESULT).toBe('${{ needs.plan.result }}');
    for (const result of ['success', 'failure', 'cancelled', 'skipped', '']) {
      const env = Object.fromEntries(Object.keys(first.env).map(key => [key, 'success']));
      env.PLAN_RESULT = result;
      expect(Bun.spawnSync(['bash', '-ec', first.run], { env }).exitCode, id).toBe(result === 'success' ? 0 : 1);
    }
  }
});

test.each([['web-tests', 'web'], ['rust-lint', 'rust_lint']])('%s plans before all conditional steps', (file, key) => {
  const { on, jobs } = readWorkflow(file);
  expect(on.pull_request).toEqual(null);
  expectPlanner(jobs[file]);
  expect(CHECK_IDS).toContain(key);
  const work = jobs[file].steps.slice(2);
  expect(work.length).toBeGreaterThan(0);
  for (const step of work) expect(step.if).toBe("steps.plan.outputs." + key + " != 'false'");
});

test.each([
  ['success', 'true', false, true],
  ['success', 'false', false, false],
  ['success', '', false, true],
  ['failure', 'false', false, true],
  ['cancelled', 'false', false, true],
  ['success', 'true', true, false],
])('required checks with plan %s, selection %s and cancellation %s', (plan, selected, cancelled, run) => {
  for (const [name, jobs] of Object.entries(plannedJobs)) {
    const actual = readWorkflow(name).jobs;
    for (const [id, key] of Object.entries(jobs)) {
      if (!requiredNames.has(actual[id].name ?? id)) continue;
      const condition = actual[id].if.slice(3, -2)
        .replace('!cancelled()', '"$CANCELLED" != true')
        .replace('needs.plan.result', '"$PLAN"')
        .replace('needs.plan.outputs.' + key, '"$SELECTED"');
      const result = Bun.spawnSync(['bash', '-c', '[[ ' + condition + ' ]]'], {
        env: { PLAN: plan, SELECTED: selected, CANCELLED: String(cancelled) },
      });
      expect(result.exitCode, id).toBe(run ? 0 : 1);
    }
  }
});

test('Build Executable plans distributions only on pull requests and sets up Bun independently for releases', () => {
  const { on, jobs } = readWorkflow('build-exe');
  expect(on.pull_request).toBeNull();
  const [checkout, bun, plan, validate] = jobs.version.steps;
  expect(checkout.with).toEqual({ 'fetch-depth': 2, 'persist-credentials': false });
  expect(bun.uses).toMatch(/^oven-sh\/setup-bun@[a-f0-9]{40}$/);
  expect(bun.with).toEqual({ 'bun-version': '1.4.3' });
  expect(bun.if).toBe("github.event_name != 'pull_request'");
  expect(plan).toEqual({ uses: './.github/actions/ci-plan', id: 'plan', if: "github.event_name == 'pull_request'" });
  expect(Object.values(jobs).flatMap(job => job.steps ?? []).filter(step => step.uses === plan.uses)).toEqual([plan]);
  expect(validate.id).toBe('version');
  expect(validate.if).toBeUndefined();
  for (const event of Object.keys(on)) {
    const runs = step => Bun.spawnSync(['bash', '-c', '[[ ' + step.if.replace('github.event_name', '"$EVENT"') + ' ]]'], {
      env: { EVENT: event },
    }).exitCode;
    expect(runs(plan)).toBe(event === 'pull_request' ? 0 : 1);
    expect(runs(bun)).toBe(event === 'pull_request' ? 1 : 0);
  }
  for (const key of ['linux_dist', 'darwin_dist']) {
    expect(CHECK_IDS).toContain(key);
    expect(jobs.version.outputs[key]).toBe('${{ steps.plan.outputs.' + key + ' }}');
  }
});

function handlesPullRequests(on) {
  const events = typeof on === 'string' ? [on] : Array.isArray(on) ? on : Object.keys(on);
  return events.some(event => event === 'pull_request' || event === 'pull_request_target');
}

test('the inventory recognizes all pull request trigger forms', () => {
  for (const event of ['pull_request', 'pull_request_target']) {
    for (const on of [event, ['push', event], { [event]: null }]) expect(handlesPullRequests(on)).toBe(true);
  }
  expect(handlesPullRequests(['push', 'workflow_dispatch'])).toBe(false);
});

const pullRequestWorkflows = readdirSync(resolve(root, '.github/workflows'))
  .filter(file => /\.ya?ml$/.test(file))
  .map(file => ({ file, ...Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows', file), 'utf8')) }))
  .filter(({ on }) => handlesPullRequests(on));

test.each([...requiredNames])('exactly one PR job can report the required check %s', name => {
  const owners = pullRequestWorkflows.flatMap(({ file, jobs }) => Object.entries(jobs)
    .filter(([id, job]) => (job.name ?? id) === name)
    .map(([id]) => file + '/' + id));
  expect(owners, owners.join(', ')).toHaveLength(1);
});

function excludesPullRequests(job, jobs) {
  if (!job.if) return [job.needs].flat().some(id => id && excludesPullRequests(jobs[id], jobs));
  const condition = job.if
    .replaceAll('github.event_name', '"pull_request"')
    .replace(/!cancelled\(\)|always\(\)|startsWith\([^)]+\)/g, 'true')
    .replace(/(?:inputs|needs|github)\.[\w.-]+ == '[^']*'/g, 'true');
  return Bun.spawnSync(['bash', '-c', '[[ ' + condition + ' ]]']).exitCode === 1;
}

test('every job in a pull request workflow has a coverage decision', () => {
  const always = {
    'code-health': ['change-guards'],
    docs: ['site'],
    'server-tests': ['server-tests'],
    'native-app': ['desktop', 'android', 'ios', 'ios-device', 'ios-upgrade'],
    'docker-publish': ['verify_pr'],
    'build-exe': ['version'],
  };
  const outsidePullRequests = {
    'rust-windows': ['linux-aarch64-musl', 'windows-x64-dist'],
    'docker-publish': ['source', 'publish_sha', 'smoke', 'promote_main', 'promote_release'],
    'build-exe': ['native', 'assemble', 'darwin-install', 'release', 'canary'],
  };
  const selected = {
    ...Object.fromEntries(Object.entries(plannedJobs).map(([file, jobs]) => [file, ['plan', ...Object.keys(jobs)]])),
    'web-tests': ['web-tests'],
    'rust-lint': ['rust-lint'],
    'build-exe': ['web', 'build-exe', 'darwin', 'rust-dist', 'canary-verify', 'build-check'],
  };
  const actual = [];
  for (const { file, jobs } of pullRequestWorkflows) {
    const name = file.split('.')[0];
    actual.push(name);
    const expected = [always, selected, outsidePullRequests].flatMap(group => group[name] ?? []);
    expect(Object.keys(jobs).sort(), file).toEqual(expected.sort());
    for (const [id, job] of Object.entries(jobs)) {
      const label = file + '/' + id;
      if (outsidePullRequests[name]?.includes(id)) {
        expect(excludesPullRequests(job, jobs), label).toBe(true);
        continue;
      }
      if (always[name]?.includes(id) && requiredNames.has(job.name ?? id)) expect(job.if, label).toBeUndefined();
      for (const step of job.steps ?? []) expect(step['continue-on-error'], label).toBeUndefined();
    }
  }
  expect(actual.sort()).toEqual(Object.keys({ ...always, ...selected }).sort());
});

import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseTestArguments, selectTestFiles } from '../run-test-files.js';

const root = resolve(import.meta.dir, '../..');
const workflow = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/integration-tests.yml'), 'utf8'));
const lane = workflow.jobs['chromium-e2e-shard'];
const gate = workflow.jobs['chromium-e2e'];

test('native parity requires both named OpenCode permission-limit cases in all three lanes', () => {
  const native = Bun.YAML.parse(readFileSync(resolve(root, '.github/workflows/rust-parity.yml'), 'utf8'));
  const steps = native.jobs['rust-parity'].steps;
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

test('protocol integration typechecks on exactly one required matrix leg after building Rust', () => {
  const protocol = workflow.jobs['server-integration-lane'];
  const matrix = protocol.strategy.matrix;
  expect(matrix.execution_backend.filter(backend => backend === 'local')).toHaveLength(1);
  expect(matrix.suite.filter(suite => suite.name === 'server-1-of-4')).toHaveLength(1);
  const typecheck = protocol.steps.findIndex(step => step.run === 'bun run typecheck');
  expect(protocol.steps.slice(0, typecheck)).toContainEqual({
    name: 'Install workspace dependencies for integration typechecking',
    if: protocol.steps[typecheck].if,
    run: "bun install --frozen-lockfile --filter '!garcon-native'",
  });
  const typechecks = Object.values(workflow.jobs).flatMap(job => job.steps)
    .filter(step => step.run === 'bun run typecheck');
  expect(typechecks).toEqual([
    {
      name: 'Type-check integration tests',
      if: "${{ matrix.execution_backend == 'local' && matrix.suite.name == 'server-1-of-4' }}",
      'working-directory': 'integration-tests',
      run: 'bun run typecheck',
    },
  ]);
  expect(protocol.needs).toBe('build-rust');
  expect(workflow.jobs['server-integration']).toMatchObject({
    name: 'Server protocol integration',
    needs: 'server-integration-lane',
    if: '${{ always() }}',
  });
  expect(protocol.env.GARCON_TEST_EXECUTION_BACKEND).toBe('${{ matrix.execution_backend }}');
  expect(JSON.stringify(protocol)).not.toContain('GARCON_TEST_TRACE_DIR');
  expect(JSON.stringify(protocol)).not.toContain('traces coverage');
});

test('server-backed PR jobs share a Rust build and verify launch receipts after their tests', () => {
  expect(workflow.env).toMatchObject({ GARCON_TEST_CONTROLLER: 'rust', GARCON_TEST_WORKER: 'rust' });
  const build = workflow.jobs['build-rust'];
  expect(build['runs-on']).toBe('ubuntu-latest');
  expect(build.if).toBeUndefined();
  expect(build.steps).toEqual(expect.arrayContaining([
    expect.objectContaining({ uses: 'Swatinem/rust-cache@v2' }),
    expect.objectContaining({ run: 'cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli -p garcon-monty-worker' }),
    expect.objectContaining({ run: 'cargo build --locked --release -p garcon-cli --example ipc-restart-probe' }),
  ]));
  const upload = build.steps.find(step => step.uses === 'actions/upload-artifact@v4');
  expect(upload.with.path.trim().split('\n')).toEqual([
    'target/release/garcon-controller', 'target/release/garcon-executor',
    'target/release/garcon-cli', 'target/release/garcon-monty-worker', 'target/release/examples/ipc-restart-probe',
  ]);
  expect(workflow.jobs['lightpanda-e2e']).toMatchObject({ name: 'Lightpanda E2E', if: '${{ !cancelled() }}' });
  expect(workflow.jobs['transcript-search-scale-gate'].if).toBe('${{ !cancelled() }}');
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
    expect(job.needs, name).toBe('build-rust');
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
    const binaries = ['garcon-controller', 'garcon-executor', 'garcon-cli', 'garcon-monty-worker', 'examples/ipc-restart-probe'];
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
    rmSync(join(bin, 'garcon-monty-worker'));
    expect(prepare()).not.toBe(0);
    writeFileSync(join(bin, 'garcon-monty-worker'), '', { mode: 0o755 });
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
    const build = steps.indexOf('cargo build --locked --release -p garcon-controller -p garcon-executor -p garcon-cli -p garcon-monty-worker');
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

test('stable Chromium gate always runs and rejects every non-success result', () => {
  expect(gate.name).toBe('Chromium E2E');
  expect(gate.needs).toBe('chromium-e2e-shard');
  expect(gate.if).toBe('${{ always() }}');
  expect(gate['continue-on-error']).toBeUndefined();
  const step = gate.steps[0];
  expect(step.env.SHARDS_RESULT).toBe('${{ needs.chromium-e2e-shard.result }}');
  expect(step['continue-on-error']).toBeUndefined();
  for (const outcome of ['success', 'failure', 'cancelled', 'skipped', '']) {
    const result = Bun.spawnSync(['bash', '-e', '-c', step.run], {
      env: { ...process.env, SHARDS_RESULT: outcome },
      stdout: 'pipe', stderr: 'pipe',
    });
    expect(result.exitCode, outcome).toBe(outcome === 'success' ? 0 : 1);
  }
});

test.each([
  ['server-integration-lane', 'Run server integration tests', '${{ matrix.suite.script }}'],
  ['webkit-e2e', 'Run WebKit E2E', undefined],
])('%s requires executable Chrome before running executor browser tests', (job, runName, condition) => {
  const { steps } = workflow.jobs[job];
  const setup = steps.find(step => step.name === 'Locate Chrome for executor browser tests');
  expect(setup).toBeDefined();
  expect(setup.if).toBe(condition);
  expect(setup['continue-on-error']).toBeUndefined();
  expect(steps.indexOf(setup)).toBeLessThan(steps.findIndex(step => step.name === runName));

  const directory = mkdtempSync(join(tmpdir(), 'garcon-executor-chrome-'));
  try {
    const output = join(directory, 'env');
    const chrome = join(directory, 'google-chrome');
    const locate = () => Bun.spawnSync([Bun.which('bash'), '-e', '-c', setup.run], {
      env: { PATH: directory, GITHUB_ENV: output },
      stdout: 'pipe', stderr: 'pipe',
    }).exitCode;
    writeFileSync(output, '');
    expect(locate()).not.toBe(0);
    expect(readFileSync(output, 'utf8')).toBe('');
    writeFileSync(chrome, '', { mode: 0o755 });
    expect(locate()).toBe(0);
    expect(readFileSync(output, 'utf8')).toBe(`GARCON_TEST_BROWSER_EXECUTABLE=${chrome}\n`);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});

test('WebKit smoke runs independently with bounded setup, tests and diagnostics', () => {
  const webkit = workflow.jobs['webkit-e2e'];
  expect(webkit.name).toBe('WebKit E2E');
  expect(webkit['runs-on']).toBe('ubuntu-latest');
  expect(webkit['continue-on-error']).toBeUndefined();
  expect(webkit.if).toBeUndefined();
  const install = webkit.steps.find(step => step.name === 'Install WebKit');
  expect(install.run).toBe('bunx playwright install --with-deps webkit');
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

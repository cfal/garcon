import { expect, test } from 'bun:test';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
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
for lane in in-process remote-controller-dials remote-executor-dials; do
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

test('protocol integration typechecks on exactly one required matrix leg without a new dependency', () => {
  const protocol = workflow.jobs['server-integration-lane'];
  const matrix = protocol.strategy.matrix;
  expect(matrix.execution_backend.filter(backend => backend === 'in-process')).toHaveLength(1);
  expect(matrix.suite.filter(suite => suite.name === 'server-1-of-4')).toHaveLength(1);
  expect(protocol.steps.filter(step => step.run === 'bun run typecheck')).toEqual([
    {
      name: 'Type-check integration tests',
      if: "${{ matrix.execution_backend == 'in-process' && matrix.suite.name == 'server-1-of-4' }}",
      'working-directory': 'integration-tests',
      run: 'bun run typecheck',
    },
  ]);
  expect(protocol.needs).toBeUndefined();
  expect(workflow.jobs['server-integration'].needs).toBe('server-integration-lane');
});

test('Chromium matrix covers the entire inventory once with serial file isolation', () => {
  expect(lane.strategy['fail-fast']).toBe(false);
  const step = lane.steps.find(step => step.name === 'Run Chromium E2E');
  const shards = lane.strategy.matrix.shard;
  expect(step.env.CHROMIUM_SHARD).toBe('${{ matrix.shard }}/' + shards.length);
  expect(shards).toEqual(Array.from({ length: shards.length }, (_, index) => index + 1));
  expect(shards.length).toBeGreaterThan(1);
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
  expect(upload.with.name).toBe('chromium-e2e-diagnostics-${{ matrix.shard }}-of-2');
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
    // curl writes the release bytes, or leaves a partial file and fails as an HTTP error does;
    // docker hands out the image bytes from create and cp.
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

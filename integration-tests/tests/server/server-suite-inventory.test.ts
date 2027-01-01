import { expect, test } from 'bun:test';
import { readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { DISTRIBUTION_SERVER_SUITES, FIXTURE_ONLY_SUITES, selectServerSuites, serverSuiteName, SERVER_TITLE_PLATFORM_LIMITS, SINGLE_RUN_SUITES } from '../../support/server-suite-inventory.js';
import { STARTUP_PREFERENCES_EXCEPTIONS } from '../../support/startup-preferences-inventory.js';

const root = fileURLToPath(new URL('../..', import.meta.url));
const files = [...new Bun.Glob('tests/server/*.test.{ts,js}').scanSync({ cwd: root })];

test('startup preference exceptions are owned by server suites', async () => {
  for (const [key, { suite, reason }] of Object.entries(STARTUP_PREFERENCES_EXCEPTIONS)) {
    const file = `tests/server/${suite}.test.ts`;
    expect(files).toContain(file);
    expect(reason.length).toBeGreaterThan(20);
    expect(await readFile(`${root}/${file}`, 'utf8')).toContain(`'${key}'`);
  }
});

test('native lanes share an inventory and new suites run on all backends', () => {
  const local = selectServerSuites(files, 'local');
  const remote = selectServerSuites(files, 'remote-controller-dials');
  expect(local).toEqual(files.filter(file => !Object.hasOwn(DISTRIBUTION_SERVER_SUITES, serverSuiteName(file))).sort());
  expect(selectServerSuites(files, 'remote-executor-dials')).toEqual(remote);
  expect(selectServerSuites(['tests/server/new-runtime.test.ts'], 'remote-controller-dials'))
    .toEqual(['tests/server/new-runtime.test.ts']);
  const names = new Set(files.map(serverSuiteName));
  for (const [name, reason] of Object.entries(SINGLE_RUN_SUITES)) {
    expect(names.has(name)).toBe(true);
    expect(reason.length).toBeGreaterThan(20);
    for (const file of files.filter(file => serverSuiteName(file) === name)) {
      expect(remote).not.toContain(file);
    }
  }
  expect(remote).toEqual(local.filter(file => !SINGLE_RUN_SUITES[serverSuiteName(file)]));
  for (const { suite, platform, reason } of Object.values(SERVER_TITLE_PLATFORM_LIMITS)) {
    const file = `tests/server/${suite}.test.ts`;
    expect(platform).toBe('linux');
    expect(reason.length).toBeGreaterThan(20);
    expect(local).toContain(file);
    expect(remote).toContain(file);
  }
  for (const name of ['chat-lifecycle', 'delegated-start-progress', 'garcon-cli', 'garcon-cli-add-row', 'git-comparison', 'git-refs', 'git-worktrees', 'git-read-deadline',
    'shell-authoring', 'shell-continuity', 'shell-review-regressions']) {
    expect(remote).toContain(`tests/server/${name}.test.ts`);
  }
});

test('a suite that reads the execution backend runs on every backend', async () => {
  for (const name of Object.keys(SINGLE_RUN_SUITES)) {
    const file = files.find(file => serverSuiteName(file) === name);
    expect(await readFile(`${root}/${file}`, 'utf8'), name).not.toMatch(/\bexecutionBackend\(\)/);
  }
});

test('distribution-only server suites are wired to the packaged roles, not the ordinary lanes', async () => {
  const workflow = await readFile(`${root}/../.github/workflows/rust-dist.yml`, 'utf8');
  const { jobs } = Bun.YAML.parse(workflow) as { jobs: { 'rust-dist': { steps: { run?: string }[] } } };
  for (const [name, reason] of Object.entries(DISTRIBUTION_SERVER_SUITES)) {
    const file = `tests/server/${name}.test.ts`;
    expect(files).toContain(file);
    expect(reason.length).toBeGreaterThan(20);
    for (const lane of ['local', 'remote-controller-dials', 'remote-executor-dials'] as const) {
      expect(selectServerSuites(files, lane)).not.toContain(file);
    }
    expect(jobs['rust-dist'].steps.some(({ run }) => run?.includes(file))).toBe(true);
  }
});

test('server suites without a launch fixture declare their evidence classification', async () => {
  const launchModules = new Set([
    'cli-fixture', 'execution-backend', 'garcon-process', 'integration-fixture', 'suite-launch-evidence',
  ].map(name => `../../support/${name}.js`));
  const transpiler = new Bun.Transpiler({ loader: 'ts' });
  const undeclared: string[] = [];
  for (const file of Object.keys(FIXTURE_ONLY_SUITES)) expect(files).toContain(file);
  for (const file of files) {
    if (Object.hasOwn(FIXTURE_ONLY_SUITES, file)) continue;
    const imports = transpiler.scanImports(await readFile(`${root}/${file}`, 'utf8'));
    if (!imports.some(({ path }) => launchModules.has(path))) undeclared.push(file);
  }
  expect(undeclared.sort()).toEqual([]);
});

test('matrix suites cannot silently pin their fixture or duplicate a backend matrix', async () => {
  for (const file of selectServerSuites(files, 'remote-controller-dials')) {
    const source = await readFile(`${root}/${file}`, 'utf8');
    expect(source, file).not.toMatch(/executionBackend:\s*['"]local['"]/);
    expect(source, file).not.toMatch(/['"]remote-(?:controller|executor)-dials['"]/);
  }
});

test('CI runs the shared server inventory and SACS on all three backends', async () => {
  const source = await readFile(`${root}/../.github/workflows/integration-tests.yml`, 'utf8');
  const { jobs } = Bun.YAML.parse(source) as { jobs: { 'server-integration-lane': { strategy: { matrix: unknown } } } };
  const serverSuites = (count: number) => [
    ...Array.from({ length: count }, (_, index) => ({
      name: `server-${index + 1}-of-${count}`,
      script: 'test:server:lane',
      shard: `${index + 1}/${count}`,
    })),
    { name: 'sacs', path: 'tests/sacs', shard: '1/1', test_timeout: 120000 },
  ];
  expect(jobs['server-integration-lane'].strategy.matrix).toEqual({
    execution_backend: ['local', 'remote-controller-dials'],
    suite: serverSuites(4),
    include: serverSuites(3).map(suite => ({ execution_backend: 'remote-executor-dials', suite })),
  });
});

test('live CI lanes use agent-specific secrets and audit all private configuration', async () => {
  const source = await readFile(`${root}/../.github/workflows/integration-tests.yml`, 'utf8');
  const workflow = Bun.YAML.parse(source);
  for (const agent of ['claude', 'codex']) {
    const key = `${agent.toUpperCase()}_TESTING_KEY`;
    const baseUrl = `${agent.toUpperCase()}_TESTING_BASE_URL`;
    const model = `${agent.toUpperCase()}_TESTING_MODEL`;
    const environment = {
      [key]: '${{ secrets.' + key + ' }}',
      [baseUrl]: '${{ secrets.' + baseUrl + ' }}',
      [model]: '${{ secrets.' + model + ' }}',
    };
    expect(workflow).toMatchObject({ jobs: {
      [`${agent}-live`]: { steps: expect.arrayContaining([
        expect.objectContaining({ id: agent === 'claude' ? 'claude-config' : 'codex-key', env: {
          ...environment,
          EVENT_NAME: '${{ github.event_name }}',
          HEAD_REPO: '${{ github.event.pull_request.head.repo.full_name }}',
          REPO: '${{ github.repository }}',
          ACTOR: '${{ github.actor }}',
        } }),
        expect.objectContaining({ run: `bun run test:live:${agent}`, env: environment }),
        expect.objectContaining({
          id: `${agent}-diagnostics-audit`, env: environment,
          run: expect.stringContaining(`for value in "$${key}" "$${baseUrl}" "$${model}"; do`),
        }),
      ]) },
    } });
  }
});

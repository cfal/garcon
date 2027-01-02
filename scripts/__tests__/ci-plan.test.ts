import { expect, test } from 'bun:test';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, posix } from 'node:path';
import { buildPlan, changedFiles, classifyPath, fastCommands, githubOutput } from '../ci-plan.ts';
import { CHECK_IDS, SHARED_BUILDS, type CheckId } from '../ci-policy.ts';
import { rustPathSites } from '../repository-layout-checks.ts';

const root = join(import.meta.dir, '../..');
const tracked = execFileSync('git', ['ls-files', '-z'], { cwd: root, encoding: 'utf8', maxBuffer: 16 << 20 }).split('\0').filter(Boolean);
const files = new Set(tracked);
const read = (path: string) => readFileSync(join(root, path), 'utf8');
const checksFor = (...paths: string[]) => {
  const { reasons } = buildPlan(paths.map(path => ({ path, classes: classifyPath(path) })));
  return CHECK_IDS.filter(check => reasons[check].length);
};

const all = [...CHECK_IDS];
const rust = all.filter(id => id !== 'darwin_dist');
const web: CheckId[] = ['web', 'lightpanda', 'chromium', 'webkit', 'acceptance', 'search_scale'];
test.each([
  ['LICENSE', all],
  ['crates/a/Cargo.toml', all],
  ['crates/garcon-cli/tests/support/mod.rs', rust],
  ['crates/garcon-cli/tests/oracles/ipc-client.ts', ['web', 'rust_tests', 'rust_lint', 'linux_dist', 'macos_smoke', 'windows_smoke']],
  ['crates/garcon-http/tests/cases/json-boundary/cases.jsonl', ['server_matrix', 'rust_tests', 'rust_lint', 'macos_smoke', 'windows_smoke']],
  ['web/src/test/app/paths.ts', web],
  ['integration-tests/tests/server/workspace-writes-shutdown.test.ts', ['web', 'server_matrix', 'rust_tests', 'windows_smoke']],
  ['docs/notes.md', []],
  ['native/icons/logo.png', []],
  ['integration-tests/tests/bombadil/test.ts', ['web']],
  ['scripts/__tests__/unit.test.js', ['web']],
  ['web/src/share.svelte', web],
  ['web/src/test/helper.ts', ['web']],
  ['web/src/a.test.ts', ['web']],
  ['knip.ts', ['web']],
  ['integration-tests/tests/e2e/a.test.ts', ['web', 'lightpanda']],
  ['integration-tests/tests/chromium/a.test.ts', ['web', 'chromium']],
  ['integration-tests/tests/webkit/a.test.ts', ['web', 'webkit']],
  ['integration-tests/acceptance/catalog.ts', ['web', 'acceptance']],
  ['integration-tests/tests/search-gate/a.ts', ['web', 'search_scale']],
  ['integration-tests/tests/live/a.ts', ['web', 'live_providers']],
  ['integration-tests/tests/windows/a.ts', ['web', 'windows_smoke']],
  ['integration-tests/tests/server/a.ts', ['web', 'server_matrix', 'rust_tests']],
  ['integration-tests/tests/server/executor-cli-ipc-restart.test.ts', ['web', 'server_matrix', 'rust_tests', 'linux_dist', 'windows_smoke']],
  ['integration-tests/support/shared.ts', rust.filter(id => id !== 'rust_lint')],
  ['integration-tests/support/chromium-fixture.ts', ['web', 'lightpanda', 'chromium', 'webkit', 'acceptance']],
  ['scripts/install-fx-cli.ts', ['web', 'server_matrix', 'rust_tests']],
  ['.github/workflows/native-app.yml', []],
  ['integration-tests/README.md', []],
  ['docs/garcon_workflow.pyi', ['rust_tests']],
  ['crates/a/tests/check.rs', ['web', 'rust_tests', 'rust_lint', 'macos_smoke', 'windows_smoke']],
  ['crates/garcon-agent-pi/src/lib.rs', rust],
  ['crates/garcon-http/src/routes/new.rs', rust],
  ['crates/a/src/macos.rs', all],
  ['docs/garcon_script.pyi', rust],
  ['THIRD_PARTY_NOTICES.txt', rust],
  ['web/src/lib/theme/__tests__/editor-font-fixture.ts', ['web', 'chromium']],
  ['integration-tests/support/bombadil-fixture.ts', ['web']],
  ['contract/chat.ts', rust],
  ['crates/a/build.rs', all],
  ['scripts/build-darwin.sh', all],
  ['scripts/ci-policy.ts', all],
  ['scripts/new.ts', all],
  ['integration-tests/suite-durations.json', ['lightpanda', 'chromium', 'webkit', 'acceptance', 'server_matrix']],
  ['scripts/acceptance-run.ts', ['web', 'acceptance']],
  ['scripts/ci-report.ts', ['web']],
  ['unexpected/file', all],
  ['native/scripts/distribution.js', ['web', 'linux_dist']],
  ['native/src/launcher.js', ['web', 'chromium']],
  ['crates/garcon-runtime/tests/fixtures/fake-gh.js', ['web', 'lightpanda', 'chromium', 'acceptance', 'server_matrix', 'rust_tests', 'rust_lint', 'linux_dist', 'macos_smoke', 'windows_smoke']],
  ['web/src/lib/workflows/simulation/workflow-presets.ts', [...web.slice(0, 5), 'server_matrix', 'search_scale']],
  ['native/tests/a.js', ['web']],
] as [string, CheckId[]][])('checks for %s', (path, checks) => expect(checksFor(path)).toEqual(checks));

test('a change that needs nothing skips everything, and mixed changes add up', () => {
  expect(githubOutput(buildPlan([]))).toBe(`skip=,${[...CHECK_IDS, ...Object.keys(SHARED_BUILDS)].join(',')},\nscenarios={"scenarios":[],"gaps":[]}\n`);
  expect(checksFor('docs/a.md', 'web/src/x.ts', 'docs/garcon_workflow.pyi')).toEqual([...web, 'rust_tests']);
});

test('workflows that plan or run planned checks select everything and the others nothing', () => {
  for (const path of tracked.filter(path => path.startsWith('.github/workflows/'))) {
    const planned = read(path).includes('uses: ./.github/actions/ci-plan') || path.endsWith('/rust-dist.yml');
    expect(checksFor(path), path).toEqual(planned ? all : []);
  }
});

test('files outside the crates that Rust code names select the Rust tests', () => {
  const inputs = new Set<string>();
  for (const file of tracked.filter(path => path.startsWith('crates/') && path.endsWith('.rs'))) {
    const source = read(file);
    for (const [, path] of source.matchAll(/include_(?:str|bytes)!\s*[({\[]\s*(?:r#*)?"([^"]+)"/g)) inputs.add(posix.join(posix.dirname(file), path!));
    for (const { path } of rustPathSites(file, source, file.split('/').slice(0, 2).join('/'))) inputs.add(path);
    for (const [, path] of source.matchAll(/"([^"\n]+\/[^"\n]+)"/g)) inputs.add(path!);
  }
  const external = [...inputs].filter(path => files.has(path) && !path.startsWith('crates/'));
  expect(external).toEqual(expect.arrayContaining(['docs/garcon_script.pyi', 'THIRD_PARTY_NOTICES.txt', 'contract/base-path.ts']));
  expect(external.filter(path => !checksFor(path).includes('rust_tests'))).toEqual([]);
});

test('everything that the entry points of a lane load selects that lane', () => {
  const suites = (...names: string[]) => tracked.filter(path =>
    path.endsWith('.test.ts') && names.some(name => path.startsWith(`integration-tests/tests/${name}/`)));
  const workflow = (name: string, jobs = /^/) => read(`.github/workflows/${name}.yml`).split(/(?=^  [\w-]+:$)/m).filter(job => jobs.test(job))
    .flatMap(job => job.match(/(?:scripts|crates|parity|integration-tests|tests)\/[\w./-]+\.(?:ts|js|sh)\b/g) ?? [])
    .map(path => path.replace(/^tests\//, 'integration-tests/tests/')).filter(path => files.has(path));
  const entries: Record<CheckId, string[]> = {
    web: [...workflow('web-tests'), ...tracked.filter(path => path.startsWith('web/') && path.endsWith('.test.ts'))],
    lightpanda: [...suites('e2e'), ...workflow('integration-tests', /^  lightpanda-/)],
    chromium: [...suites('chromium'), ...workflow('integration-tests', /^  chromium-/), 'scripts/run-test-files.js'],
    webkit: [...suites('webkit'), ...workflow('integration-tests', /^  webkit-/), 'scripts/run-test-files.js'],
    acceptance: [...suites('acceptance'), ...workflow('integration-tests', /^  acceptance/), 'scripts/acceptance-run.ts'],
    server_matrix: [...suites('server', 'sacs'), ...workflow('integration-tests', /^  server-/), 'integration-tests/run-server-tests.ts'],
    search_scale: [...suites('search-gate'), ...workflow('integration-tests', /^  transcript-search-/)],
    live_providers: [...suites('live'), ...workflow('integration-tests', /^  [\w-]+-live:/)],
    rust_tests: workflow('rust-parity'), rust_lint: workflow('rust-lint'),
    linux_dist: [...workflow('rust-dist'), ...workflow('build-exe', /^  build-exe:/)],
    darwin_dist: workflow('build-exe', /^  darwin:/),
    macos_smoke: workflow('rust-macos'), windows_smoke: [...workflow('rust-windows'), ...suites('windows')],
  };
  const unused = ['darwin_dist: contract/json.ts', 'darwin_dist: contract/runtime-shell.ts'];
  const missing: string[] = [];
  for (const check of CHECK_IDS) {
    const reached = new Set(entries[check]);
    for (const file of reached) {
      if (unused.includes(`${check}: ${file}`)) continue;
      if (!checksFor(file).includes(check)) missing.push(`${check}: ${file}`);
      if (!/\.(?:[jt]s|svelte|sh)$/.test(file)) continue;
      for (const [, ref] of read(file).matchAll(/['"`]([\w$./-]+\/[\w$./-]+)['"`]/g)) {
        const path = ref!.startsWith('.') ? posix.join(posix.dirname(file), ref!)
          : ref!.replace(/^\$lib\//, 'web/src/lib/').replace(/^\$app\//, 'web/src/test/app/')
            .replace(/^\$shared\//, 'contract/').replace(/^\/?src\//, 'web/src/');
        for (const candidate of [path, path.replace(/\.js$/, '.ts'), path + '.ts', path + '/index.ts']) {
          if (files.has(candidate)) reached.add(candidate);
        }
      }
    }
  }
  expect(missing).toEqual([]);
}, 30_000);

function repository(run: (cwd: string, git: (...args: string[]) => string, write: (path: string, content?: string) => void) => void) {
  const cwd = mkdtempSync(join(tmpdir(), 'ci-plan-'));
  const git = (...args: string[]) => execFileSync('git', args, { cwd, encoding: 'utf8' }).trim();
  const write = (path: string, content = 'fixture') => {
    mkdirSync(dirname(join(cwd, path)), { recursive: true });
    writeFileSync(join(cwd, path), content);
  };
  try {
    git('init', '-q', '-b', 'main');
    git('config', 'user.name', 'Fixture');
    git('config', 'user.email', 'fixture@example.invalid');
    write('web/old.ts');
    write('crates/a/src/shared.rs', '#[cfg(target_os = "macos")]');
    git('add', '.');
    git('commit', '-qm', 'base');
    git('update-ref', 'refs/remotes/origin/main', 'HEAD');
    run(cwd, git, write);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}

test('a local plan covers committed, staged, unstaged and untracked files', () => repository((cwd, git, write) => {
  write('docs/committed.md');
  git('add', '.');
  git('commit', '-qm', 'committed');
  write('docs/staged.md');
  git('add', '.');
  write('web/old.ts', 'unstaged');
  write('crates/a/src/untracked.rs', '#[cfg(target_vendor = "apple")]');
  write('crates/a/src/shared.rs', 'marker removed');
  expect(changedFiles(cwd, 'origin/main')).toEqual([
    { path: 'crates/a/src/shared.rs', classes: ['rust', 'macos'] },
    { path: 'crates/a/src/untracked.rs', classes: ['rust', 'macos'] },
    { path: 'docs/committed.md', classes: ['no-check'] },
    { path: 'docs/staged.md', classes: ['no-check'] },
    { path: 'web/old.ts', classes: ['web'] },
  ]);
  git('add', '.');
  git('commit', '-qm', 'rest');
  expect(changedFiles(cwd, 'HEAD^', 'HEAD')).toContainEqual({ path: 'crates/a/src/untracked.rs', classes: ['rust', 'macos'] });
  const blob = git('rev-parse', 'HEAD:crates/a/src/untracked.rs');
  rmSync(join(cwd, '.git/objects', blob.slice(0, 2), blob.slice(2)));
  expect(() => changedFiles(cwd, 'HEAD^', 'HEAD')).toThrow(blob);
}));

test('a pull request plans the merge delta, and a plan without both parents fails', () => repository((cwd, git, write) => {
  const plan = (env: Record<string, string> = {}) => {
    writeFileSync(join(cwd, '.git/output'), '');
    const result = spawnSync('bun', [join(root, 'scripts/ci-plan.ts'), '--github'], {
      cwd, encoding: 'utf8',
      env: {
        ...process.env, GITHUB_EVENT_NAME: 'pull_request', GITHUB_SHA: git('rev-parse', 'HEAD'), CI_PLAN_FULL: 'false',
        GITHUB_OUTPUT: join(cwd, '.git/output'), GITHUB_STEP_SUMMARY: join(cwd, '.git/summary'), ...env,
      },
    });
    const output = readFileSync(join(cwd, '.git/output'), 'utf8');
    return { status: result.status, output };
  };
  git('switch', '-qc', 'topic');
  git('mv', 'web/old.ts', 'notes.md');
  git('commit', '-qm', 'topic');
  git('switch', '-q', 'main');
  write('Cargo.toml');
  git('add', '.');
  git('commit', '-qm', 'upstream');
  expect(plan()).toMatchObject({ status: 1, output: '' });
  git('merge', '-q', '--no-ff', 'topic', '-m', 'merge');
  expect(plan()).toEqual({
    status: 0,
    output: expect.stringMatching(/^skip=,server_matrix,live_providers,rust_tests,rust_lint,linux_dist,darwin_dist,macos_smoke,windows_smoke,\nscenarios={"scenarios":\[{"id":"chat-send","reason":"`web\/old\.ts`"}/),
  });
  expect(plan({ GITHUB_SHA: git('rev-parse', 'HEAD^2') })).toMatchObject({ status: 1, output: '' });
  expect(plan({ CI_PLAN_FULL: 'true' }).output).toStartWith('skip=,,\n');
  expect(plan({ GITHUB_EVENT_NAME: 'push' }).output).toStartWith('skip=,,\n');
}));

test('fast commands cover the touched areas and nearby tests', () => repository((cwd, _, write) => {
  const commands = (...paths: string[]) => {
    for (const path of paths) write(path);
    return fastCommands(cwd, paths);
  };
  write('web/src/lib/__tests__/with spaces.logic.test.ts');
  expect(commands('web/src/lib/with spaces.ts').commands).toEqual([
    'bun run --cwd web check',
    'bun run --cwd web eslint --no-warn-ignored --max-warnings=0 "./src/lib/with spaces.ts"',
    'bun run --cwd web test "./src/lib/__tests__/with spaces.logic.test.ts"',
  ]);
  expect(commands('scripts/a.test.ts', 'docs/website/a.ts', 'Cargo.lock').commands).toEqual([
    'bun run typecheck:server', 'bun run --cwd docs/website check', 'cargo fmt --all --check', 'cargo check --locked --workspace',
    'bun test ./scripts/a.test.ts',
  ]);
  expect(commands('integration-tests/tests/chromium/a.test.ts', 'integration-tests/tests/live/a.test.ts').commands).toEqual([
    'bun run --cwd integration-tests typecheck', 'bun scripts/prepare-integration-binaries.js', 'bun run build',
    'bun test --cwd integration-tests --max-concurrency=1 --timeout=120000 ./tests/chromium/a.test.ts',
  ]);
  const many = (path: string) => Array.from({ length: 7 }, (_, index) => path.replace('*', String(index)));
  write('integration-tests/tests/server/cli.test.ts', "import '../../support/ipc-cli-probe.js';");
  const withProbe = (env: Record<string, string>) => fastCommands(cwd, ['integration-tests/tests/server/cli.test.ts'], env).commands.slice(2);
  const suite = 'bun test --cwd integration-tests --max-concurrency=1 --timeout=120000 ./tests/server/cli.test.ts';
  for (const [env, target] of [[{}, join(cwd, 'target')], [{ CARGO_TARGET_DIR: '/cargo' }, '/cargo']] as [Record<string, string>, string][]) {
    expect(withProbe(env)).toEqual([
      'cargo build --locked --release -p garcon-cli --example ipc-restart-probe',
      `GARCON_TEST_RUST_CLI_PROBE=${Bun.$.escape(target + '/release/examples/ipc-restart-probe')} ${suite}`,
    ]);
  }
  expect(withProbe({ GARCON_TEST_RUST_CLI_PROBE: '/probe' })).toEqual([suite]);
  for (const name of ['a', 'b', 'c']) write(`crates/${name}/Cargo.toml`);
  const limited = commands(...many('scripts/*.test.ts'), ...many('integration-tests/tests/sacs/*.test.ts'), ...['a', 'b', 'c'].map(name => `crates/${name}/src/lib.rs`));
  expect(limited.commands.join().match(/scripts\/\d\.test\.ts/g)).toHaveLength(7);
  expect(limited.commands).toContain('cargo test --locked -p b');
  expect(limited.omitted).toEqual(['c', 'integration-tests/tests/sacs/6.test.ts']);
  expect(fastCommands(cwd, ['crates/c/src/deleted.rs', 'crates/gone/Cargo.toml']).commands.at(-1)).toBe('cargo test --locked -p c');
}));

test('the fast command covers committed work and stops at the first failure', () => repository((cwd, git, write) => {
  write('package.json', JSON.stringify({ scripts: { 'typecheck:server': 'exit 23' } }));
  write('scripts/a.test.ts');
  git('add', '.');
  git('commit', '-qm', 'topic');
  const result = spawnSync('bun', [join(root, 'scripts/ci-plan.ts'), '--fast'], { cwd, encoding: 'utf8' });
  expect(result.status).toBe(23);
  expect(result.stdout).not.toContain('$ bun test');
}));

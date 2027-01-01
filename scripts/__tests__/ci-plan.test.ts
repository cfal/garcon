import { expect, test } from 'bun:test';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, posix } from 'node:path';
import { pathToFileURL } from 'node:url';
import { baselineScenarioId, selectScenarios } from '../../integration-tests/acceptance/catalog.ts';
import { acceptancePlan, affectedCommands, buildPlan, classifyPath, fastCommands, githubOutput, type CiPlan } from '../ci-plan.ts';
import { CHECK_IDS, CLASSES, type ChangeClass, type CheckId } from '../ci-policy.ts';
import { rustPathSites } from '../repository-layout-checks.ts';

const root = join(import.meta.dir, '../..');
const tracked = execFileSync('git', ['ls-files', '-z'], { cwd: root, encoding: 'utf8', maxBuffer: 16 << 20 })
  .split('\0').filter(Boolean);

function plan(...paths: string[]) {
  return buildPlan(paths.map(path => ({ path, classes: classifyPath(path) })), { base: 'base', head: 'head' });
}

function selected(result: CiPlan) {
  return CHECK_IDS.filter(id => result.checks[id].run);
}

test('every tracked path has a policy', () => {
  expect(tracked.filter(path => classifyPath(path).includes('unknown'))).toEqual([]);
});

function includedFiles(source: string) {
  return Array.from(source.matchAll(/include_(?:str|bytes)!\s*[({\[]\s*(?:r#*)?"([^"]+)"/g), match => match[1]);
}

test('Rust input scanning includes raw strings and alternate delimiters', () => {
  expect(includedFiles('include_str!{r#"../a"#} include_str![r"b"]')).toEqual(['../a', 'b']);
});

test('external Rust inputs and recorded case source names select Rust tests', () => {
  const inputs = new Set<string>();
  const files = new Set(tracked);
  for (const file of tracked) {
    if (!file.startsWith('crates/') || !file.endsWith('.rs')) continue;
    const source = readFileSync(join(root, file), 'utf8');
    for (const input of includedFiles(source)) {
      const path = posix.join(posix.dirname(file), input);
      if (files.has(path)) inputs.add(path);
    }
    for (const site of rustPathSites(file, source, file.split('/').slice(0, 2).join('/'))) {
      if (files.has(site.path)) inputs.add(site.path);
    }
    for (const [, path] of source.matchAll(/"([^"\n]+\/[^"\n]+)"/g)) {
      if (files.has(path)) inputs.add(path);
    }
  }
  for (const path of ['docs/garcon_script.pyi', 'THIRD_PARTY_NOTICES.txt', 'native/src-tauri/Cargo.toml',
    'contract/base-path.ts', 'integration-tests/tests/server/shell-agent.test.ts']) {
    expect(inputs.has(path)).toBe(true);
  }
  expect([...inputs].filter(path => !path.startsWith('crates/') && !plan(path).checks.rust_tests.run)).toEqual([]);
});

test('platform workflows select their server suites', () => {
  for (const [workflow, check] of [['rust-dist', 'linux_dist'], ['rust-windows', 'windows_smoke'], ['rust-parity', 'rust_tests']] as const) {
    const yaml = readFileSync(join(root, '.github/workflows', `${workflow}.yml`), 'utf8');
    const paths = yaml.match(/tests\/server\/[\w-]+\.test\.ts/g) ?? [];
    expect(paths.length).toBeGreaterThan(0);
    for (const path of paths) expect(plan(`integration-tests/${path}`).checks[check].run).toBe(true);
  }
});

const all = [...CHECK_IDS];
const rust = all.filter(id => id !== 'darwin_dist');
const web: CheckId[] = ['web', 'lightpanda', 'chromium', 'webkit', 'acceptance', 'search_scale'];
const cases: [string, ChangeClass, CheckId[]][] = [
  ['LICENSE', 'packaging', all],
  ['native/package.json', 'packaging', all],
  ['crates/a/Cargo.toml', 'packaging', all],
  ['crates/garcon-cli/tests/support/mod.rs', 'rust', rust],
  ['crates/garcon-cli/tests/oracles/ipc-client.ts', 'distribution', ['web', 'rust_tests', 'rust_lint', 'linux_dist', 'macos_smoke', 'windows_smoke']],
  ['crates/garcon-http/tests/cases/json-boundary/cases.jsonl', 'server-input', ['server_matrix', 'rust_tests', 'rust_lint', 'macos_smoke', 'windows_smoke']],
  ['web/src/test/app/paths.ts', 'web', web],
  ['integration-tests/tests/server/workspace-writes-shutdown.test.ts', 'windows-suite', ['web', 'server_matrix', 'rust_tests', 'windows_smoke']],
  ['docs/notes.md', 'prose', []],
  ['docs/website/src/page.ts', 'site', []],
  ['native/icons/logo.png', 'native', []],
  ['integration-tests/tests/bombadil/test.ts', 'bombadil', ['web']],
  ['scripts/__tests__/unit.test.js', 'script-tests', ['web']],
  ['web/src/share.svelte', 'web', web],
  ['web/src/test/helper.ts', 'web-tests', ['web']],
  ['web/src/lib/__tests__/helper.ts', 'web-tests', ['web']],
  ['web/src/a.test.ts', 'web-tests', ['web']],
  ['knip.ts', 'web-tooling', ['web']],
  ['integration-tests/tests/e2e/a.test.ts', 'lightpanda-tests', ['web', 'lightpanda']],
  ['integration-tests/tests/chromium/a.test.ts', 'chromium-tests', ['web', 'chromium']],
  ['integration-tests/tests/webkit/a.test.ts', 'webkit-tests', ['web', 'webkit']],
  ['integration-tests/acceptance/catalog.ts', 'acceptance-harness', ['web', 'acceptance']],
  ['integration-tests/tests/search-gate/a.ts', 'search-suite', ['web', 'search_scale']],
  ['integration-tests/tests/live/a.ts', 'live-suite', ['web', 'live_providers']],
  ['integration-tests/tests/windows/a.ts', 'windows-suite', ['web', 'windows_smoke']],
  ['integration-tests/tests/server/a.ts', 'server-suite', ['web', 'server_matrix', 'rust_tests']],
  ['integration-tests/tests/server/executor-cli-ipc-restart.test.ts', 'server-suite', ['web', 'server_matrix', 'rust_tests', 'linux_dist', 'windows_smoke']],
  ['integration-tests/support/shared.ts', 'integration-harness', rust.filter(id => id !== 'rust_lint')],
  ['integration-tests/support/chromium-fixture.ts', 'browser-harness', ['web', 'lightpanda', 'chromium', 'webkit', 'acceptance']],
  ['scripts/install-fx-cli.ts', 'server-input', ['web', 'server_matrix', 'rust_tests']],
  ['.github/workflows/native-app.yml', 'own-workflow', []],
  ['Dockerfile', 'own-workflow', []],
  ['integration-tests/README.md', 'prose', []],
  ['docs/garcon_workflow.pyi', 'rust-input', ['rust_tests']],
  ['crates/a/tests/check.rs', 'rust-tests', ['web', 'rust_tests', 'rust_lint', 'macos_smoke', 'windows_smoke']],
  ['crates/garcon-agent-pi/src/lib.rs', 'rust', rust],
  ['crates/garcon-http/src/routes/new.rs', 'rust', rust],
  ['crates/a/src/macos.rs', 'macos', all],
  ['crates/a/src/macos/service.rs', 'macos', all],
  ['docs/garcon_script.pyi', 'rust', rust],
  ['THIRD_PARTY_NOTICES.txt', 'rust', rust],
  ['web/src/lib/theme/__tests__/editor-font-fixture.ts', 'chromium-input', ['web', 'chromium']],
  ['integration-tests/tests/acceptance/a.test.ts', 'acceptance-harness', ['web', 'acceptance']],
  ['integration-tests/support/bombadil-fixture.ts', 'bombadil', ['web']],
  ['contract/chat.ts', 'contract', rust],
  ['crates/a/build.rs', 'packaging', all],
  ['scripts/build-darwin.sh', 'packaging', all],
  ['scripts/ci-policy.ts', 'ci', all],
  ['scripts/new.ts', 'script', all],
  ['scripts/suite-durations.json', 'server-input', ['lightpanda', 'chromium', 'webkit', 'acceptance', 'server_matrix']],
  ['scripts/acceptance-run.ts', 'acceptance-harness', ['web', 'acceptance']],
  ['scripts/ci-report.ts', 'script-tests', ['web']],
  ['unexpected/file', 'unknown', all],
  ['native/scripts/distribution.js', 'distribution', ['web', 'linux_dist']],
  ['native/src/launcher.js', 'chromium-input', ['web', 'chromium']],
  ['crates/garcon-runtime/tests/fixtures/fake-gh.js', 'gh-fixture', ['web', 'lightpanda', 'chromium', 'acceptance', 'server_matrix', 'rust_tests', 'rust_lint', 'linux_dist', 'macos_smoke', 'windows_smoke']],
  ['web/src/lib/workflows/simulation/workflow-presets.ts', 'server-input', [...web.slice(0, 5), 'server_matrix', 'search_scale']],
  ['native/tests/a.js', 'knip', ['web']],
];

const integrationJobs: CheckId[] = ['lightpanda', 'chromium', 'webkit', 'acceptance', 'server_matrix', 'search_scale', 'live_providers'];

for (const [path, name, checks] of cases) {
  test(`${path} selects ${name} checks`, () => {
    expect(classifyPath(path)).toContain(name);
    expect(selected(plan(path))).toEqual(checks);
    const { scenarios, ...decisions } = Object.fromEntries(githubOutput(plan(path)).trimEnd().split('\n').map(line => line.split('=')));
    expect(decisions).toEqual({
      ...Object.fromEntries(all.map(id => [id, String(checks.includes(id))])),
      integration: String(integrationJobs.some(id => checks.includes(id))),
    });
    expect(scenarios !== '').toBe(checks.includes('acceptance'));
  });
}

test('workflows that plan or run planned checks select everything and the others nothing', () => {
  const sources = new Map(tracked.filter(path => path.startsWith('.github/workflows/'))
    .map(path => [path, readFileSync(join(root, path), 'utf8')]));
  const planned = [...sources].filter(([, source]) => source.includes('uses: ./.github/actions/ci-plan')).map(([path]) => path);
  expect(planned.length).toBeGreaterThan(0);
  for (const path of [...planned, '.github/workflows/rust-dist.yml']) expect(selected(plan(path)), path).toEqual(all);
  expect([...sources.keys()].filter(path => !planned.includes(path) && plan(path).scope === 'full')).toEqual(['.github/workflows/rust-dist.yml']);
});

test('mixed changes union requirements and CI changes force full scope', () => {
  expect(new Set<string>(cases.map(([, name]) => name))).toEqual(new Set(Object.keys(CLASSES)));
  expect(selected(plan('docs/a.md', 'web/src/x.ts', 'docs/garcon_workflow.pyi'))).toEqual([...web, 'rust_tests']);
  for (const path of ['scripts/ci-plan.ts', 'scripts/ci-policy.ts', '.github/actions/a/action.yml']) {
    expect(plan(path).scope).toBe('full');
  }
  expect(githubOutput(plan('integration-tests/tests/search-gate/a.ts'))).toContain('integration=true\n');
  expect(githubOutput(plan('docs/a.md'))).toContain('integration=false\nscenarios=\n');
});

function repository(run: (cwd: string) => void) {
  const cwd = mkdtempSync(join(tmpdir(), 'ci-plan-'));
  try {
    git(cwd, 'init', '-q', '-b', 'main');
    git(cwd, 'config', 'user.name', 'Fixture');
    git(cwd, 'config', 'user.email', 'fixture@example.invalid');
    write(cwd, 'web/old.ts');
    write(cwd, 'docs/a.md');
    write(cwd, 'crates/a/src/shared.rs', '#[cfg(target_os = "macos")]');
    git(cwd, 'add', '.');
    git(cwd, 'commit', '-qm', 'base');
    git(cwd, 'update-ref', 'refs/remotes/origin/main', 'HEAD');
    run(cwd);
  } finally {
    rmSync(cwd, { recursive: true, force: true });
  }
}

function git(cwd: string, ...args: string[]) {
  return execFileSync('git', args, { cwd, encoding: 'utf8' }).trim();
}

function write(cwd: string, path: string, content = 'fixture') {
  mkdirSync(dirname(join(cwd, path)), { recursive: true });
  writeFileSync(join(cwd, path), content);
}

function cli(cwd: string, args: string[], env: Record<string, string> = {}) {
  return spawnSync(process.execPath, [join(root, 'scripts/ci-plan.ts'), ...args], {
    cwd, encoding: 'utf8', env: {
      ...process.env, CI_PLAN_FULL: 'false', GITHUB_SHA: '', GITHUB_EVENT_NAME: 'pull_request',
      GITHUB_OUTPUT: join(cwd, 'output'), GITHUB_STEP_SUMMARY: join(cwd, 'summary'), ...env,
    },
  });
}

function json(cwd: string, ...args: string[]): CiPlan {
  const result = cli(cwd, ['--json', ...args]);
  expect(result.stderr).toBe('');
  expect(result.status).toBe(0);
  return JSON.parse(result.stdout);
}

test('local changes include staged, unstaged and untracked files and exclude ignored paths', () => repository(cwd => {
  write(cwd, 'docs/a.md', 'staged');
  git(cwd, 'add', 'docs');
  write(cwd, 'docs/a.md');
  write(cwd, 'web/old.ts', 'unstaged');
  write(cwd, 'crates/a/src/new.rs', '#[cfg(target_vendor = "apple")]');
  write(cwd, '.git/info/exclude', 'ignored\n');
  write(cwd, 'ignored');
  const result = json(cwd);
  expect(result.files.map(file => file.path)).toEqual(['crates/a/src/new.rs', 'docs/a.md', 'web/old.ts']);
  expect(result.files[0].classes).toContain('macos');
  expect(json(cwd, '--full').scope).toBe('full');
}));

test('a staged addition with no unstaged diff is planned', () => repository(cwd => {
  write(cwd, 'web/staged.ts');
  git(cwd, 'add', 'web/staged.ts');
  expect(json(cwd).files.map(file => file.path)).toEqual(['web/staged.ts']);
}));

test('an unstaged reversal to the merge base keeps the committed change', () => repository(cwd => {
  write(cwd, 'web/old.ts', 'committed');
  git(cwd, 'commit', '-qam', 'edit');
  write(cwd, 'web/old.ts');
  expect(json(cwd).files.map(file => file.path)).toEqual(['web/old.ts']);
}));

test('a staged reversal preserves a platform marker found only in HEAD', () => repository(cwd => {
  const path = 'crates/a/src/new.rs';
  write(cwd, path, '#[cfg(target_os="macos")]');
  git(cwd, 'add', path);
  git(cwd, 'commit', '-qm', 'platform');
  write(cwd, path);
  git(cwd, 'add', path);
  const result = json(cwd);
  expect(result.files[0].classes).toContain('macos');
  expect(result.checks.darwin_dist.run).toBe(true);
}));

test('working tree sees removed platform markers and rejects incomplete ranges', () => repository(cwd => {
  write(cwd, 'crates/a/src/shared.rs');
  expect(json(cwd).files[0].classes).toContain('macos');
  expect(cli(cwd, ['--base', 'HEAD']).status).not.toBe(0);
  expect(cli(cwd, ['--head', 'HEAD']).status).not.toBe(0);
}));

test('range includes both sides of a rename and deleted macOS code', () => repository(cwd => {
  git(cwd, 'mv', 'web/old.ts', 'docs/new.md');
  git(cwd, 'rm', '-q', 'crates/a/src/shared.rs');
  git(cwd, 'commit', '-qm', 'change');
  const result = json(cwd, '--base', 'HEAD^', '--head', 'HEAD');
  expect(result.files.map(file => file.path)).toEqual(['crates/a/src/shared.rs', 'docs/new.md', 'web/old.ts']);
  expect(result.files[0].classes).toContain('macos');
  expect(selected(result)).toEqual(all);
}));

test('GitHub plans only the merge delta, including large diffs and new platform code', () => repository(cwd => {
  git(cwd, 'switch', '-qc', 'topic');
  for (let i = 0; i < 350; i++) write(cwd, `docs/${i}.md`);
  write(cwd, 'web/new.ts');
  git(cwd, 'add', '.');
  git(cwd, 'commit', '-qm', 'topic');
  git(cwd, 'switch', '-q', 'main');
  write(cwd, 'Cargo.toml');
  git(cwd, 'add', '.');
  git(cwd, 'commit', '-qm', 'upstream');
  git(cwd, 'merge', '-q', '--no-ff', 'topic', '-m', 'merge');
  const sha = git(cwd, 'rev-parse', 'HEAD');
  for (const depth of ['1', '2']) {
    const clone = join(cwd, depth);
    git(cwd, 'clone', '-q', '--depth', depth, pathToFileURL(cwd).href, clone);
    write(clone, 'output', '');
    const GITHUB_SHA = depth === '1' ? sha : git(cwd, 'rev-parse', 'HEAD^1');
    expect(cli(clone, ['--github'], { GITHUB_SHA }).status).not.toBe(0);
    expect(readFileSync(join(clone, 'output'), 'utf8')).toBe('');
    if (depth === '1') continue;
    expect(cli(clone, ['--github'], { GITHUB_SHA: sha }).status).toBe(0);
    expect(readFileSync(join(clone, 'output'), 'utf8')).toBe(githubOutput(plan('web/new.ts')));
    expect(readFileSync(join(clone, 'summary'), 'utf8')).toContain('Changed paths: 351');
  }
  write(cwd, 'crates/a/src/new.rs', '#[cfg(target_os="macos")]');
  git(cwd, 'add', 'crates');
  git(cwd, 'commit', '-qm', 'platform');
  expect(json(cwd, '--base', 'HEAD^', '--head', 'HEAD').files[0].classes).toContain('macos');
}));

test('GitHub rejects an ordinary PR head even when its SHA matches', () => repository(cwd => {
  git(cwd, 'commit', '--allow-empty', '-qm', 'ordinary');
  write(cwd, 'output', '');
  write(cwd, 'summary', '');
  for (const CI_PLAN_FULL of ['false', 'true']) {
    const result = cli(cwd, ['--github'], { GITHUB_SHA: git(cwd, 'rev-parse', 'HEAD'), CI_PLAN_FULL });
    expect(result.status).not.toBe(0);
    expect(result.stderr).toContain('HEAD^2');
  }
  expect(readFileSync(join(cwd, 'output'), 'utf8')).toBe('');
  expect(readFileSync(join(cwd, 'summary'), 'utf8')).toBe('');
}));

test('missing history and wrong SHA publish nothing, non-PR and override select everything', () => repository(cwd => {
  write(cwd, 'output', '');
  expect(cli(cwd, ['--github']).status).not.toBe(0);
  expect(cli(cwd, ['--github'], { GITHUB_SHA: 'wrong' }).status).not.toBe(0);
  expect(readFileSync(join(cwd, 'output'), 'utf8')).toBe('');
  expect(cli(cwd, ['--github'], { GITHUB_EVENT_NAME: 'push' }).status).toBe(0);
  git(cwd, 'switch', '-qc', 'topic');
  git(cwd, 'commit', '--allow-empty', '-qm', 'empty');
  git(cwd, 'switch', '-q', 'main');
  git(cwd, 'merge', '-q', '--no-ff', 'topic', '-m', 'merge');
  expect(cli(cwd, ['--github'], { CI_PLAN_FULL: 'true' }).status).toBe(0);
  expect(readFileSync(join(cwd, 'output'), 'utf8')).toBe(githubOutput(plan('package.json')).repeat(2));
  expect(readFileSync(join(cwd, 'summary'), 'utf8')).toContain('CI also runs two-account IPC, case ledger and storage fence accounting, and long renders.');
}));

test('local changes start at the common ancestor of diverging branches', () => repository(cwd => {
  const base = git(cwd, 'rev-parse', 'HEAD');
  git(cwd, 'switch', '-qc', 'upstream');
  write(cwd, 'Cargo.toml');
  git(cwd, 'add', '.');
  git(cwd, 'commit', '-qm', 'upstream');
  git(cwd, 'update-ref', 'refs/remotes/origin/main', 'HEAD');
  git(cwd, 'switch', '-q', 'main');
  write(cwd, 'docs/a.md', 'local');
  git(cwd, 'commit', '-qam', 'local');
  const result = json(cwd);
  expect(result.base).toBe(base);
  expect(result.files.map(file => file.path)).toEqual(['docs/a.md']);
}));

test('color settings cannot hide platform markers in later grep batches', () => repository(cwd => {
  git(cwd, 'config', 'color.ui', 'always');
  for (let i = 0; i < 130; i++) write(cwd, `crates/a/src/a${i}.rs`);
  write(cwd, 'crates/a/src/z.rs', '#[cfg(target_os="macos")]');
  git(cwd, 'add', '.');
  git(cwd, 'commit', '-qm', 'batch');
  expect(json(cwd).files.at(-1)).toEqual({ path: 'crates/a/src/z.rs', classes: expect.arrayContaining(['macos']) });
}));

test('grep errors fail the plan', () => repository(cwd => {
  write(cwd, 'crates/a/src/shared.rs');
  const result = cli(cwd, ['--json'], {
    GIT_CONFIG_COUNT: '1', GIT_CONFIG_KEY_0: 'grep.threads', GIT_CONFIG_VALUE_0: 'invalid',
  });
  expect(result.status).not.toBe(0);
  expect(result.stderr).toContain('git grep failed');
}));

test.skipIf(process.platform === 'win32')('invalid UTF-8 paths fail the plan', () => repository(cwd => {
  execFileSync('sh', ['-c', String.raw`touch "crates/a/src/$(printf '\377').rs"`], { cwd });
  const result = cli(cwd, ['--json']);
  expect(result.status).not.toBe(0);
  expect(result.stdout).toBe('');
}));

test('ignored submodule bumps still select checks', () => repository(cwd => {
  write(cwd, '.gitmodules', '[submodule "vendor"]\npath = vendor\nurl = ./vendor\nignore = all\n');
  git(cwd, 'add', '.gitmodules');
  for (const message of ['add', 'bump']) {
    git(cwd, 'update-index', '--add', '--cacheinfo', '160000', git(cwd, 'rev-parse', 'HEAD'), 'vendor');
    git(cwd, 'commit', '-qm', message);
  }
  expect(json(cwd, '--base', 'HEAD^', '--head', 'HEAD').files.map(file => file.path)).toEqual(['vendor']);
}));

test('tracked dependencies of lane entry points select the consuming lane', () => {
  const files = new Set(tracked);
  const suites = (...names: string[]) => tracked.filter(path =>
    path.endsWith('.test.ts') && names.some(name => path.startsWith(`integration-tests/tests/${name}/`)));
  function workflow(name: string, jobs?: RegExp) {
    const source = readFileSync(join(root, '.github/workflows', name + '.yml'), 'utf8')
      .split(/(?=^  [\w-]+:$)/m).filter(section => !jobs || jobs.test(section)).join('\n');
    return (source.match(/(?:scripts|crates|parity|integration-tests|tests)\/[\w./-]+\.(?:ts|js|sh)\b/g) ?? [])
      .map(path => path.replace(/^tests\//, 'integration-tests/tests/')).filter(path => files.has(path));
  }
  const entries: Record<CheckId, string[]> = {
    web: [...workflow('web-tests'), ...tracked.filter(path => path.startsWith('web/') && path.endsWith('.test.ts'))],
    lightpanda: [...suites('e2e'), ...workflow('integration-tests', /^  lightpanda-/)],
    chromium: [...suites('chromium'), ...workflow('integration-tests', /^  chromium-/), 'scripts/run-test-files.js'],
    webkit: [...suites('webkit'), ...workflow('integration-tests', /^  webkit-/), 'scripts/run-test-files.js'],
    acceptance: [...suites('acceptance'), ...workflow('integration-tests', /^  acceptance/)],
    server_matrix: [...suites('server', 'sacs'), ...workflow('integration-tests', /^  server-/), 'integration-tests/run-server-tests.ts'],
    search_scale: [...suites('search-gate'), ...workflow('integration-tests', /^  transcript-search-/)],
    live_providers: [...suites('live'), ...workflow('integration-tests', /^  [\w-]+-live:/)],
    rust_tests: workflow('rust-parity'), rust_lint: workflow('rust-lint'),
    linux_dist: [...workflow('rust-dist'), ...workflow('build-exe', /^  build-exe:/)],
    darwin_dist: workflow('build-exe', /^  darwin:/),
    macos_smoke: workflow('rust-macos'), windows_smoke: [...workflow('rust-windows'), ...suites('windows')],
  };
  const exceptions = new Map([
    ['chromium: integration-tests/acceptance/clip.ts', 'loaded only when recording acceptance journeys'],
    ['webkit: integration-tests/acceptance/clip.ts', 'loaded only when recording acceptance journeys'],
    ['web: README.md', 'sample filename in web tests'],
    ['web: Dockerfile', 'sample filename in web tests'],
    ['server_matrix: CLAUDE.md', 'workspace fixture in server tests'],
    ['darwin_dist: THIRD_PARTY_NOTICES.txt', 'the packaged worker probe uses runCargo, not bundle notices'],
    ['darwin_dist: contract/json.ts', 'the probe imports repoRoot without building the web cache'],
    ['darwin_dist: contract/runtime-shell.ts', 'the probe imports repoRoot without building the web cache'],
  ]);
  const missing: string[] = [];
  for (const check of CHECK_IDS) {
    const reached = new Set(entries[check]);
    for (const file of reached) {
      if (exceptions.has(`${check}: ${file}`)) continue;
      if (!plan(file).checks[check].run) missing.push(`${check}: ${file}`);
      if (!/\.(?:[jt]s|svelte|sh)$/.test(file)) continue;
      const source = readFileSync(join(root, file), 'utf8');
      for (const [, ref] of source.matchAll(/['"`]([\w$./-]+)['"`]/g)) {
        if (!ref.includes('/') && !files.has(ref)) continue;
        const path = ref.startsWith('.') ? posix.join(posix.dirname(file), ref)
          : ref.replace(/^\$lib\//, 'web/src/lib/').replace(/^\$app\//, 'web/src/test/app/')
            .replace(/^\$shared\//, 'contract/').replace(/^\/?src\//, 'web/src/');
        for (const candidate of [path, path.replace(/\.js$/, '.ts'), path + '.ts', path + '/index.ts']) {
          if (files.has(candidate)) reached.add(candidate);
        }
      }
    }
  }
  expect(missing).toEqual([]);
}, 30_000);

test('acceptance uses the catalog only for eligible changes and explains exclusions', () => {
  const path = 'web/src/lib/api/chats.ts';
  const result = plan(path, 'web/src/lib/api/chats.test.ts', 'docs/guide.md');
  expect(result.acceptance).toEqual(selectScenarios([path]));
  expect(githubOutput(result)).toContain(`scenarios=${result.acceptance.scenarios.map(entry => entry.id).join(',')}\n`);
  expect(plan('docs/guide.md').acceptance.exclusion).toBeTruthy();
  expect(plan('web/src/test/a.ts').acceptance.scenarios).toEqual([]);
});

test('full plans without a product and harness changes select the baseline', () => {
  for (const result of [buildPlan([], { base: '', head: 'head', forced: 'push' }), plan('scripts/ci-plan.ts'),
    plan('integration-tests/acceptance/catalog.ts'), plan('integration-tests/tests/acceptance/test.ts')]) {
    expect(result.acceptance.scenarios[0].id).toBe(baselineScenarioId);
    expect(result.acceptance.exclusion).toBeUndefined();
  }
});

test('a changed journey selects its own scenario alongside the harness baseline', () => {
  const path = 'integration-tests/tests/acceptance/queue-edit.test.ts';
  const result = plan(path).acceptance;
  expect(result.scenarios.map(entry => entry.id)).toEqual([baselineScenarioId, 'queue-edit']);
  expect(result.scenarios[1].reasons).toEqual([path]);
});

test('harness baseline keeps its slot, catalog order, reasons and reported omissions', () => {
  const scenarios = Array.from({ length: 7 }, (_, i) => ({ id: `case-${i}`, reasons: ['web/src/a.ts'] }));
  const files = plan('web/src/a.ts', 'docs/readme.md', 'integration-tests/acceptance/catalog.ts').files;
  const result = acceptancePlan(files, false, paths => {
    expect([...paths]).toEqual(['web/src/a.ts', 'integration-tests/acceptance/catalog.ts']);
    return { scenarios: [...scenarios, { id: baselineScenarioId, reasons: ['product'] }], gaps: ['unmapped'] };
  });
  expect(result.scenarios[0].reasons).toContain('product');
  expect(result.scenarios.slice(1)).toEqual(scenarios.slice(0, 5));
  expect(result.gaps).toEqual(['unmapped', 'Scenario limit 6 omitted case-5, case-6.']);
  expect(() => acceptancePlan(files, false, () => ({
    scenarios: [{ id: 'bad\noutput', reasons: [] }], gaps: [],
  }))).toThrow('Invalid acceptance scenario ID');
});

test('affected commands cover selected checks, share the web build and leave hosted work to CI', () => {
  const result = plan('scripts/ci-policy.ts');
  const work = affectedCommands(result);
  const commands = work.steps.map(args => args.join(' '));
  for (const id of CHECK_IDS) {
    expect(result.checks[id].command.length).toBeGreaterThan(0);
    if (['live_providers', 'macos_smoke', 'windows_smoke', 'darwin_dist'].includes(id)) {
      expect(work.skipped.some(detail => detail.startsWith(id + ':'))).toBe(true);
    } else {
      const planned = commands.join(' && ').split(' && ');
      for (const command of result.checks[id].command.split(' && ')) expect(planned).toContain(command);
    }
  }
  expect(commands.filter(line => line === 'cargo build --locked --release -p garcon-cli --example ipc-restart-probe')).toHaveLength(1);
  expect(commands).toContain('cargo build --locked --profile ci-test --workspace --bins --example workspace-shutdown-process --example ipc-restart-probe');
  expect(commands[commands.findIndex(line => line.includes('--example workspace-shutdown-process')) + 1]).toBe(
    'GARCON_TEST_RUST_EXECUTOR_BINARY="$PWD/target/ci-test/garcon-executor" cargo test --locked --profile ci-test --test integration -- --include-ignored remote_client_interop');
  expect(commands).toContain('bun scripts/test-workspace-writes-shutdown.ts target/ci-test');
  expect(work.skipped.join(' ')).toContain('two-account IPC');
  expect(commands.filter(line => line === 'bun run build')).toHaveLength(1);
  expect(commands.filter(line => line.includes('integration-tests typecheck'))).toHaveLength(1);
  expect(commands.some(line => line.includes('test:live'))).toBe(false);
  expect(commands).toContain(`bun run acceptance --record --scenario ${baselineScenarioId}`);
  for (const backend of ['local', 'remote-controller-dials', 'remote-executor-dials']) {
    expect(commands).toContain(`GARCON_TEST_EXECUTION_BACKEND=${backend} bun test --max-concurrency=1 integration-tests/tests/server/opencode-scripted-permission-limit.test.ts`);
    expect(commands).toContain(`GARCON_TEST_RUST_CLI_PROBE="$PWD/target/release/examples/ipc-restart-probe" GARCON_TEST_EXECUTION_BACKEND=${backend} bun run test:integration:server`);
  }
});

test('prose keeps only the always-run checks and reports skipped work', () => {
  const result = plan('docs/notes.md');
  const affected = affectedCommands(result);
  expect(affected.skipped).toHaveLength(CHECK_IDS.length);
  expect(affected.steps.map(step => step.join(' '))).toEqual([
    'bun run typecheck:server', 'bun run --cwd integration-tests typecheck', 'bun run test:server',
    'bun scripts/protocol-review-gate.ts base head', 'bun scripts/translation-review-gate.ts base head',
  ]);
  expect(fastCommands(root, result).steps).toEqual([]);
});

test('fast commands find neighbours, deduplicate tests and keep paths as single arguments', () => repository(cwd => {
  const name = 'web/src/lib/with spaces';
  const testPath = 'web/src/lib/__tests__/with spaces.logic.test.ts';
  write(cwd, name + '.ts');
  write(cwd, testPath);
  write(cwd, 'integration-tests/tests/live/a.test.ts');
  const result = fastCommands(cwd, plan(name + '.ts', testPath, 'integration-tests/tests/live/a.test.ts', 'web/gone.ts'));
  expect(result.steps.slice(0, 2)).toEqual([
    ['bun', 'run', '--cwd', 'web', 'check'],
    ['bun', 'run', '--cwd', 'web', 'eslint', '--no-warn-ignored', '--max-warnings=0', './' + name.slice(4) + '.ts', './' + testPath.slice(4)],
  ]);
  expect(result.steps.flat()).not.toContain('prettier');
  expect(result.steps).toContainEqual(['bun', 'run', '--cwd', 'web', 'test', testPath.slice(4)]);
  expect(result.steps.flat()).not.toContain('./gone.ts');
  expect(result.steps.flat().join(' ')).not.toContain('live/');
  expect(fastCommands(cwd, plan(name + '.ts')).steps).toContainEqual(['bun', 'run', '--cwd', 'web', 'test', testPath.slice(4)]);
}));

test('fast commands check owning crates and report the limits', () => repository(cwd => {
  const paths = ['a', 'b', 'c'].map(name => `crates/garcon-${name}/Cargo.toml`);
  const tests = Array.from({ length: 7 }, (_, i) => `scripts/__tests__/${i}.test.ts`);
  for (const path of [...paths, ...tests]) write(cwd, path);
  const work = fastCommands(cwd, plan(...paths, ...tests));
  expect(work.steps.slice(0, 5).map(step => step.join(' '))).toEqual([
    'bun run typecheck:server',
    'cargo build --locked --profile dev -p garcon-monty-worker --example garcon-eval-test-host',
    'cargo fmt --check -p garcon-a',
    'cargo clippy --locked --all-targets -p garcon-a -- -D warnings',
    'cargo test --locked -p garcon-a',
  ]);
  expect(work.steps.flat()).not.toContain('garcon-c');
  expect(work.skipped.join(' ')).toContain('garcon-c');
  expect(work.skipped.join(' ')).toContain(tests[6]);
}));

test('fast CLI returns the first failure and skips remaining commands', () => repository(cwd => {
  write(cwd, 'package.json', JSON.stringify({ scripts: { 'typecheck:server': 'exit 23' } }));
  write(cwd, 'scripts/__tests__/later.test.ts');
  const failed = cli(cwd, ['--fast']);
  expect(failed.status).toBe(23);
  expect(failed.stdout).toContain('Skip after failure: bun test ./scripts/__tests__/later.test.ts');
  expect(cli(cwd, ['--fast', '--affected']).status).not.toBe(0);
}));

test('affected CLI runs the always-on steps for prose without dispatching product checks', () => repository(cwd => {
  write(cwd, 'package.json', JSON.stringify({ scripts: { 'typecheck:server': 'echo server-types', 'test:server': 'echo server-units' } }));
  write(cwd, 'integration-tests/package.json', JSON.stringify({ scripts: { typecheck: 'echo integration-types' } }));
  for (const gate of ['protocol', 'translation']) write(cwd, `scripts/${gate}-review-gate.ts`, `console.log('${gate}-checked')`);
  git(cwd, 'add', '.');
  git(cwd, 'commit', '-qm', 'fixture checks');
  git(cwd, 'update-ref', 'refs/remotes/origin/main', 'HEAD');
  write(cwd, 'docs/a.md', 'prose');
  const result = cli(cwd, ['--affected']);
  expect(result.status).toBe(0);
  for (const marker of ['server-types', 'integration-types', 'server-units', 'protocol-checked', 'translation-checked']) {
    expect(result.stdout).toContain(marker);
  }
  expect(result.stdout).toContain('Skip acceptance');
  expect(result.stdout).not.toContain('bun run build');
}));

test('fast commands select the checks for each changed area', () => repository(cwd => {
  const steps = (path: string) => fastCommands(cwd, plan(path)).steps.map(step => step.join(' '));
  expect(steps('docs/website/page.ts')).toEqual(['bun run --cwd docs/website check']);
  expect(steps('Cargo.lock')).toEqual(['cargo fmt --all --check', 'cargo check --locked --workspace']);
  expect(steps('contract/a.ts')).toEqual([
    'bun run --cwd web check', 'bun run typecheck:server', 'bun run --cwd integration-tests typecheck',
  ]);
  write(cwd, 'scripts/a.test.ts');
  expect(steps('scripts/a.test.ts')).toEqual(['bun run typecheck:server', 'bun test ./scripts/a.test.ts']);
  for (const lane of ['server', 'e2e', 'chromium']) {
    const path = `integration-tests/tests/${lane}/a.test.ts`;
    write(cwd, path);
    const test = `bun test --cwd integration-tests --max-concurrency=1 --timeout=120000 ./tests/${lane}/a.test.ts`;
    expect(steps(path)).toEqual([
      'bun run --cwd integration-tests typecheck', 'bun scripts/prepare-integration-binaries.js',
      ...lane === 'server' ? [] : ['bun run build'],
      ...lane === 'chromium' ? [test] : [
        'cargo build --locked --release -p garcon-cli --example ipc-restart-probe',
        `GARCON_TEST_RUST_CLI_PROBE="$PWD/target/release/examples/ipc-restart-probe" ${test}`,
      ],
    ]);
  }
}));

test.skipIf(process.platform === 'win32')('affected CLI passes each backend to its child process', () => repository(cwd => {
  for (const tool of ['bun', 'cargo']) {
    writeFileSync(join(cwd, '.git', tool), `#!/bin/sh
case "$1" in
  scripts/install-antigravity-cli.ts) echo "$PWD/.git/bun"; exit 0 ;;
  scripts/install-fx-cli.ts) echo "$PWD/.git/cargo"; exit "$INSTALL_STATUS" ;;
esac
case "$*" in
  *test:integration:server) test "$ANTIGRAVITY_BIN:$FX_BIN" = "$PWD/.git/bun:$PWD/.git/cargo" || exit 19 ;;
  *remote_client_interop) test "$GARCON_TEST_RUST_EXECUTOR_BINARY" = "$PWD/target/ci-test/garcon-executor" || exit 20 ;;
esac
printf "%s|%s|%s\\n" "$GARCON_TEST_EXECUTION_BACKEND" "$GARCON_TEST_RUST_CLI_PROBE" "$*" >> trace
`, { mode: 0o755 });
  }
  write(cwd, 'integration-tests/tests/server/a.test.ts');
  const env = {
    PATH: join(cwd, '.git') + ':' + process.env.PATH, GARCON_TEST_EXECUTION_BACKEND: '', GARCON_TEST_RUST_CLI_PROBE: '',
    ANTIGRAVITY_BIN: '', FX_BIN: '', GARCON_TEST_RUST_EXECUTOR_BINARY: '', INSTALL_STATUS: '0',
  };
  const result = cli(cwd, ['--affected'], env);
  expect(result.status, result.stderr).toBe(0);
  const trace = readFileSync(join(cwd, 'trace'), 'utf8').trim().split('\n');
  const lanes = ['local', 'remote-controller-dials', 'remote-executor-dials'];
  expect(trace.filter(line => line.endsWith('test:integration:server'))).toEqual(
    lanes.map(lane => `${lane}|${cwd}/target/release/examples/ipc-restart-probe|run test:integration:server`));
  expect(trace.filter(line => line.endsWith('opencode-scripted-permission-limit.test.ts')).map(line => line.split('|')[0])).toEqual(lanes);
  const printed = result.stdout.split('\n').filter(line => line.startsWith('$ ')).map(line => line.slice(2));
  write(cwd, 'trace', '');
  execFileSync('sh', ['-ec', printed.join('\n')], { cwd, env: { ...process.env, ...env } });
  expect(readFileSync(join(cwd, 'trace'), 'utf8').trim().split('\n')).toEqual(trace);
  write(cwd, 'trace', '');
  expect(cli(cwd, ['--affected'], { ...env, INSTALL_STATUS: '23' }).status).toBe(23);
  expect(readFileSync(join(cwd, 'trace'), 'utf8')).not.toContain('test:integration:server');
}));

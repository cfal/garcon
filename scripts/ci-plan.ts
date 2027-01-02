import { spawnSync } from 'node:child_process';
import { appendFileSync, existsSync, readFileSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { selectScenarios, type ScenarioSelection } from '../integration-tests/acceptance/catalog.ts';
import { CHECK_IDS, CLASSES, MACOS_MARKER, SHARED_BUILDS, type CheckId } from './ci-policy.ts';

export interface PlannedFile {
  path: string;
  classes: string[];
}

export interface CiPlan {
  files: readonly PlannedFile[];
  reasons: Record<CheckId, string[]>;
  acceptance: ScenarioSelection;
}

const compile = (globs: readonly string[] = []) => globs.map(glob => new Bun.Glob(glob));
const classes = Object.entries(CLASSES).map(([name, { owns, also, ...rest }]) => ({ name, ...rest, owns: compile(owns), also: compile(also) }));

export function classifyPath(path: string): string[] {
  const owner = classes.find(({ owns }) => owns.some(glob => glob.match(path)))?.name ?? 'everything';
  return classes.filter(({ name, also }) => name === owner || also.some(glob => glob.match(path))).map(({ name }) => name);
}

export function buildPlan(files: readonly PlannedFile[], forced?: string): CiPlan {
  const reasons = Object.fromEntries(CHECK_IDS.map(check => [check, forced ? [forced] : classes.flatMap(({ name, checks, reason }) => {
    const count = checks.includes(check) ? files.filter(file => file.classes.includes(name)).length : 0;
    return count ? [`${reason} (${count} file${count === 1 ? '' : 's'})`] : [];
  })])) as Record<CheckId, string[]>;
  const visible = files.filter(file => file.classes.some(name => CLASSES[name]!.checks.includes('acceptance')));
  return {
    files,
    reasons,
    acceptance: reasons.acceptance.length ? selectScenarios(visible.map(({ path }) => path)) : { scenarios: [], gaps: [] },
  };
}

function git(root: string, ...args: string[]): string {
  const { status, stdout, stderr } = spawnSync('git', args, { cwd: root, encoding: 'utf8', maxBuffer: 1 << 28 });
  const failed = args[0] === 'grep' ? stderr || (status !== 0 && status !== 1) : status !== 0;
  if (failed) throw new Error(`git ${args.join(' ')} failed (${status}): ${stderr}`);
  return stdout;
}

export function changedFiles(root: string, base: string, head?: string): PlannedFile[] {
  const paths = (...args: string[]) => git(root, ...args).split('\0').filter(Boolean);
  const diff = ['diff', '--name-only', '--no-renames', '--ignore-submodules=none', '-z', base];
  const changed = head ? paths(...diff, head, '--')
    : [...paths(...diff, '--'), ...paths('ls-files', '--others', '--exclude-standard', '-z')];
  const marked = (source: readonly string[], revision: readonly string[]) =>
    paths('grep', ...source, '--no-color', '-lzE', MACOS_MARKER, ...revision, '--', 'crates/*.rs')
      .map(path => path.slice(path.indexOf(':') + 1));
  const macos = new Set([...marked([], [base]), ...head ? marked([], [head]) : marked(['--untracked'], [])]);
  return [...new Set(changed)].sort().map(path => {
    const classes = classifyPath(path);
    return { path, classes: macos.has(path) && !classes.includes('macos') ? [...classes, 'macos'] : classes };
  });
}

export function githubOutput({ reasons, acceptance }: CiPlan): string {
  const consumers = [...CHECK_IDS.map(check => [check, [check]] as const), ...Object.entries(SHARED_BUILDS)];
  const skipped = consumers.filter(([, checks]) => checks.every(check => !reasons[check].length)).map(([name]) => name);
  return `skip=,${skipped.join(',')},\nscenarios=${JSON.stringify(acceptance)}\n`;
}

function summary({ files, reasons, acceptance }: CiPlan): string {
  return [
    `## CI plan for ${files.length} changed files`, '',
    '| Check | Decision | Reason |',
    '| --- | --- | --- |',
    ...CHECK_IDS.map(check => `| ${check} | ${reasons[check].length ? 'run' : 'skip'} | ${reasons[check].join('; ')} |`), '',
    ...acceptance.scenarios.map(({ id, reason }) => `- \`${id}\`: ${reason}`),
    ...acceptance.gaps.map(gap => `- ${gap}`), '',
  ].join('\n');
}

const testPath = /^(?:web\/src|scripts|contract|parity\/src|native|integration-tests\/tests\/(?:server|sacs|e2e|chromium|webkit|acceptance))\//;

function nearbyTests(root: string, paths: readonly string[]): string[] {
  const candidates = paths.flatMap(path => {
    if (/\.test\.[jt]s$/.test(path)) return [path];
    const stem = basename(path).replace(/(?:\.svelte)?\.[^.]+$/, '');
    return [dirname(path), dirname(path) + '/__tests__']
      .flatMap(directory => ['.test.ts', '.logic.test.ts', '.test.js'].map(ending => `${directory}/${stem}${ending}`));
  });
  return [...new Set(candidates)].filter(path => testPath.test(path) && existsSync(join(root, path)));
}

export function fastCommands(root: string, changed: readonly string[], env = process.env): { commands: string[]; omitted: string[] } {
  const commands: string[] = [];
  const omitted: string[] = [];
  const existing = changed.filter(path => existsSync(join(root, path)));
  const touches = (pattern: RegExp) => changed.some(path => pattern.test(path));
  const limit = (items: readonly string[], most: number) => {
    omitted.push(...items.slice(most));
    return items.slice(0, most);
  };
  const add = (command: string, paths: readonly string[], directory = '') => {
    const own = paths.filter(path => path.startsWith(directory));
    if (own.length) commands.push([command, ...own.map(path => Bun.$.escape('./' + path.slice(directory.length)))].join(' '));
  };
  if (touches(/^(?:web|contract)\//)) commands.push('bun run --cwd web check');
  add('bun run --cwd web eslint --no-warn-ignored --max-warnings=0', existing.filter(path => /\.(?:svelte|[jt]s)$/.test(path)), 'web/');
  if (touches(/^(?:(?:contract|scripts|parity)\/|package\.json$)/)) commands.push('bun run typecheck:server');
  if (touches(/^(?:contract|integration-tests)\//)) commands.push('bun run --cwd integration-tests typecheck');
  if (touches(/^docs\/website\//)) commands.push('bun run --cwd docs/website check');
  if (touches(/^(?:Cargo\.(?:toml|lock)|rust-toolchain\.toml)$/)) commands.push('cargo fmt --all --check', 'cargo check --locked --workspace');
  const crates = [...new Set(changed.flatMap(path => /^crates\/([\w-]+)\//.exec(path)?.[1] ?? []))]
    .filter(name => existsSync(join(root, 'crates', name, 'Cargo.toml')));
  if (crates.length) commands.push('cargo build --locked -p garcon-monty-worker --example garcon-eval-test-host');
  for (const name of limit(crates, 2)) {
    commands.push(`cargo fmt --check -p ${name}`, `cargo clippy --locked --all-targets -p ${name} -- -D warnings`, `cargo test --locked -p ${name}`);
  }
  const tests = nearbyTests(root, existing);
  const integration = limit(tests.filter(path => path.startsWith('integration-tests/')), 6);
  add('bun run --cwd web test', tests, 'web/');
  add('bun test', tests.filter(path => !/^(?:web|integration-tests)\//.test(path)));
  if (integration.length) commands.push('bun scripts/prepare-integration-binaries.js');
  if (integration.some(path => /\/tests\/(?:e2e|chromium|webkit|acceptance)\//.test(path))) commands.push('bun run build');
  const probe = resolve(root, env.CARGO_TARGET_DIR ?? 'target', 'release/examples/ipc-restart-probe');
  const buildProbe = !env.GARCON_TEST_RUST_CLI_PROBE && integration.some(path => readFileSync(join(root, path), 'utf8').includes('ipc-cli-probe'));
  if (buildProbe) commands.push('cargo build --locked --release -p garcon-cli --example ipc-restart-probe');
  add(`${buildProbe ? `GARCON_TEST_RUST_CLI_PROBE=${Bun.$.escape(probe)} ` : ''}bun test --cwd integration-tests --max-concurrency=1 --timeout=120000`, integration, 'integration-tests/');
  return { commands, omitted };
}

async function runFast(root: string, { files }: CiPlan): Promise<void> {
  const { commands, omitted } = fastCommands(root, files.map(({ path }) => path));
  for (const command of commands) {
    console.log(`$ ${command}`);
    const { exitCode } = await Bun.$`${{ raw: command }}`.cwd(root).nothrow();
    if (exitCode !== 0) process.exit(exitCode);
  }
  if (omitted.length) console.log(`Not run because of the limits: ${omitted.join(', ')}`);
}

function githubPlan(root: string): CiPlan {
  const { GITHUB_EVENT_NAME, GITHUB_SHA, CI_PLAN_FULL } = process.env;
  if (GITHUB_EVENT_NAME !== 'pull_request') return buildPlan([], `${GITHUB_EVENT_NAME} event`);
  git(root, 'rev-parse', '--verify', 'HEAD^2');
  if (git(root, 'rev-parse', 'HEAD').trim() !== GITHUB_SHA) throw new Error(`The checkout is not the tested commit ${GITHUB_SHA}`);
  return buildPlan(changedFiles(root, 'HEAD^1', 'HEAD'), CI_PLAN_FULL === 'true' ? 'full-ci label' : undefined);
}

if (import.meta.main) {
  const mode = process.argv[2];
  const root = git(process.cwd(), 'rev-parse', '--show-toplevel').trim();
  if (mode === '--github') {
    const plan = githubPlan(root);
    appendFileSync(process.env.GITHUB_STEP_SUMMARY!, summary(plan));
    appendFileSync(process.env.GITHUB_OUTPUT!, githubOutput(plan));
  } else {
    const plan = buildPlan(changedFiles(root, git(root, 'merge-base', 'origin/main', 'HEAD').trim()));
    console.log(summary(plan));
    if (mode === '--fast') await runFast(root, plan);
    else for (const { path, classes } of plan.files) console.log(`${path}: ${classes.join(', ')}`);
  }
}

import { spawnSync } from 'node:child_process';
import { appendFileSync, existsSync } from 'node:fs';
import { basename, dirname, join } from 'node:path';
import { selectScenarios, type ScenarioSelection } from '../integration-tests/acceptance/catalog.ts';
import {
  ADDING_RULES, CHECK_IDS, CLASSES, INTEGRATION_CHECKS, MACOS_MARKER, PATH_RULES, type ChangeClass, type CheckId,
} from './ci-policy.ts';

export interface PlannedFile {
  path: string;
  classes: ChangeClass[];
}

export interface CiPlan {
  files: readonly PlannedFile[];
  reasons: Record<CheckId, string[]>;
  acceptance: ScenarioSelection;
}

const [pathRules, addingRules] = [PATH_RULES, ADDING_RULES]
  .map(rules => rules.map(([glob, name]) => ({ glob: new Bun.Glob(glob), name })));
const classNames = Object.keys(CLASSES) as ChangeClass[];
const requires = (name: ChangeClass, check: CheckId) => (CLASSES[name].checks as readonly CheckId[]).includes(check);

export function classifyPath(path: string): ChangeClass[] {
  const base = pathRules!.find(({ glob }) => glob.match(path))?.name ?? 'unknown';
  return [...new Set([base, ...addingRules!.filter(({ glob }) => glob.match(path)).map(({ name }) => name)])];
}

export function buildPlan(files: readonly PlannedFile[], forced?: string): CiPlan {
  const reasons = Object.fromEntries(CHECK_IDS.map(check => [check, forced ? [forced] : classNames.flatMap(name => {
    const count = requires(name, check) ? files.filter(file => file.classes.includes(name)).length : 0;
    return count ? [`${CLASSES[name].reason} (${count} file${count === 1 ? '' : 's'})`] : [];
  })])) as Record<CheckId, string[]>;
  const visible = files.filter(({ classes }) => classes.some(name => requires(name, 'acceptance')));
  return {
    files,
    reasons,
    acceptance: reasons.acceptance.length ? selectScenarios(visible.map(({ path }) => path)) : { scenarios: [], gaps: [] },
  };
}

function git(root: string, args: readonly string[], accepted: readonly (number | null)[] = [0]): string {
  const { status, stdout, stderr } = spawnSync('git', args, { cwd: root, encoding: 'utf8', maxBuffer: 1 << 28 });
  if (!accepted.includes(status)) throw new Error(`git ${args.join(' ')} failed (${status}): ${stderr}`);
  return stdout;
}

export function changedFiles(root: string, base: string, head?: string): PlannedFile[] {
  const paths = (args: readonly string[], accepted?: readonly number[]) => git(root, args, accepted).split('\0').filter(Boolean);
  const diff = ['diff', '--name-only', '--no-renames', '--ignore-submodules=none', '-z', base];
  const changed = head ? paths([...diff, head, '--'])
    : [...paths([...diff, '--']), ...paths(['ls-files', '--others', '--exclude-standard', '-z'])];
  const marked = (source: readonly string[], revision: readonly string[]) =>
    paths(['grep', ...source, '--no-color', '-lzE', MACOS_MARKER, ...revision, '--', 'crates/*.rs'], [0, 1])
      .map(path => path.slice(path.indexOf(':') + 1));
  const macos = new Set([...marked([], [base]), ...head ? marked([], [head]) : marked(['--untracked'], [])]);
  return [...new Set(changed)].sort().map(path => {
    const classes = classifyPath(path);
    return { path, classes: macos.has(path) && !classes.includes('macos') ? [...classes, 'macos'] : classes };
  });
}

export function githubOutput({ reasons, acceptance }: CiPlan): string {
  const runs = (checks: readonly CheckId[]) => checks.some(check => reasons[check].length > 0);
  return [
    ...CHECK_IDS.map(check => `${check}=${runs([check])}`),
    `integration=${runs(INTEGRATION_CHECKS)}`,
    `scenarios=${JSON.stringify(acceptance)}`,
    '',
  ].join('\n');
}

export function summary({ files, reasons, acceptance }: CiPlan): string {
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

export function fastCommands(root: string, changed: readonly string[]): { commands: string[]; omitted: string[] } {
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
  const crates = [...new Set(existing.flatMap(path => /^crates\/([\w-]+)\//.exec(path)?.[1] ?? []))];
  if (crates.length) commands.push('cargo build --locked -p garcon-monty-worker --example garcon-eval-test-host');
  for (const name of limit(crates, 2)) {
    commands.push(`cargo fmt --check -p ${name}`, `cargo clippy --locked --all-targets -p ${name} -- -D warnings`, `cargo test --locked -p ${name}`);
  }
  const tests = limit(nearbyTests(root, existing), 6);
  add('bun run --cwd web test', tests, 'web/');
  add('bun test', tests.filter(path => !/^(?:web|integration-tests)\//.test(path)));
  if (tests.some(path => path.startsWith('integration-tests/'))) commands.push('bun scripts/prepare-integration-binaries.js');
  if (tests.some(path => /\/tests\/(?:e2e|chromium|webkit|acceptance)\//.test(path))) commands.push('bun run build');
  add('bun test --cwd integration-tests --max-concurrency=1 --timeout=120000', tests, 'integration-tests/');
  return { commands, omitted };
}

if (import.meta.main) {
  const mode = process.argv[2];
  const { GITHUB_EVENT_NAME, GITHUB_OUTPUT, GITHUB_STEP_SUMMARY, CI_PLAN_FULL } = process.env;
  const root = git(process.cwd(), ['rev-parse', '--show-toplevel']).trim();
  if (mode === '--github') {
    const pullRequest = GITHUB_EVENT_NAME === 'pull_request';
    if (pullRequest) git(root, ['rev-parse', '--verify', 'HEAD^2']);
    const forced = pullRequest ? CI_PLAN_FULL === 'true' && 'full-ci label' : `${GITHUB_EVENT_NAME} event`;
    const plan = buildPlan(pullRequest ? changedFiles(root, 'HEAD^1', 'HEAD') : [], forced || undefined);
    appendFileSync(GITHUB_STEP_SUMMARY!, summary(plan));
    appendFileSync(GITHUB_OUTPUT!, githubOutput(plan));
  } else if (mode && mode !== '--fast') {
    throw new Error('Usage: bun scripts/ci-plan.ts [--fast | --github]');
  } else {
    const plan = buildPlan(changedFiles(root, git(root, ['merge-base', 'origin/main', 'HEAD']).trim()));
    console.log(summary(plan));
    for (const { path, classes } of mode ? [] : plan.files) console.log(`${path}: ${classes.join(', ')}`);
    const { commands, omitted } = mode ? fastCommands(root, plan.files.map(({ path }) => path)) : { commands: [], omitted: [] };
    for (const command of commands) {
      console.log(`$ ${command}`);
      const { exitCode } = await Bun.$`${{ raw: command }}`.cwd(root).nothrow();
      if (exitCode !== 0) process.exit(exitCode);
    }
    if (omitted.length) console.log(`Not run because of the limits: ${omitted.join(', ')}`);
  }
}

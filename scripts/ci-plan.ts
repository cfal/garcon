import { spawnSync } from 'node:child_process';
import { accessSync, appendFileSync, constants, existsSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { parseArgs } from 'node:util';
import { baselineScenarioId, selectScenarios } from '../integration-tests/acceptance/catalog.ts';
import {
  ADDING_RULES, BUILD_PROBE, CHECK_COMMANDS, CHECK_IDS, CI_ONLY, CLASSES, FAST, INTEGRATION_CHECKS,
  MACOS_CONTENT, PARITY_EXTRA, PATH_RULES, PROBE_ENV, REVIEW_GATES, SCENARIO_LIMIT, SERVER_CHECKS, SERVER_TOOLS, WEB_BUILD, WORKER_ENV,
  type ChangeClass, type CheckId, type PathRule,
} from './ci-policy.ts';

export interface PlannedFile {
  path: string;
  classes: ChangeClass[];
}

export interface CiPlan {
  version: 1;
  base: string;
  head: string;
  scope: 'full' | 'affected';
  files: PlannedFile[];
  checks: Record<CheckId, { run: boolean; reasons: string[]; command: string }>;
  acceptance: { scenarios: { id: string; reasons: string[] }[]; gaps: string[]; exclusion?: string };
}

interface Options {
  readonly full: boolean;
  readonly base?: string;
  readonly head?: string;
}

type Environment = Readonly<Record<string, string | undefined>>;

const usage = 'usage: bun scripts/ci-plan.ts [--json | --fast | --affected] [--full] [--base <commit> --head <commit>] | --github';
const classOrder = Object.keys(CLASSES) as ChangeClass[];
const globs = new Map<string, Bun.Glob>();

function glob(pattern: string): Bun.Glob {
  let matcher = globs.get(pattern);
  if (!matcher) {
    matcher = new Bun.Glob(pattern);
    globs.set(pattern, matcher);
  }
  return matcher;
}

function ruleMatches(rule: PathRule, path: string): boolean {
  return glob(rule.glob).match(path);
}

export function classifyPath(path: string): ChangeClass[] {
  const base = PATH_RULES.find(rule => ruleMatches(rule, path))?.class ?? 'unknown';
  const classes = new Set([base]);
  for (const rule of ADDING_RULES) {
    if (ruleMatches(rule, path)) classes.add(rule.class);
  }
  return [...classes];
}

export function acceptancePlan(files: readonly PlannedFile[], forced: boolean, select = selectScenarios): CiPlan['acceptance'] {
  const eligible = files.filter(file => file.classes.some(name => CLASSES[name].checks.some(check => check === 'acceptance')));
  if (!forced && !eligible.length) {
    return { scenarios: [], gaps: [], exclusion: 'No changed file requires UI acceptance.' };
  }
  const harness = eligible.some(file => file.classes.includes('acceptance-harness'));
  const paths = eligible.map(file => file.path);
  const selection = select(paths);
  const scenarios = [...selection.scenarios];
  if (harness || !scenarios.length) {
    const reason = harness ? 'Acceptance harness changed' : 'Acceptance selected without a mapped product path';
    const baseline = scenarios.findIndex(entry => entry.id === baselineScenarioId);
    const reasons = baseline < 0 ? [] : scenarios.splice(baseline, 1)[0].reasons;
    scenarios.unshift({ id: baselineScenarioId, reasons: [reason, ...reasons] });
  }
  const gaps = [...selection.gaps];
  const omitted = scenarios.splice(SCENARIO_LIMIT);
  if (omitted.length) gaps.push(`Scenario limit ${SCENARIO_LIMIT} omitted ${omitted.map(entry => entry.id).join(', ')}.`);
  for (const { id } of scenarios) {
    if (!/^[a-z0-9][a-z0-9-]*$/.test(id)) throw new Error('Invalid acceptance scenario ID');
  }
  return { scenarios, gaps };
}

function commands(check: CheckId, acceptance: CiPlan['acceptance']): string[] {
  if (check !== 'acceptance') return CHECK_COMMANDS[check];
  const ids = acceptance.scenarios.map(entry => entry.id);
  if (!ids.length) ids.push(baselineScenarioId);
  const args = ids.map(id => `--scenario ${id}`).join(' ');
  return CHECK_COMMANDS.acceptance.map(line => line === WEB_BUILD ? line : `${line} ${args}`);
}

export function buildPlan(files: readonly PlannedFile[], input: { base: string; head: string; forced?: string }): CiPlan {
  const counts = new Map<ChangeClass, number>();
  for (const file of files) {
    for (const name of file.classes) counts.set(name, (counts.get(name) ?? 0) + 1);
  }
  const reasons = Object.fromEntries(CHECK_IDS.map(check => [check, [] as string[]])) as Record<CheckId, string[]>;
  for (const name of classOrder) {
    const count = counts.get(name);
    if (!count) continue;
    const detail = `${CLASSES[name].reason} (${count} file${count === 1 ? '' : 's'})`;
    for (const check of CLASSES[name].checks) reasons[check].push(detail);
  }
  const forced = input.forced ?? (counts.has('ci') ? 'workflow or planner files changed' : undefined);
  const acceptance = acceptancePlan(files, Boolean(forced));
  const checks = Object.fromEntries(CHECK_IDS.map(check => {
    const details = forced ? [forced] : reasons[check];
    const run = details.length > 0;
    return [check, { run, command: commands(check, acceptance).join(' && '), reasons: run ? details : ['no changed file requires it'] }];
  }));
  return {
    version: 1,
    base: input.base,
    head: input.head,
    scope: forced ? 'full' : 'affected',
    files: [...files],
    checks: checks as CiPlan['checks'],
    acceptance,
  };
}

const utf8 = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true });

function git(root: string, args: readonly string[]): string {
  const result = spawnSync('git', args, { cwd: root, maxBuffer: 1 << 28 });
  if (result.error) throw result.error;
  if (result.status !== 0) {
    throw new Error(`git ${args.slice(0, 6).join(' ')} failed (${result.status}): ${result.stderr.toString().trim()}`);
  }
  return utf8.decode(result.stdout);
}

function commit(root: string, ref: string): string {
  return git(root, ['rev-parse', '--verify', '--end-of-options', `${ref}^{commit}`]).trim();
}

function changedPaths(root: string, base: string, head?: string): string[] {
  const diff = ['diff', '--name-only', '--no-renames', '--no-color', '--ignore-submodules=none', '-z'];
  const committed = git(root, [...diff, base, head ?? 'HEAD', '--']);
  const unstaged = head ? '' : git(root, [...diff, '--']);
  const staged = head ? '' : git(root, [...diff, '--cached', '--']);
  const untracked = head ? '' : git(root, ['ls-files', '--others', '--exclude-standard', '-z']);
  return [...new Set((committed + staged + unstaged + untracked).split('\0').filter(Boolean))].sort();
}

function markerPaths(root: string, scope: readonly string[], paths: readonly string[]): string[] {
  const args = ['--literal-pathspecs', 'grep', '--no-color', '-l', '-z', '-E'];
  for (const marker of MACOS_CONTENT.markers) args.push('-e', marker);
  const result = spawnSync('git', [...args, ...scope, '--', ...paths], { cwd: root, maxBuffer: 1 << 28 });
  if (result.error) throw result.error;
  if ((result.status !== 0 && result.status !== 1) || result.stderr.toString().trim()) {
    throw new Error(`git grep failed (${result.status}): ${result.stderr.toString().trim()}`);
  }
  return utf8.decode(result.stdout).split('\0').filter(Boolean).map(entry => scope[0].startsWith('--') ? entry : entry.slice(entry.indexOf(':') + 1));
}

function plannedFiles(root: string, base: string, head?: string): PlannedFile[] {
  const paths = changedPaths(root, base, head);
  const candidates = paths.filter(path => glob(MACOS_CONTENT.glob).match(path));
  const macos = new Set<string>();
  const scopes = head ? [[base], [head]] : [[base], ['HEAD'], ['--untracked'], ['--cached']];
  for (let index = 0; index < candidates.length; index += 128) {
    for (const scope of scopes) {
      for (const path of markerPaths(root, scope, candidates.slice(index, index + 128))) macos.add(path);
    }
  }
  return paths.map(path => {
    const classes = classifyPath(path);
    if (macos.has(path) && !classes.includes('macos')) classes.push('macos');
    return { path, classes };
  });
}

function localPlan(root: string, options: Options, forced: string | undefined): CiPlan {
  if ((options.base === undefined) !== (options.head === undefined)) throw new Error(`--base and --head go together\n${usage}`);
  const reason = options.full ? 'full run requested with --full' : forced;
  const head = commit(root, options.head ?? 'HEAD');
  const base = git(root, ['merge-base', commit(root, options.base ?? 'origin/main'), head]).trim();
  return buildPlan(plannedFiles(root, base, options.head === undefined ? undefined : head), { base, head, forced: reason });
}

function githubPlan(root: string, env: Environment, forced: string | undefined): CiPlan {
  const event = env.GITHUB_EVENT_NAME;
  if (!event) throw new Error('--github needs GITHUB_EVENT_NAME');
  const head = commit(root, 'HEAD');
  if (env.GITHUB_SHA && env.GITHUB_SHA !== head) throw new Error(`HEAD ${head} is not GITHUB_SHA ${env.GITHUB_SHA}`);
  if (event !== 'pull_request') {
    return buildPlan([], { base: '', head, forced: forced ?? `full run: ${event} events validate everything` });
  }
  const base = commit(root, 'HEAD^1');
  commit(root, 'HEAD^2');
  return buildPlan(plannedFiles(root, base, head), { base, head, forced });
}

export function githubOutput(plan: CiPlan): string {
  const lines = CHECK_IDS.map(check => `${check}=${plan.checks[check].run}`);
  lines.push(`integration=${INTEGRATION_CHECKS.some(check => plan.checks[check].run)}`);
  lines.push(`scenarios=${plan.acceptance.scenarios.map(scenario => scenario.id).join(',')}`);
  return `${lines.join('\n')}\n`;
}

function summary(plan: CiPlan): string {
  return [
    `## CI plan (${plan.scope})`,
    '',
    `Base: ${plan.base || 'all'} · Head: ${plan.head} · Changed paths: ${plan.files.length}`,
    '',
    '| Check | Decision | Reason |',
    '| --- | --- | --- |',
    ...CHECK_IDS.map(id => {
      const { run, reasons } = plan.checks[id];
      return `| ${id} | ${run ? 'run' : 'skip'} | ${reasons.join('; ')} |`;
    }),
    '',
    plan.acceptance.exclusion ?? `Acceptance scenarios: ${plan.acceptance.scenarios.map(entry => entry.id).join(', ')}`,
    ...(plan.checks.rust_tests.run ? ['', PARITY_EXTRA] : []),
    '',
    ...plan.acceptance.gaps.map(gap => `    ${JSON.stringify(gap)}`),
    '',
  ].join('\n');
}

interface Work {
  steps: string[][];
  skipped: string[];
}

function words(line: string): string[] {
  return line.split(' ');
}

export function affectedCommands(plan: CiPlan): Work {
  const steps = SERVER_CHECKS.map(words);
  const skipped: string[] = [];
  for (const gate of REVIEW_GATES) steps.push([...words(gate), plan.base, plan.head]);
  const built = new Set<string>();
  for (const id of CHECK_IDS) {
    const check = plan.checks[id];
    if (!check.run || CI_ONLY[id]) {
      skipped.push(`${id}: ${check.run ? CI_ONLY[id] : check.reasons.join(', ')}`);
      continue;
    }
    if (id === 'rust_tests') skipped.push(PARITY_EXTRA);
    for (const line of commands(id, plan.acceptance)) {
      if (built.has(line)) continue;
      if (line === WEB_BUILD || line === BUILD_PROBE) built.add(line);
      steps.push(words(line));
    }
  }
  return { steps, skipped };
}

function nearbyTests(root: string, paths: string[]): string[] {
  const tests = new Set(paths.filter(path => /\.test\.[jt]s$/.test(path)));
  for (const path of paths) {
    if (tests.has(path)) continue;
    const neighbour = FAST.neighbours.get(path);
    if (neighbour && existsSync(join(root, neighbour))) tests.add(neighbour);
    const stem = path.split('/').pop()!.replace(/(?:\.svelte)?\.[^.]+$/, '');
    const directory = dirname(path);
    for (const folder of [directory, directory + '/__tests__']) {
      for (const ending of ['.test.ts', '.logic.test.ts', '.test.js']) {
        const test = `${folder}/${stem}${ending}`;
        if (existsSync(join(root, test))) tests.add(test);
      }
    }
  }
  return [...tests];
}

export function fastCommands(root: string, plan: CiPlan): Work {
  const paths = plan.files.map(file => file.path);
  const existing = paths.filter(path => existsSync(join(root, path)));
  const touches = (...areas: string[]) => paths.some(path => areas.some(area => path.startsWith(area + '/')));
  const steps: string[][] = [];
  const skipped = CHECK_IDS.map(id => {
    const reason = plan.checks[id].run ? CI_ONLY[id] ?? 'full check deferred to ci:affected' : 'unaffected';
    return `${id}: ${reason}`;
  });
  const add = (line: string, ...args: string[]) => steps.push([...words(line), ...args]);
  const limit = (items: string[], max: number) => {
    if (items.length > max) skipped.push(`Fast limit: ${items.slice(max).join(', ')}`);
    return items.slice(0, max);
  };
  if (touches('web', 'contract')) {
    const sources = existing.filter(path => /^web\/.*\.(?:svelte|[jt]s)$/.test(path));
    const lint = limit(sources, FAST.maxFiles).map(path => './' + path.slice(4));
    add(FAST.webCheck);
    if (lint.length) add(FAST.webLint, ...lint);
  }
  if (touches('contract', 'scripts', 'parity') || paths.includes('package.json')) add(FAST.serverCheck);
  if (touches('contract', 'integration-tests')) add(FAST.integrationCheck);
  if (touches('docs/website')) add(FAST.siteCheck);
  if (paths.some(path => ['Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml'].includes(path))) {
    add(FAST.rustWorkspaceFormat);
    add(FAST.rustWorkspaceCheck);
  }
  const crates = [...new Set(paths.map(path => /^crates\/(garcon-[\w-]+)\//.exec(path)?.[1])
    .filter((name): name is string => !!name && existsSync(join(root, 'crates', name, 'Cargo.toml'))))];
  if (crates.length) add(FAST.evalHost);
  for (const name of limit(crates, FAST.maxCrates)) {
    add(FAST.rustFormat, name);
    add(FAST.rustLint, name, '--', '-D', 'warnings');
    add(FAST.rustTest, name);
  }
  const candidates = existing.filter(path =>
    /^(web\/src|scripts|contract|parity\/src|native)\//.test(path)
    || /^integration-tests\/tests\/(server|sacs|e2e|chromium|webkit|acceptance)\//.test(path)
    || FAST.neighbours.has(path));
  const tests = limit(nearbyTests(root, candidates), FAST.maxTests);
  const webTests = tests.filter(path => path.startsWith('web/'));
  const unitTests = tests.filter(path => !/^(web|integration-tests)\//.test(path));
  const integration = tests.filter(path => path.startsWith('integration-tests/'));
  if (webTests.length) add(FAST.webTest, ...webTests.map(path => path.slice(4)));
  if (unitTests.length) add(FAST.unitTest, ...unitTests.map(path => './' + path));
  if (integration.length) {
    add(FAST.prepare);
    if (integration.some(path => /tests\/(chromium|webkit|e2e|acceptance)\//.test(path))) add(WEB_BUILD);
    const probe = integration.some(path => /tests\/(server|e2e)\//.test(path));
    if (probe) add(BUILD_PROBE);
    add(probe ? `${PROBE_ENV} ${FAST.integrationTest}` : FAST.integrationTest, ...integration.map(path => './' + path.slice('integration-tests/'.length)));
  }
  if (!tests.length && !crates.length) skipped.push('No touched or neighbouring tests found');
  return { steps, skipped };
}

function execute(root: string, work: Work): number {
  for (const reason of work.skipped) console.log(`Skip ${reason}`);
  const tools: Record<string, string> = {};
  for (const [index, step] of work.steps.entries()) {
    const tool = SERVER_TOOLS.find(entry => entry.setup === step.join(' '));
    if (tool) {
      console.log('$', tool.setup);
      const install = spawnSync('bun', [tool.script], { cwd: root, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] });
      if (install.error) throw install.error;
      if (install.status !== 0) return install.status ?? 1;
      const binary = install.stdout.trim();
      accessSync(binary, constants.X_OK);
      tools[tool.name] = binary;
      continue;
    }
    const args = [...step];
    const env = { ...process.env, ...tools };
    const prefixes: string[] = [];
    while (args[0] === PROBE_ENV || args[0] === WORKER_ENV || args[0].startsWith('GARCON_TEST_EXECUTION_BACKEND=')) {
      const assignment = args.shift()!;
      const [name, value] = assignment.split('=');
      env[name] = value.replace(/^"\$PWD\/(.*)"$/, (_, path) => join(root, path));
      prefixes.push(assignment);
    }
    console.log('$', [...prefixes, ...args.map(arg => Bun.$.escape(arg))].join(' '));
    const result = spawnSync(args[0], args.slice(1), { cwd: root, env, stdio: 'inherit' });
    if (result.error) throw result.error;
    if (result.status !== 0) {
      for (const rest of work.steps.slice(index + 1)) console.log('Skip after failure:', rest.join(' '));
      return result.status ?? 1;
    }
  }
  return 0;
}

function main(): void {
  const { values } = parseArgs({
    args: process.argv.slice(2),
    options: {
      base: { type: 'string' },
      head: { type: 'string' },
      fast: { type: 'boolean', default: false },
      affected: { type: 'boolean', default: false },
      json: { type: 'boolean', default: false },
      github: { type: 'boolean', default: false },
      full: { type: 'boolean', default: false },
    },
  });
  if ([values.json, values.github, values.fast, values.affected].filter(Boolean).length > 1) throw new Error(usage);
  const env = process.env;
  const root = git(process.cwd(), ['rev-parse', '--show-toplevel']).trim();
  const forced = env.CI_PLAN_FULL === 'true' ? 'CI_PLAN_FULL=true' : undefined;
  if (values.github) {
    if (values.base || values.head || values.full) throw new Error(usage);
    if (!env.GITHUB_OUTPUT || !env.GITHUB_STEP_SUMMARY) throw new Error('missing GitHub output or summary path');
    const plan = githubPlan(root, env, forced);
    appendFileSync(env.GITHUB_STEP_SUMMARY, summary(plan));
    appendFileSync(env.GITHUB_OUTPUT, githubOutput(plan));
    return;
  }
  const plan = localPlan(root, values, forced);
  if (values.json) {
    console.log(JSON.stringify(plan));
    return;
  }
  if (values.fast || values.affected) {
    const work = values.fast ? fastCommands(root, plan) : affectedCommands(plan);
    process.exitCode = execute(root, work);
    return;
  }
  console.log(summary(plan));
  console.log('server-tests:', SERVER_CHECKS.join(' && '));
  console.log('change-guards:', REVIEW_GATES.map(gate => `${gate} ${plan.base} ${plan.head}`).join(' && '));
  for (const id of CHECK_IDS) {
    if (plan.checks[id].run) console.log(`${id}${CI_ONLY[id] ? ' (CI only)' : ''}: ${plan.checks[id].command}`);
  }
  for (const file of plan.files) console.log(`${JSON.stringify(file.path)}: ${file.classes.join(', ')}`);
}

if (import.meta.main) main();

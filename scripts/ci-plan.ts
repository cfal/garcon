import { spawnSync } from 'node:child_process';
import { appendFileSync } from 'node:fs';
import { parseArgs } from 'node:util';
import { baselineScenarioId, selectScenarios } from '../integration-tests/acceptance/catalog.ts';
import {
  ADDING_RULES, CHECK_IDS, CLASSES, INTEGRATION_CHECKS, MACOS_CONTENT, PATH_RULES, SCENARIO_LIMIT,
  type ClassRule, type ChangeClass, type CheckId, type PathRule,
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
  checks: Record<CheckId, { run: boolean; reasons: string[] }>;
  acceptance: { scenarios: { id: string; reasons: string[] }[]; gaps: string[]; exclusion?: string };
}

interface Options {
  readonly full: boolean;
  readonly base?: string;
  readonly head?: string;
}

type Environment = Readonly<Record<string, string | undefined>>;

const usage = 'usage: bun scripts/ci-plan.ts [--json] [--full] [--base <commit> --head <commit>] | --github';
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
  const eligible = files.filter(file => file.classes.some(name => (CLASSES[name] as ClassRule).checks.includes('acceptance')));
  if (!forced && !eligible.length) {
    return { scenarios: [], gaps: [], exclusion: 'No changed file requires UI acceptance.' };
  }
  const harness = eligible.some(file => file.classes.includes('acceptance-harness'));
  const paths = eligible.filter(file => !file.classes.includes('acceptance-harness')).map(file => file.path);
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
  const checks = Object.fromEntries(CHECK_IDS.map(check => {
    const details = forced ? [forced] : reasons[check];
    const run = details.length > 0;
    return [check, { run, reasons: run ? details : ['no changed file requires it'] }];
  }));
  return {
    version: 1,
    base: input.base,
    head: input.head,
    scope: forced ? 'full' : 'affected',
    files: [...files],
    checks: checks as CiPlan['checks'],
    acceptance: acceptancePlan(files, Boolean(forced)),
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
  const tracked = git(root, [...diff, base, ...(head ? [head] : []), '--']);
  const staged = head ? '' : git(root, [...diff, '--cached', '--']);
  const untracked = head ? '' : git(root, ['ls-files', '--others', '--exclude-standard', '-z']);
  return [...new Set((tracked + staged + untracked).split('\0').filter(Boolean))].sort();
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
  const scopes = head ? [[base], [head]] : [[base], ['--untracked'], ['--cached']];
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
    ...plan.acceptance.gaps.map(gap => `    ${JSON.stringify(gap)}`),
    '',
  ].join('\n');
}

function main(): void {
  const { values } = parseArgs({
    args: process.argv.slice(2),
    options: {
      base: { type: 'string' },
      head: { type: 'string' },
      json: { type: 'boolean', default: false },
      github: { type: 'boolean', default: false },
      full: { type: 'boolean', default: false },
    },
  });
  const env = process.env;
  const root = git(process.cwd(), ['rev-parse', '--show-toplevel']).trim();
  const forced = env.CI_PLAN_FULL === 'true' ? 'CI_PLAN_FULL=true' : undefined;
  if (values.github) {
    if (values.base || values.head || values.json || values.full) throw new Error(usage);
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
  console.log(summary(plan));
  for (const file of plan.files) console.log(`${JSON.stringify(file.path)}: ${file.classes.join(', ')}`);
}

if (import.meta.main) main();

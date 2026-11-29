import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, relative, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { pinnedBunVersion } from './bun-version.js';
import { readKnownDifferences } from './known-differences.js';
import { compareNamedTrace, loadSuiteTraces, traceContext } from './suite-trace-check.js';
import { runSuite as runNamedSuite, selectSuites, suiteEnvironment } from './suites-cli.js';
import { STARTUP_SEARCH_STATUS, broadcastExclusions, readTraceExclusions, traceGroup } from './trace-unstable.js';
import { compareTraces, formatTraceDifferences, mergeTraces, readTraces, writeTraces, type ExcludedFrames, type Traces } from './traces.js';

export const TRACES_USAGE = `  bun rust/parity/cli.ts traces record --suite <test file>... --out <dir> [--runs <N>] [--broadcasts-only]
  bun rust/parity/cli.ts traces compare <golden dir> <run dir> [--broadcasts-only]
  bun rust/parity/cli.ts traces replay --suite <test file> --test <full test name>`;

function recordArgs(args: string[]): { suites: string[]; output: string; runs: number } {
  const suites: string[] = [];
  let collecting = false;
  let output: string | undefined;
  let runs = 2;
  for (let index = 0; index < args.length; index++) {
    const argument = args[index]!;
    if (argument === '--suite') {
      collecting = true;
    } else if (argument === '--out') {
      collecting = false;
      output = args[++index];
      if (!output || output.startsWith('-')) throw new Error('--out requires a directory');
    } else if (argument === '--runs') {
      collecting = false;
      const value = args[++index];
      runs = Number(value);
      if (!value || !/^\d+$/.test(value) || !Number.isSafeInteger(runs) || runs < 2) {
        throw new Error('--runs requires an integer of at least 2');
      }
    } else if (collecting && !argument.startsWith('-')) {
      suites.push(argument);
    } else {
      throw new Error(`Unexpected argument: ${argument}`);
    }
  }
  if (!output || suites.length === 0) throw new Error('Recording traces requires --suite and --out');
  return { suites, output: resolve(output), runs };
}

async function runSuite(repoRoot: string, file: string, directory: string): Promise<void> {
  const child = Bun.spawn([process.execPath, 'test', '--max-concurrency=1', '--timeout=30000', file], {
    cwd: join(repoRoot, 'integration-tests'),
    env: {
      ...process.env,
      GARCON_TEST_CONTROLLER: 'original',
      GARCON_TEST_WORKER: 'original',
      GARCON_TEST_TRACE_DIR: directory,
    },
    stdin: 'ignore',
    stdout: 'inherit',
    stderr: 'inherit',
  });
  const code = await child.exited;
  if (code !== 0) throw new Error(`${relative(repoRoot, file)} exited ${code}`);
}

async function record(repoRoot: string, args: string[]): Promise<number> {
  const broadcastsOnly = args.includes('--broadcasts-only');
  const { suites, output, runs } = recordArgs(args.filter(arg => arg !== '--broadcasts-only'));
  const pinned = await pinnedBunVersion(repoRoot);
  if (Bun.version !== pinned) throw new Error(`Recording suite traces requires Bun ${pinned}; this is ${Bun.version}`);
  const allExclusions = await readTraceExclusions(repoRoot);
  const exclusions = broadcastsOnly ? broadcastExclusions(allExclusions) : allExclusions;
  let failed = false;
  for (const suite of suites) {
    const file = resolve(suite);
    const name = relative(repoRoot, file);
    if (name.startsWith('../') || !await Bun.file(file).exists()) throw new Error(`Not a test file in this repository: ${suite}`);
    const directory = await mkdtemp(join(tmpdir(), 'garcon-traces-'));
    try {
      const samples: Traces[] = [];
      const startupFrames: number[] = [];
      for (let index = 0; index < runs; index++) {
        const sample = join(directory, String(index));
        await runSuite(repoRoot, file, sample);
        const excluded = { startupSearchStatus: 0 };
        const trace = await readTraces(sample, 'jsonl', broadcastsOnly, excluded);
        if (!trace.has(name)) throw new Error(`The client captured no traces in run ${index + 1}`);
        samples.push(trace);
        startupFrames.push(excluded.startupSearchStatus);
      }
      const [first, second, ...rest] = samples;
      console.log(`Startup search status frames left out in ${name}, per run: ${startupFrames.join(', ')}`);
      const declared = exclusions.filter((entry) => entry.suite === name);
      const { golden, problems, noise, unstableBroadcasts } = mergeTraces([first!, second!, ...rest], declared);
      for (const wildcard of noise) console.log(`wildcard ${wildcard}`);
      for (const entry of declared) {
        const target = 'test' in entry ? entry.test + (entry.path ? ` at ${entry.path}` : '') : traceGroup(entry.chat, entry.type);
        console.log(`DECLARED UNSTABLE ${name} > ${target}: ${entry.reason}`);
      }
      if (unstableBroadcasts.length) {
        console.log(formatTraceDifferences(unstableBroadcasts, 'UNSTABLE BROADCAST (not compared)'));
      }
      if (problems.length) {
        console.error(formatTraceDifferences(problems));
        failed = true;
      } else {
        await writeTraces(output, golden);
        const tests = declared.filter((entry) => 'test' in entry && !entry.path).length;
        const paths = declared.filter((entry) => 'test' in entry && entry.path).length;
        console.log(`Recorded ${name}: ${Object.keys(golden.get(name) ?? {}).length} tests, ${noise.length} wildcards, ${tests} tests, ${paths} paths, and ${declared.length - tests - paths + unstableBroadcasts.length} broadcast groups excluded`);
      }
    } catch (error) {
      console.error(`${name}: ${error instanceof Error ? error.message : String(error)}`);
      failed = true;
    } finally {
      await rm(directory, { recursive: true, force: true });
    }
  }
  return failed ? 1 : 0;
}

// Bun matches the pattern against the describe path and the test name joined by single spaces.
export function namedTracePattern(name: string): string {
  return `^${name.replaceAll(' > ', ' ').replace(/[.*+?^\${}()|[\]\\]/g, '\\$&')}$`;
}

function reportStartupFrames(excluded: ExcludedFrames): void {
  if (excluded.startupSearchStatus) {
    console.log(`Left out ${excluded.startupSearchStatus} startup search status frame(s): ${STARTUP_SEARCH_STATUS.reason}.`);
  }
}

async function replay(repoRoot: string, args: string[]): Promise<number> {
  const { values } = parseArgs({ args, options: { suite: { type: 'string' }, test: { type: 'string' } } });
  if (!values.suite || !values.test) throw new Error('Replay requires --suite and --test.');
  const cwd = join(repoRoot, 'integration-tests');
  const files = await selectSuites(cwd, [values.suite]);
  if (files.length !== 1) throw new Error('Replay requires exactly one suite file.');
  const file = files[0]!;
  const suite = `integration-tests/${file}`;
  const name = values.test;
  const fixtures = await loadSuiteTraces(repoRoot, 'local');
  const expected = fixtures?.goldens.get(suite)?.[name];
  if (!fixtures || !expected) throw new Error(`No golden trace for ${suite} > ${name}.`);
  const directory = await mkdtemp(join(tmpdir(), 'garcon-replay-trace-'));
  try {
    const env = { ...suiteEnvironment(repoRoot, 'local', ['rust', 'original', 'original']), GARCON_TEST_TRACE_DIR: directory };
    const run = await runNamedSuite(cwd, file, join(directory, 'suite.xml'), env, undefined, namedTracePattern(name));
    if (run.error) throw new Error(run.error);
    const excluded = { startupSearchStatus: 0 };
    const actual = (await readTraces(directory, 'jsonl', true, excluded)).get(suite)?.[name];
    if (!actual) throw new Error(`No native trace recorded for ${name}.`);
    reportStartupFrames(excluded);
    const problem = compareNamedTrace(fixtures, suite, name, expected, actual);
    if (!problem) { console.log(`Matched ${suite} > ${name}.`); return 0; }
    console.log(formatTraceDifferences([problem]));
    console.log(`Original:\n${traceContext(expected, problem.difference.path)}\nNative:\n${traceContext(actual, problem.difference.path)}`);
    return 1;
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
}

export async function tracesCli(args: string[], repoRoot: string): Promise<number> {
  const [command, ...operands] = args;
  try {
    if (command === 'record') return await record(repoRoot, operands);
    if (command === 'replay') return await replay(repoRoot, operands);
    const broadcastsOnly = operands.includes('--broadcasts-only');
    const paths = operands.filter(arg => arg !== '--broadcasts-only');
    if (command === 'compare' && paths.length === 2) {
      const expected = await readTraces(paths[0]!, 'json');
      const excluded = { startupSearchStatus: 0 };
      const actual = await readTraces(paths[1]!, 'jsonl', broadcastsOnly, excluded);
      if (expected.size === 0) throw new Error('No golden traces found');
      const known = await readKnownDifferences(repoRoot);
      const exclusions = await readTraceExclusions(repoRoot);
      const { total, problems, excludedBroadcasts, excludedTests, excludedPaths } = compareTraces(expected, actual,
        broadcastsOnly ? known.filter(entry => entry.path.startsWith('$.broadcast')) : known,
        broadcastsOnly ? broadcastExclusions(exclusions) : exclusions);
      console.log(`Matched ${total - problems.length}/${total} traced tests`);
      reportStartupFrames(excluded);
      if (excludedBroadcasts || excludedTests || excludedPaths) {
        console.log(`Excluded as unstable: ${excludedTests} tests, ${excludedPaths} paths, ${excludedBroadcasts} broadcast groups`);
      }
      if (problems.length) console.log(formatTraceDifferences(problems));
      return problems.length ? 1 : 0;
    }
    console.log(TRACES_USAGE);
    return command === '--help' || command === '-h' ? 0 : 2;
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    return 2;
  }
}

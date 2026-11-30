import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { pinnedBunVersion } from './bun-version.js';
import { readKnownDifferences } from './known-differences.js';
import { parseLane, type Lane } from './suite-lanes.js';
import { compareNamedTrace, loadSuiteTraces, originalOnlyTraceStatus, originalOnlyTraceTitles, traceContext } from './suite-trace-check.js';
import { originalOnlyByFile, parseStack, runSuite, selectSuites, suiteEnvironment } from './suites-cli.js';
import { RESTART_METADATA_REFRESH, STARTUP_SEARCH_STATUS, broadcastExclusions, isSuiteTracePath, isUnstableOriginal, readTraceExclusions, traceGroup } from './trace-unstable.js';
import { STARTUP_EXECUTOR_BULK_READY, compareTraces, formatReceiveOrderObservation, formatTraceDifferences, mergeTraces, readTraces, writeTraces, type ExcludedFrames, type Traces } from './traces.js';

export const TRACES_USAGE = `  bun rust/parity/cli.ts traces record --suite <test file>... --out <dir> [--runs <N>] [--broadcasts-only] [--lane <lane>]
  bun rust/parity/cli.ts traces compare <golden dir> <run dir> [--broadcasts-only] [--lane <lane>]
  bun rust/parity/cli.ts traces replay --suite <test file> --test <full test name> [--lane <lane>] [--stack <controller,worker,cli>]
  Lanes: local (default), controller-dials, worker-dials.`;

function recordArgs(args: string[]): { suites: string[]; output: string; runs: number; lane: Lane } {
  const suites: string[] = [];
  let collecting = false;
  let output: string | undefined;
  let runs = 2;
  let lane: Lane = 'local';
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
    } else if (argument === '--lane') {
      collecting = false;
      const value = args[++index];
      if (!value || value.startsWith('-')) throw new Error('--lane requires a lane');
      lane = parseLane(value);
    } else if (collecting && !argument.startsWith('-')) {
      suites.push(argument);
    } else {
      throw new Error(`Unexpected argument: ${argument}`);
    }
  }
  if (!output || suites.length === 0) throw new Error('Recording traces requires --suite and --out');
  return { suites, output: resolve(output), runs, lane };
}

async function record(repoRoot: string, args: string[]): Promise<number> {
  const broadcastsOnly = args.includes('--broadcasts-only');
  const { suites, output, runs, lane } = recordArgs(args.filter(arg => arg !== '--broadcasts-only'));
  const pinned = await pinnedBunVersion(repoRoot);
  if (Bun.version !== pinned) throw new Error(`Recording suite traces requires Bun ${pinned}; this is ${Bun.version}`);
  const allExclusions = await readTraceExclusions(repoRoot, lane);
  const exclusions = broadcastsOnly ? broadcastExclusions(allExclusions) : allExclusions;
  const cwd = join(repoRoot, 'integration-tests');
  const files = await selectSuites(cwd, suites);
  const env = suiteEnvironment(repoRoot, lane, ['original', 'original', 'original']);
  let failed = false;
  for (const file of files) {
    const name = `integration-tests/${file}`;
    const directory = await mkdtemp(join(tmpdir(), 'garcon-traces-'));
    try {
      const samples: Traces[] = [];
      const startupFrames: number[] = [];
      const startupBulkFrames: number[] = [];
      const restartRefreshFrames: number[] = [];
      for (let index = 0; index < runs; index++) {
        const sample = join(directory, String(index));
        const run = await runSuite(cwd, file, join(directory, `${index}.xml`), { ...env, GARCON_TEST_TRACE_DIR: sample });
        if (run.error) throw new Error(run.error);
        if (run.failures?.length) throw new Error(run.stderr ?? 'Suite failed during trace recording');
        if (lane !== 'local' && !run.launches?.has('worker:original')) {
          throw new Error(`No original worker launch in ${lane} recording run ${index + 1}`);
        }
        const excluded: ExcludedFrames = { startupSearchStatus: 0 };
        const trace = await readTraces(sample, 'jsonl', broadcastsOnly, excluded, lane);
        if (!trace.has(name)) throw new Error(`The client captured no traces in run ${index + 1}`);
        samples.push(trace);
        startupFrames.push(excluded.startupSearchStatus);
        startupBulkFrames.push(excluded.startupExecutorBulkReady ?? 0);
        restartRefreshFrames.push(excluded.restartMetadataRefresh ?? 0);
      }
      const [first, second, ...rest] = samples;
      console.log(`Startup search status frames left out in ${name}, per run: ${startupFrames.join(', ')}`);
      if (lane !== 'local') {
        console.log(`Initial worker bulk-ready frames left out in ${name}, per run: ${startupBulkFrames.join(', ')}. Pinned by ${STARTUP_EXECUTOR_BULK_READY.pinnedBy}.`);
      }
      if (restartRefreshFrames.some(count => count > 0)) {
        console.log(`Startup metadata refresh frames left out in ${name}, per run: ${restartRefreshFrames.join(', ')}. Pinned by ${RESTART_METADATA_REFRESH.pinnedBy.join(' and ')}.`);
      }
      const declared = exclusions.filter((entry) => entry.suite === name);
      const { golden, problems, noise, unstableBroadcasts } = mergeTraces([first!, second!, ...rest], declared);
      for (const wildcard of noise) console.log(`wildcard ${wildcard}`);
      for (const entry of declared) {
        if (isUnstableOriginal(entry)) {
          console.log(`UNSTABLE ORIGINAL ${lane} ${name} > ${entry.test}: ${entry.reason}`);
          continue;
        }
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
        const recorded = Object.keys(golden.get(name) ?? {}).length;
        if (recorded === 0 && declared.some(isUnstableOriginal)) await rm(join(output, `${name}.json`), { force: true });
        else await writeTraces(output, golden);
        const tests = declared.filter((entry) => 'test' in entry && !entry.path).length;
        const paths = declared.filter((entry) => 'test' in entry && entry.path && !isUnstableOriginal(entry)).length;
        const groups = declared.filter(entry => !('test' in entry)).length;
        console.log(`Recorded ${name}: ${recorded} tests, ${noise.length} wildcards, ${tests} tests, ${paths} paths, and ${groups + unstableBroadcasts.length} broadcast groups excluded`);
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
  if (excluded.startupExecutorBulkReady) {
    console.log(`Left out ${excluded.startupExecutorBulkReady} initial worker bulk-ready frame(s): ${STARTUP_EXECUTOR_BULK_READY.reason}. Pinned by ${STARTUP_EXECUTOR_BULK_READY.pinnedBy}.`);
  }
  if (excluded.restartMetadataRefresh) {
    console.log(`Left out ${excluded.restartMetadataRefresh} startup metadata refresh frame(s): ${RESTART_METADATA_REFRESH.reason}. Pinned by ${RESTART_METADATA_REFRESH.pinnedBy.join(' and ')}.`);
  }
}

async function replay(repoRoot: string, args: string[]): Promise<number> {
  const { values } = parseArgs({ args, options: {
    suite: { type: 'string' }, test: { type: 'string' }, lane: { type: 'string' }, stack: { type: 'string' },
  } });
  if (!values.suite || !values.test) throw new Error('Replay requires --suite and --test.');
  const lane = parseLane(values.lane ?? 'local');
  const stack = parseStack(values.stack ?? 'rust,original,original');
  const cwd = join(repoRoot, 'integration-tests');
  const files = await selectSuites(cwd, [values.suite]);
  if (files.length !== 1) throw new Error('Replay requires exactly one suite file.');
  const file = files[0]!;
  const suite = `integration-tests/${file}`;
  const name = values.test;
  const fixtures = await loadSuiteTraces(repoRoot, lane);
  const unstable = fixtures?.exclusions.find(entry => isUnstableOriginal(entry) && entry.suite === suite && entry.test === name);
  if (unstable) {
    console.log(`UNSTABLE ORIGINAL ${lane} ${suite} > ${name}: ${unstable.reason}`);
    return 2;
  }
  const expected = fixtures?.goldens.get(suite)?.[name];
  if (!fixtures || !expected) throw new Error(`No golden trace in ${lane} for ${suite} > ${name}.`);
  if (stack[0] === 'rust') {
    const declarations = (await originalOnlyByFile(repoRoot, [file])).get(file) ?? [];
    const counterpart = originalOnlyTraceTitles(Object.keys(fixtures.goldens.get(suite)!), declarations).get(name);
    if (counterpart !== undefined) {
      console.log(`${suite} > ${name}: ${originalOnlyTraceStatus(counterpart)}`);
      return 2;
    }
  }
  const directory = await mkdtemp(join(tmpdir(), 'garcon-replay-trace-'));
  try {
    const env = { ...suiteEnvironment(repoRoot, lane, stack), GARCON_TEST_TRACE_DIR: directory };
    const run = await runSuite(cwd, file, join(directory, 'suite.xml'), env, undefined, namedTracePattern(name));
    if (run.error) throw new Error(run.error);
    const excluded = { startupSearchStatus: 0 };
    const actual = (await readTraces(directory, 'jsonl', true, excluded, lane)).get(suite)?.[name];
    if (!actual) throw new Error(`No trace recorded for ${name}.`);
    reportStartupFrames(excluded);
    const comparison = compareNamedTrace(fixtures, suite, name, expected, actual, stack[0]);
    for (const observation of comparison.receiveOrder) console.log(formatReceiveOrderObservation(observation));
    for (const count of comparison.freeFrameCounts) console.log(`${count.group} on socket ${count.socket}: expected ${count.expected} frames, got ${count.actual}`);
    const problem = comparison.problems[0];
    if (!problem) { console.log(`Matched ${suite} > ${name}.`); return 0; }
    console.log(formatTraceDifferences([problem]));
    console.log(`Original:\n${traceContext(expected, problem.difference.path)}\nCandidate:\n${traceContext(actual, problem.difference.path)}`);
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
    if (command === 'compare') {
      const { values, positionals: paths } = parseArgs({ args: operands, allowPositionals: true, options: {
        'broadcasts-only': { type: 'boolean' }, lane: { type: 'string' },
      } });
      if (paths.length !== 2) throw new Error('Trace comparison requires a golden directory and a run directory.');
      const broadcastsOnly = values['broadcasts-only'] ?? false;
      const lane = parseLane(values.lane ?? 'local');
      const expected = await readTraces(paths[0]!, 'json');
      const excluded = { startupSearchStatus: 0 };
      const actual = await readTraces(paths[1]!, 'jsonl', broadcastsOnly, excluded, lane);
      const known = await readKnownDifferences(repoRoot);
      const declared = await readTraceExclusions(repoRoot, lane);
      const exclusions = broadcastsOnly ? broadcastExclusions(declared) : declared;
      if (expected.size === 0 && !exclusions.some(entry => isUnstableOriginal(entry) && actual.has(entry.suite))) {
        throw new Error('No golden traces found');
      }
      const { total, problems, receiveOrder, freeFrameCounts, excludedBroadcasts, excludedTests, excludedPaths, unstableOriginal } = compareTraces(expected, actual,
        broadcastsOnly ? known.filter(entry => isSuiteTracePath(entry.path)) : known,
        exclusions);
      console.log(`Matched ${total - problems.length}/${total} traced tests`);
      for (const entry of unstableOriginal) console.log(`UNSTABLE ORIGINAL ${lane} ${entry.suite} > ${entry.test}: ${entry.reason}`);
      reportStartupFrames(excluded);
      if (excludedBroadcasts || excludedTests || excludedPaths) {
        console.log(`Excluded as unstable: ${excludedTests} tests, ${excludedPaths} paths, ${excludedBroadcasts} broadcast groups`);
      }
      for (const observation of receiveOrder) {
        console.log(`${observation.suite} > ${observation.test}: ${formatReceiveOrderObservation(observation)}`);
      }
      for (const count of freeFrameCounts) {
        console.log(`${count.suite} > ${count.test}: ${count.group} on socket ${count.socket}, expected ${count.expected} frames, got ${count.actual}`);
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

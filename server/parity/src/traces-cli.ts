import { createHash } from 'node:crypto';
import { mkdtemp, readdir, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { isRecord } from '../../../common/json.js';
import { scanServerSuiteFiles, selectServerSuites } from '../../../integration-tests/support/server-suite-inventory.js';
import { parseJunit, type JunitFailure } from '../compare-junit.js';
import legacyLaunchCohorts from '../legacy-launch-cohorts.json';
import { pinnedBunVersion } from './bun-version.js';
import { readKnownDifferences, suiteKnownDifferencesForLane } from './known-differences.js';
import { laneBackends, parseLane, type Lane } from './suite-lanes.js';
import { assertSuiteShell } from './suite-shell.js';
import { originalTraceCensus } from './suite-evidence-census.js';
import { capturedOriginalController, originalLaunchRejection } from './suite-outcomes.js';
import { readSearchRebuildProgress } from './search-rebuild-progress.js';
import { compareNamedTrace, loadSuiteTraces, originalOnlyTraceStatus, originalOnlyTraceTitles, traceContext } from './suite-trace-check.js';
import { originalOnlyByFile, parseStack, runSuite, selectSuites, suiteEnvironment } from './suites-cli.js';
import { suitesThatRan, traceCoverageGaps } from './trace-coverage.js';
import { RESTART_METADATA_REFRESH, broadcastExclusions, isSuiteTracePath, isUnstableOriginal, readTraceExclusions, traceGroup } from './trace-unstable.js';
import { PROJECTION_VERSION } from './chat-order.js';
import { RAW_CAPTURE_PROOF, assertTraceGoldenExclusions, compareTraces, formatLateOriginalFailure, formatReceiveOrderObservation, formatTraceDifferences, isStrictGolden, mergeTraces,
  readRawCaptureEvidence, recordStrictTraces, retainRawCapture, readTraces, traceActionOrder, writeTraces, type ExcludedFrames, type Traces } from './traces.js';

export const TRACES_USAGE = `  bun server/parity/cli.ts traces record --suite <test file>... --out <dir> [--runs <N>] [--broadcasts-only | --strict] [--lane <lane>]
  bun server/parity/cli.ts traces record --strict --from-raw <root> --suite <test file>... --out <dir> [--runs <N>] [--lane <lane>] [--allow-legacy-launch-set]
  bun server/parity/cli.ts traces compare <golden dir> <run dir> [--broadcasts-only] [--lane <lane>] [--controller original|rust]
  bun server/parity/cli.ts traces action-order <raw trace dir>
  bun server/parity/cli.ts traces evidence-files --lane <lane>
  bun server/parity/cli.ts traces coverage --junit <report>... [--lane <lane>] <capture dir>
  bun server/parity/cli.ts traces evidence-census --commit <full SHA> [--lanes <lanes>] <evidence report>...
  bun server/parity/cli.ts traces replay --suite <test file> --test <full test name> [--lane <lane>] [--stack <controller,worker,cli>]
  Lanes: local (default), controller-dials, worker-dials.`;

function recordArgs(args: string[]) {
  const suites: string[] = [];
  let collecting = false;
  let output: string | undefined;
  let runs = 2;
  let lane: Lane = 'local';
  let rawRoot: string | undefined;
  let allowLegacyLaunchSet = false;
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
    } else if (argument === '--from-raw') {
      collecting = false;
      const value = args[++index];
      if (rawRoot || !value || value.startsWith('-')) throw new Error('--from-raw requires one raw capture root');
      rawRoot = resolve(value);
    } else if (argument === '--allow-legacy-launch-set') {
      collecting = false;
      allowLegacyLaunchSet = true;
    } else if (collecting && !argument.startsWith('-')) {
      suites.push(argument);
    } else {
      throw new Error(`Unexpected argument: ${argument}`);
    }
  }
  if (!output || suites.length === 0) throw new Error('Recording traces requires --suite and --out');
  if (allowLegacyLaunchSet && !rawRoot) throw new Error('--allow-legacy-launch-set requires --from-raw');
  return { suites, output: resolve(output), runs, lane, rawRoot, allowLegacyLaunchSet };
}

export { originalLaunchRejection } from './suite-outcomes.js';

type LegacyLaunchDigest = {
  launchLogSha256: string;
  junitSha256: string;
  traceSha256: string;
  manifestSha256?: string;
};

export function matchLegacyLaunchCohorts(lane: Lane, suite: string, samples: readonly LegacyLaunchDigest[]): string[] {
  return legacyLaunchCohorts.filter(cohort => cohort.lane === lane && cohort.suite === suite
    && cohort.samples.length === samples.length
    && cohort.samples.every((expected, index) => {
      const actual = samples[index]!;
      const manifestSha256 = 'manifestSha256' in expected ? expected.manifestSha256 : undefined;
      return expected.launchLogSha256 === actual.launchLogSha256 && expected.junitSha256 === actual.junitSha256
        && expected.traceSha256 === actual.traceSha256 && manifestSha256 === actual.manifestSha256;
    })).map(cohort => cohort.id);
}

async function inspectRetainedSample(directory: string, lane: Lane, allowLegacy: boolean): Promise<{
  trace: string; legacy?: LegacyLaunchDigest;
}> {
  const manifest = await readFile(join(directory, RAW_CAPTURE_PROOF)).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== 'ENOENT') throw error;
    return undefined;
  });
  const proof: unknown = manifest === undefined ? {} : JSON.parse(manifest.toString('utf8'));
  if (!isRecord(proof)) throw new Error(`Invalid capture proof in ${directory}`);
  if (proof.rejection !== undefined) throw new Error(`Rejected original capture in ${directory}: ${proof.rejection}`);
  const keys = ['launchLogSha256', 'junitSha256', 'traceSha256'] as const;
  const hasDigests = keys.some(key => Object.hasOwn(proof, key));
  if (!hasDigests && !allowLegacy) throw new Error(`Missing capture-time proof in ${directory}`);
  const reports = (await readdir(directory, { withFileTypes: true }))
    .filter(entry => entry.isFile() && entry.name.endsWith('.xml'));
  if (reports.length !== 1) throw new Error(`Expected one JUnit report in ${directory}`);
  const junit = join(directory, reports[0]!.name);
  const trace = join(directory, 'trace');
  if (hasDigests) {
    const hash = (value: unknown) => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
    if (!keys.every(key => hash(proof[key]))) throw new Error(`Invalid capture-time digests in ${directory}`);
  }
  const { xml, launchLog, traceFiles, digests } = await readRawCaptureEvidence(trace, junit);
  if (!traceFiles) throw new Error(`No retained JSONL traces in ${trace}`);
  if (hasDigests) {
    for (const key of keys) {
      if (proof[key] !== digests[key]) throw new Error(`Retained capture digest mismatch (${key}) in ${directory}`);
    }
  }
  const failures: JunitFailure[] = [];
  if (!/<\/testsuites>\s*$/.test(xml) || !parseJunit(xml, failures).size || failures.length) {
    throw new Error(`Incomplete or failing original capture in ${directory}`);
  }
  const rejection = originalLaunchRejection(new Set(launchLog.split('\n').filter(Boolean)), lane, directory);
  if (rejection !== undefined) throw new Error(rejection);
  if (hasDigests) return { trace };
  return { trace, legacy: { ...digests, manifestSha256: manifest && createHash('sha256').update(manifest).digest('hex') } };
}

export async function retainedOriginalSample(directory: string, lane: Lane): Promise<string> {
  return (await inspectRetainedSample(directory, lane, false)).trace;
}

export async function retainedOriginalCohort(directories: readonly string[], lane: Lane, suite: string, allowLegacy: boolean): Promise<{
  traces: string[]; legacyIds?: string[];
}> {
  const traces: string[] = [];
  const legacy: LegacyLaunchDigest[] = [];
  for (const directory of directories) {
    const sample = await inspectRetainedSample(directory, lane, allowLegacy);
    traces.push(sample.trace);
    if (sample.legacy) legacy.push(sample.legacy);
  }
  if (!legacy.length) return { traces };
  if (legacy.length !== directories.length) throw new Error('Cannot mix legacy and capture-time launch proof in a cohort');
  const legacyIds = matchLegacyLaunchCohorts(lane, suite, legacy);
  if (!legacyIds.length) throw new Error(`No approved legacy launch cohort for ${lane} ${suite}`);
  return { traces, legacyIds };
}

const LEGACY_LAUNCH_NOTE = 'legacy launch set, no capture-time digest';

async function record(repoRoot: string, args: string[]): Promise<number> {
  const strict = args.includes('--strict');
  // A strict golden adds the client-dependent order to the broadcast projections.
  const broadcastsOnly = args.includes('--broadcasts-only') || strict;
  const { suites, output, runs, lane, rawRoot, allowLegacyLaunchSet } = recordArgs(args.filter(arg => arg !== '--broadcasts-only' && arg !== '--strict'));
  if (rawRoot && !strict) throw new Error('--from-raw requires --strict');
  const cwd = join(repoRoot, 'integration-tests');
  await assertSuiteShell(cwd);
  const pinned = await pinnedBunVersion(repoRoot);
  if (Bun.version !== pinned) throw new Error(`Recording suite traces requires Bun ${pinned}; this is ${Bun.version}`);
  const allExclusions = await readTraceExclusions(repoRoot, lane);
  const exclusions = broadcastsOnly ? broadcastExclusions(allExclusions) : allExclusions;
  const files = await selectSuites(cwd, suites);
  const env = rawRoot ? undefined : suiteEnvironment(repoRoot, lane, ['original', 'original', 'original']);
  let failed = false;
  for (const file of files) {
    const name = `integration-tests/${file}`;
    const directory = rawRoot ? undefined : await mkdtemp(join(tmpdir(), 'garcon-traces-'));
    try {
      const samples: Traces[] = [];
      const restartRefreshFrames: number[] = [];
      let offline: Awaited<ReturnType<typeof retainedOriginalCohort>> | undefined;
      const retained = rawRoot && join(rawRoot, lane, name);
      if (retained) {
        const entries = await readdir(retained, { withFileTypes: true });
        const candidates = entries.filter(entry => entry.isDirectory() && /^original-record-\d+$/.test(entry.name));
        if (candidates.length !== runs) {
          throw new Error(`Expected ${runs} original samples in ${retained}, found ${candidates.length}; specify the captured count with --runs`);
        }
        offline = await retainedOriginalCohort(
          Array.from({ length: runs }, (_, index) => join(retained, `original-record-${index + 1}`)),
          lane, name, allowLegacyLaunchSet,
        );
        if (offline.legacyIds) console.log(`${retained}: ${LEGACY_LAUNCH_NOTE} (${offline.legacyIds.join(', ')})`);
      }
      for (let index = 0; index < runs; index++) {
        let sample: string;
        if (offline) {
          sample = offline.traces[index]!;
        } else {
          sample = join(directory!, String(index));
          const junit = join(directory!, `${index}.xml`);
          const run = await runSuite(cwd, file, junit, { ...env, GARCON_TEST_TRACE_DIR: sample });
          const launches = run.launches ?? new Set<string>();
          const rejection = run.error ?? (run.failures?.length ? run.stderr ?? 'Suite failed during trace recording'
            : originalLaunchRejection(launches, lane, `${lane} recording run ${index + 1}`));
          const kept = await retainRawCapture(lane, name, ['original'], `record-${index + 1}`, sample, junit, rejection);
          if (kept) console.log(`Raw capture kept in ${kept}`);
          if (rejection !== undefined) throw new Error(rejection);
        }
        const excluded: ExcludedFrames = { restartMetadataRefresh: 0 };
        const trace = await readTraces(sample, 'jsonl', broadcastsOnly, excluded, 'original');
        reportLateOriginalFailures(excluded, ` (${lane}, sample ${index + 1})`);
        if (!trace.has(name)) throw new Error(`The client captured no traces in run ${index + 1}`);
        samples.push(trace);
        restartRefreshFrames.push(excluded.restartMetadataRefresh);
      }
      const [first, second, ...rest] = samples;
      if (restartRefreshFrames.some(count => count > 0)) {
        console.log(`Restart metadata refresh frames left out in ${name}, per run: ${restartRefreshFrames.join(', ')}; ${RESTART_METADATA_REFRESH.reason} (not gating).`);
      }
      const declared = exclusions.filter((entry) => entry.suite === name);
      const cohort: [Traces, Traces, ...Traces[]] = [first!, second!, ...rest];
      const recorded = strict ? recordStrictTraces(cohort, declared) : { ...mergeTraces(cohort, declared), unstable: [] };
      const { problems, noise, unstableBroadcasts, golden } = recorded;
      for (const { test, difference } of recorded.unstable) {
        console.log(`UNSTABLE CONTRACT ${lane} ${name} > ${test}: the originals differ at ${difference.path}`,
          JSON.stringify({ expected: difference.expected, actual: difference.actual }));
      }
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
        assertTraceGoldenExclusions(golden, declared);
        const recorded = Object.keys(golden.get(name) ?? {}).length;
        if (recorded === 0 && declared.some(entry => isUnstableOriginal(entry) || 'test' in entry && entry.path === undefined)) {
          await rm(join(output, `${name}.json`), { force: true });
        } else await writeTraces(output, golden);
        const tests = declared.filter((entry) => 'test' in entry && !entry.path).length;
        const paths = declared.filter((entry) => 'test' in entry && entry.path && !isUnstableOriginal(entry)).length;
        const groups = declared.filter(entry => !('test' in entry)).length;
        console.log(`Recorded ${name}: ${recorded} tests, ${noise.length} wildcards, ${tests} tests, ${paths} paths, and ${groups + unstableBroadcasts.length} broadcast groups excluded` +
          (strict ? `, ${Object.values(golden.get(name) ?? {}).filter(isStrictGolden).length} with contract order at projection ${PROJECTION_VERSION}` : '') +
          (offline?.legacyIds ? `; ${LEGACY_LAUNCH_NOTE} (${offline.legacyIds.join(', ')})` : ''));
      }
    } catch (error) {
      console.error(`${name}: ${error instanceof Error ? error.message : String(error)}`);
      failed = true;
    } finally {
      if (directory) await rm(directory, { recursive: true, force: true });
    }
  }
  return failed ? 1 : 0;
}

// Bun matches the pattern against the describe path and the test name joined by single spaces.
export function namedTracePattern(name: string): string {
  return `^${name.replaceAll(' > ', ' ').replace(/[.*+?^\${}()|[\]\\]/g, '\\$&')}$`;
}

function reportLateOriginalFailures(excluded: ExcludedFrames, context = ''): void {
  for (const failure of excluded.lateOriginalFailures ?? []) console.log(formatLateOriginalFailure(failure) + context);
}

function reportMetadataRefresh(excluded: ExcludedFrames): void {
  if (excluded.restartMetadataRefresh) {
    console.log(`Left out ${excluded.restartMetadataRefresh} restart metadata refresh frame(s): ${RESTART_METADATA_REFRESH.reason} (not gating).`);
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
    const excluded = { restartMetadataRefresh: 0 };
    const controller = stack[0] === 'original' && capturedOriginalController(run.launches) ? 'original' : 'rust';
    const actual = (await readTraces(directory, 'jsonl', true, excluded, controller)).get(suite)?.[name];
    if (!actual) throw new Error(`No trace recorded for ${name}.`);
    reportLateOriginalFailures(excluded);
    reportMetadataRefresh(excluded);
    const comparison = compareNamedTrace(fixtures, suite, name, expected, actual, stack[0]);
    if (comparison.stale.length) {
      console.log(`STALE GOLDEN ${suite} > ${name}: recorded with projection ${comparison.stale[0]!.found ?? 'none'}; re-record with ${PROJECTION_VERSION}`);
      return 1;
    }
    for (const observation of comparison.receiveOrder) console.log(formatReceiveOrderObservation(observation));
    for (const count of comparison.freeFrameCounts) console.log(`${count.group} on socket ${count.socket}: expected ${count.expected} frames, got ${count.actual}`);
    for (const count of comparison.republications) console.log(`TRACE RE-PUBLICATION ${count.path}, expected ${count.expected}, got ${count.actual}`);
    for (const count of comparison.acceptedRebuildProgress) {
      console.log(`TRACE SEARCH PROGRESS accepted ${count.accepted} intermediate rebuilding snapshot(s) on socket ${count.socket}`);
    }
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
    if (command === 'action-order') {
      if (operands.length !== 1) throw new Error('Action-order requires one raw trace directory.');
      const traces = await readTraces(operands[0]!, 'jsonl', true);
      let observed = 0;
      for (const [suite, tests] of traces) for (const [test, trace] of Object.entries(tests)) {
        for (const action of traceActionOrder(trace)) {
          observed++;
          const replyAfterTerminal = action.terminals.length
            ? action.terminals.some(terminal => terminal.order < action.reply) : null;
          console.log(JSON.stringify({ suite, test, ...action, replyAfterTerminal }));
        }
      }
      if (!observed) {
        console.error('No parsed HTTP action replies were captured.');
        return 2;
      }
      return 0;
    }
    if (command === 'compare') {
      const { values, positionals: paths } = parseArgs({ args: operands, allowPositionals: true, options: {
        'broadcasts-only': { type: 'boolean' }, lane: { type: 'string' }, controller: { type: 'string' },
      } });
      if (paths.length !== 2) throw new Error('Trace comparison requires a golden directory and a run directory.');
      const broadcastsOnly = values['broadcasts-only'] ?? false;
      const lane = parseLane(values.lane ?? 'local');
      const controller = values.controller ?? 'rust';
      if (controller !== 'original' && controller !== 'rust') throw new Error('--controller must be original or rust');
      const declared = await readTraceExclusions(repoRoot, lane);
      const expected = await readTraces(paths[0]!, 'json', declared);
      const excluded = { restartMetadataRefresh: 0 };
      const actual = await readTraces(paths[1]!, 'jsonl', broadcastsOnly, excluded, controller);
      const known = controller === 'original' ? [] : suiteKnownDifferencesForLane(await readKnownDifferences(repoRoot), lane);
      const exclusions = broadcastsOnly ? broadcastExclusions(declared) : declared;
      if (expected.size === 0 && !exclusions.some(entry => isUnstableOriginal(entry) && actual.has(entry.suite))) {
        throw new Error('No golden traces found');
      }
      const { total, problems, receiveOrder, freeFrameCounts, republications, acceptedRebuildProgress, stale, excludedBroadcasts, excludedTests, excludedPaths, unstableOriginal } = compareTraces(expected, actual,
        broadcastsOnly ? known.filter(entry => isSuiteTracePath(entry.path)) : known,
        exclusions, await readSearchRebuildProgress(repoRoot, lane));
      for (const entry of stale) {
        console.log(`STALE GOLDEN ${lane} ${entry.suite} > ${entry.test}: recorded with projection ${entry.found ?? 'none'}; re-record with ${PROJECTION_VERSION}`);
      }
      console.log(`Matched ${total - problems.length}/${total} traced tests` + (stale.length ? `, ${stale.length} stale golden(s) not compared` : ''));
      for (const entry of unstableOriginal) console.log(`UNSTABLE ORIGINAL ${lane} ${entry.suite} > ${entry.test}: ${entry.reason}`);
      reportLateOriginalFailures(excluded);
      reportMetadataRefresh(excluded);
      if (excludedBroadcasts || excludedTests || excludedPaths) {
        console.log(`Excluded as unstable: ${excludedTests} tests, ${excludedPaths} paths, ${excludedBroadcasts} broadcast groups`);
      }
      for (const observation of receiveOrder) {
        console.log(`${observation.suite} > ${observation.test}: ${formatReceiveOrderObservation(observation)}`);
      }
      for (const count of freeFrameCounts) {
        console.log(`${count.suite} > ${count.test}: ${count.group} on socket ${count.socket}, expected ${count.expected} frames, got ${count.actual}`);
      }
      for (const count of republications) {
        console.log(`TRACE RE-PUBLICATION ${count.suite} :: ${count.test}: ${count.path}, expected ${count.expected}, got ${count.actual}`);
      }
      for (const count of acceptedRebuildProgress) {
        console.log(`TRACE SEARCH PROGRESS ${count.suite} :: ${count.test}: accepted ${count.accepted} intermediate rebuilding snapshot(s) on socket ${count.socket}`);
      }
      if (problems.length) console.log(formatTraceDifferences(problems));
      return problems.length || stale.length ? 1 : 0;
    }
    if (command === 'coverage') {
      const { values, positionals } = parseArgs({ args: operands, allowPositionals: true, options: {
        lane: { type: 'string' }, junit: { type: 'string', multiple: true },
      } });
      if (positionals.length !== 1 || !values.junit?.length) throw new Error('Trace coverage requires --junit and one capture directory.');
      const backend = process.env.GARCON_TEST_EXECUTION_BACKEND ?? 'in-process';
      const lane = parseLane(values.lane ?? Object.entries(laneBackends).find(([, value]) => value === backend)?.[0] ?? backend);
      const ran = new Set<string>();
      for (const report of values.junit) for (const suite of suitesThatRan(parseJunit(await readFile(report, 'utf8')))) ran.add(suite);
      if (!ran.size) throw new Error('No test ran in the JUnit reports.');
      const captured = await readTraces(positionals[0]!, 'jsonl', true, { restartMetadataRefresh: 0 }, 'original');
      const fixtures = await loadSuiteTraces(repoRoot, lane);
      const files = [...ran].map(suite => suite.slice('integration-tests/'.length));
      const gaps = traceCoverageGaps(fixtures, captured, ran, await originalOnlyByFile(repoRoot, files));
      for (const { suite, test, gap } of gaps) console.log(`TRACE COVERAGE GAP ${lane} ${suite} :: ${test}: ${gap}`);
      const titles = [...captured.values()].reduce((count, tests) => count + Object.keys(tests).length, 0);
      console.log(`Trace coverage on ${lane}: ${ran.size} suites ran, ${titles} titles captured, ${gaps.length} gaps`);
      return gaps.length ? 1 : 0;
    }
    if (command === 'evidence-files') {
      const { values } = parseArgs({ args: operands, options: { lane: { type: 'string' } } });
      if (!values.lane) throw new Error('Evidence file selection requires --lane.');
      const lane = parseLane(values.lane);
      const cwd = join(repoRoot, 'integration-tests');
      const ordinary = new Set(selectServerSuites(scanServerSuiteFiles(cwd), laneBackends[lane]));
      const fixtures = await loadSuiteTraces(repoRoot, lane);
      const strict = [...(fixtures?.goldens ?? [])].flatMap(([suite, titles]) =>
        Object.values(titles).some(isStrictGolden) ? [suite] : []);
      const added = strict.length ? (await selectSuites(cwd, strict)).filter(file => !ordinary.has(file)) : [];
      for (const file of added) console.error(`EVIDENCE FILE ADDED ${lane} ${file}`);
      console.log([...ordinary, ...added].sort().join('\n'));
      return 0;
    }
    if (command === 'evidence-census') {
      const { values, positionals: reports } = parseArgs({ args: operands, allowPositionals: true, options: {
        commit: { type: 'string' }, lanes: { type: 'string' },
      } });
      const lanes = [...new Set((values.lanes?.split(',') ?? Object.keys(laneBackends)).map(parseLane))];
      const census = await originalTraceCensus(repoRoot, values.commit ?? '', lanes, reports);
      console.log(census.lines.join('\n'));
      return census.complete ? 0 : 1;
    }
    console.log(TRACES_USAGE);
    return command === '--help' || command === '-h' ? 0 : 2;
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    return 2;
  }
}

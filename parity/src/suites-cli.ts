import { constants } from 'node:fs';
import { access, mkdir, mkdtemp, readFile, rm, stat } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { isAbsolute, join, relative, resolve, sep } from 'node:path';
import { parseArgs } from 'node:util';
import { SERVER_SUITE_TIMEOUT_MS, withServerSuiteLane } from '../../integration-tests/support/server-suite-lane.js';
import { SUITE_STRAY_LOG } from '../../integration-tests/support/fixture-strays.js';
import { SUITE_LAUNCH_LOG } from '../../integration-tests/support/suite-launch-evidence.js';
import { parseJunit, type JunitFailure } from '../compare-junit.js';
import fixtureOnlySuites from '../suite-fixture-only.json';
import nativeCounterparts from '../suite-native-counterparts.json';
import originalOnlyTests from '../suite-original-only.json';
import { bunCheck, pinnedBunVersion } from './bun-version.js';
import { prepareEvidenceAttempt, retainSuiteEvidence, writeSuiteReport } from './suite-evidence.js';
import { originalTraceEvidence } from './suite-evidence-census.js';
import { formatSearchRebuildProgress } from './search-rebuild-progress.js';
import { laneBackends, parseLane, type Lane } from './suite-lanes.js';
import { assertSuiteShell, suitePath } from './suite-shell.js';
import { capturedOriginalController, compareSuite, originalLaunchRejection, originalOnlyKey, stackEvidence, suiteFailures, traceCaptureOutcomes, type OriginalOnlyTest, type SuiteRun } from './suite-outcomes.js';
import { compareSuiteTrace, hasSuiteTrace, loadSuiteTraces, originalOnlyTraceStatus, trackTraceRegressions } from './suite-trace-check.js';
import { PROJECTION_VERSION } from './chat-order.js';
import { formatLateOriginalFailure, formatReceiveOrderObservation, retainRawCapture, readTraces, type ExcludedFrames } from './traces.js';
import { RESTART_METADATA_REFRESH } from './trace-unstable.js';

type Implementation = 'original' | 'rust';
type Stack = [controller: Implementation, worker: Implementation, cli: Implementation];
const testFile = /\.(?:test|spec)\.[cm]?[jt]sx?$/;

export const SUITES_USAGE = `  bun parity/cli.ts suites --left <controller,worker,cli> --right <controller,worker,cli>
      --lanes <local,controller-dials,worker-dials> [--files-from <path>] [--report <path>]
      [--evidence <full commit SHA>] [--require-traces] [--allow-fixture-only] <files, directories or globs>...
      Each stack component is original or rust. Paths are relative to integration-tests/ or the repository root.
      --allow-fixture-only accepts declared support suites only when neither side launches or has trace fixtures.
      Retry an existing evidence report with --rerun-test <test name> --rerun-cause <cause>.`;

export function parseStack(value: string): Stack {
  const [controller, worker, cli, ...extra] = value.split(',');
  const valid = (component: string | undefined): component is Implementation => component === 'original' || component === 'rust';
  if (extra.length || !valid(controller) || !valid(worker) || !valid(cli)) {
    throw new Error(`Invalid stack ${JSON.stringify(value)}; expected three original/rust values in controller,worker,cli order.`);
  }
  return [controller, worker, cli];
}

function parseLanes(value: string): Lane[] {
  return [...new Set(value.split(','))].map(parseLane);
}

export function suiteEnvironment(repoRoot: string, lane: Lane, [controller, worker, cli]: Stack, inherited = process.env) {
  const env = { ...inherited };
  const target = resolve(repoRoot, inherited.CARGO_TARGET_DIR ?? 'target');
  const binary = (override: string | undefined, name: string) => override
    ? resolve(repoRoot, override)
    : join(target, 'release', process.platform === 'win32' ? `${name}.exe` : name);
  env.GARCON_TEST_EXECUTION_BACKEND = laneBackends[lane];
  env.GARCON_TEST_CONTROLLER = controller;
  env.GARCON_TEST_WORKER = worker;
  env.GARCON_TEST_CLI = cli;
  if (controller === 'rust') env.GARCON_TEST_RUST_CONTROLLER_BINARY = binary(inherited.GARCON_TEST_RUST_CONTROLLER_BINARY, 'garcon-server');
  if (worker === 'rust') {
    if (inherited.GARCON_TEST_RUST_COMBINED_BINARY) {
      env.GARCON_TEST_RUST_COMBINED_BINARY = resolve(repoRoot, inherited.GARCON_TEST_RUST_COMBINED_BINARY);
    } else {
      env.GARCON_TEST_RUST_EXECUTOR_BINARY = binary(inherited.GARCON_TEST_RUST_EXECUTOR_BINARY, 'garcon-executor');
    }
  }
  if (cli === 'rust') env.GARCON_TEST_RUST_CLI_BINARY = binary(inherited.GARCON_TEST_RUST_CLI_BINARY, 'garcon-cli');
  else delete env.GARCON_TEST_RUST_CLI_BINARY;
  return env;
}

async function checkBinaries(stack: Stack, environment: ReturnType<typeof suiteEnvironment>) {
  const workerVariable = environment.GARCON_TEST_RUST_COMBINED_BINARY ? 'GARCON_TEST_RUST_COMBINED_BINARY' : 'GARCON_TEST_RUST_EXECUTOR_BINARY';
  const variables = ['GARCON_TEST_RUST_CONTROLLER_BINARY', workerVariable, 'GARCON_TEST_RUST_CLI_BINARY'] as const;
  for (const [index, variable] of variables.entries()) {
    const binary = environment[variable];
    if (stack[index] === 'rust' && binary) {
      await access(binary, constants.X_OK).catch(() => {
        throw new Error(`No executable for ${variable} at ${binary}; build the release binary or set the override.`);
      });
    }
  }
}

function inside(root: string, path: string): string {
  const name = relative(root, resolve(root, path));
  if (isAbsolute(name) || name === '..' || name.startsWith(`..${sep}`)) throw new Error(`Path outside ${root}: ${path}`);
  return name.split(sep).join('/');
}

export async function selectSuites(cwd: string, selectors: readonly string[]): Promise<string[]> {
  const files = new Set<string>();
  if (selectors.length === 0) throw new Error('Supply at least one suite file, directory or glob.');
  for (const selector of selectors) {
    const pattern = inside(cwd, selector.replace(/^(?:\.\/)?integration-tests\//, ''));
    const info = await stat(resolve(cwd, pattern)).catch((error: NodeJS.ErrnoException) => {
      if (error.code !== 'ENOENT' && error.code !== 'ENOTDIR') throw error;
    });
    const matches = info?.isFile() ? [pattern] : new Bun.Glob(info?.isDirectory() ? join(pattern, '**', '*') : pattern)
      .scanSync({ cwd, onlyFiles: true });
    let found = false;
    for (const file of matches) {
      const name = inside(cwd, file);
      if (!testFile.test(name)) continue;
      found = true;
      files.add(name);
    }
    if (!found) throw new Error(`No suite files match ${JSON.stringify(selector)}.`);
  }
  return [...files].sort();
}

export async function runSuite(
  cwd: string, file: string, xml: string, env: NodeJS.ProcessEnv, withLane = withServerSuiteLane,
  testNamePattern?: string,
): Promise<SuiteRun> {
  const launchLog = `${xml}.launches`;
  const strayLog = `${xml}.strays`;
  await Promise.all([rm(xml, { force: true }), rm(launchLog, { force: true }), rm(strayLog, { force: true })]);
  const isServer = file.startsWith('tests/server/');
  const timeout = isServer ? SERVER_SUITE_TIMEOUT_MS : file.startsWith('tests/e2e/') ? 60_000 : 120_000;
  const run = async (prepared: NodeJS.ProcessEnv) => {
    const path = suitePath(cwd, prepared.PATH);
    const child = Bun.spawn([process.execPath, 'test', '--max-concurrency=1', `--timeout=${timeout}`,
      '--reporter=junit', `--reporter-outfile=${xml}`, ...(testNamePattern ? ['--test-name-pattern', testNamePattern] : []), resolve(cwd, file)],
    { cwd, env: { ...prepared, PATH: path, [SUITE_LAUNCH_LOG]: launchLog, [SUITE_STRAY_LOG]: strayLog },
      stdin: 'ignore', stdout: 'ignore', stderr: 'pipe' });
    return Promise.all([child.exited, new Response(child.stderr).text()]);
  };
  const [exit, stderr] = isServer ? await withLane([file], env, run) : await run(env);
  const read = (path: string) => readFile(path, 'utf8').catch((error: NodeJS.ErrnoException) => {
    if (error.code === 'ENOENT') return '';
    throw error;
  });
  const [raw, logged, strayed] = await Promise.all([read(xml), read(launchLog), read(strayLog)]);
  const failures: JunitFailure[] = [];
  const outcomes = parseJunit(raw, failures);
  const launches = new Set(logged.split('\n').filter(Boolean));
  const strays = strayed.split('\n').filter(Boolean);
  const failed = failures.length > 0;
  const result = { outcomes, launches, failures, ...(strays.length > 0 ? { strays } : {}) };
  if (outcomes.size === 0 || !/<\/testsuites>\s*$/.test(raw) || exit !== (failed ? 1 : 0)) {
    const diagnostic = stderr.trim().split('\n').slice(-8).join(' ').slice(-1500);
    return { ...result, stderr, error: `Incomplete test run (exit ${exit}): ${diagnostic}` };
  }
  return failed ? { ...result, stderr } : result;
}

export async function originalOnlyByFile(repoRoot: string, files: readonly string[]) {
  const entries: readonly OriginalOnlyTest[] = originalOnlyTests;
  const byFile = new Map<string, OriginalOnlyTest[]>();
  const keys = new Set<string>();
  for (const entry of entries) {
    const key = originalOnlyKey(entry);
    if (keys.has(key) || !entry.name.trim() || !entry.reason.trim() || !entry.nativeCounterpart.trim()
      || !Number.isSafeInteger(entry.occurrences ?? 1) || (entry.occurrences ?? 1) < 1) {
      throw new Error(`Invalid or duplicate original-only entry: ${key}.`);
    }
    keys.add(key);
    if (!files.includes(entry.file)) continue;
    const counterpart = resolve(repoRoot, inside(repoRoot, entry.nativeCounterpart));
    if (!(await stat(counterpart)).isFile()) throw new Error(`Not a native test file: ${entry.nativeCounterpart}.`);
    const group = byFile.get(entry.file) ?? [];
    group.push(entry);
    byFile.set(entry.file, group);
  }
  return byFile;
}

export async function suitesCli(args: string[], repoRoot: string): Promise<number> {
  try {
    const { values, positionals } = parseArgs({ args, allowPositionals: true, options: {
      left: { type: 'string' }, right: { type: 'string' }, lanes: { type: 'string' },
      'files-from': { type: 'string', multiple: true }, report: { type: 'string' }, evidence: { type: 'string' },
      'rerun-test': { type: 'string' }, 'rerun-cause': { type: 'string' },
      'require-traces': { type: 'boolean' },
      'allow-fixture-only': { type: 'boolean' },
      help: { type: 'boolean', short: 'h' },
    } });
    if (values.help) { console.log(SUITES_USAGE); return 0; }
    if (!values.left || !values.right || !values.lanes) throw new Error('--left, --right and --lanes are required.');
    let rerun;
    if (values['rerun-test'] !== undefined || values['rerun-cause'] !== undefined) {
      const test = values['rerun-test']?.trim();
      const cause = values['rerun-cause']?.trim();
      if (!values.evidence || !test || !cause || /[\r\n]/.test(test + cause)) {
        throw new Error('A rerun requires --evidence, a nonempty --rerun-test, and a nonempty --rerun-cause on one line each.');
      }
      rerun = { test, cause };
    }
    const left = parseStack(values.left);
    const right = parseStack(values.right);
    const selectedLanes = parseLanes(values.lanes);
    const cwd = join(repoRoot, 'integration-tests');
    if (values.evidence !== undefined) await assertSuiteShell(cwd);
    const selectors = [...positionals];
    for (const list of values['files-from'] ?? []) {
      selectors.push(...(await readFile(resolve(repoRoot, list), 'utf8')).split(/\r?\n/)
        .map((line) => line.trim()).filter((line) => line && !line.startsWith('#')));
    }
    const files = await selectSuites(cwd, selectors);
    const laneTraces = new Map<Lane, Awaited<ReturnType<typeof loadSuiteTraces>>>();
    for (const lane of selectedLanes) {
      const traces = await loadSuiteTraces(repoRoot, lane);
      if (values['require-traces']) {
        const missing = files.filter(file => !hasSuiteTrace(traces, `integration-tests/${file}`));
        if (missing.length) throw new Error(`Missing golden traces in ${lane}: ${missing.join(', ')}.`);
      }
      laneTraces.set(lane, traces);
    }
    const originalSide = left[0] === right[0] ? undefined : left[0] === 'original' ? 'left' : 'right';
    const originalOnly = await originalOnlyByFile(repoRoot, files);
    const counterparts: Readonly<Record<string, string>> = nativeCounterparts;
    const fixtureOnly: Readonly<Record<string, string>> = values['allow-fixture-only'] ? fixtureOnlySuites : {};
    for (const file of files) {
      const path = counterparts[file];
      if (path && !(await stat(resolve(repoRoot, inside(repoRoot, path)))).isFile()) {
        throw new Error(`Not a native counterpart file: ${path}.`);
      }
    }
    await checkBinaries(left, suiteEnvironment(repoRoot, selectedLanes[0], left));
    await checkBinaries(right, suiteEnvironment(repoRoot, selectedLanes[0], right));
    const bun = bunCheck('replay', Bun.version, await pinnedBunVersion(repoRoot), false);
    if (bun.warning) console.error(`warning: ${bun.warning}`);
    const evidence = values.evidence === undefined ? undefined : await prepareEvidenceAttempt(repoRoot, values.evidence, values.report, rerun);
    const directory = await mkdtemp(join(tmpdir(), 'garcon-suite-parity-'));
    const rows = [];
    const details = [];
    let different = false;
    try {
      for (const lane of selectedLanes) {
        const traces = laneTraces.get(lane);
        const counters = {
          equal: 0, differing: 0, 'partial-stack': 0, 'original-only': 0, 'failed-in-both': 0, 'skipped-in-both': 0, 'in-process': 0,
          originalOnlyTests: 0, failedBoth: 0, skippedBoth: 0, traced: 0, traceDifferences: 0, openTraces: 0, staleGoldens: 0,
          'trace-regression': 0, 'unstable-original': 0, unstableOriginalTraces: 0, 'stale-golden': 0,
        };
        const leftEnv = suiteEnvironment(repoRoot, lane, left);
        const rightEnv = suiteEnvironment(repoRoot, lane, right);
        for (const file of files) {
          const suiteDirectory = join(directory, lane, file);
          await mkdir(suiteDirectory, { recursive: true });
          const xml = { left: join(suiteDirectory, 'left.xml'), right: join(suiteDirectory, 'right.xml') };
          const suite = `integration-tests/${file}`;
          const location = `${lane} ${suite}`;
          const tests = originalOnly.get(file);
          let traceFailed = false;
          let outdated = false;
          let traceRegression = false;
          const restartRefreshFrames = { left: 0, right: 0 };
          const unstableOriginal = new Map<string, string>();
          const reportedBothSides = new Set<string>();
          const run = async (side: 'left' | 'right', stack: Stack, env: NodeJS.ProcessEnv): Promise<SuiteRun> => {
            if (!hasSuiteTrace(traces, suite)) return runSuite(cwd, file, xml[side], env);
            const traceDir = join(directory, 'trace');
            await rm(traceDir, { recursive: true, force: true });
            await mkdir(traceDir);
            const result = await runSuite(cwd, file, xml[side], { ...env, GARCON_TEST_TRACE_DIR: traceDir });
            const proof = traceCaptureOutcomes(result, originalSide && side !== originalSide ? tests : undefined);
            const kept = await retainRawCapture(lane, suite, stack, `compare-${side}`, traceDir, xml[side],
              proof.rejection, { allowEmpty: proof.allOriginalOnly });
            if (kept) details.push(`TRACE CAPTURE KEPT ${location} (${side}): ${kept}`);
            const excluded: ExcludedFrames = { restartMetadataRefresh: 0 };
            const controller = stack[0] === 'original' && capturedOriginalController(result.launches) ? 'original' : 'rust';
            const actual = await readTraces(traceDir, 'jsonl', true, excluded, controller);
            for (const failure of excluded.lateOriginalFailures ?? []) {
              details.push(`${formatLateOriginalFailure(failure)} (${lane}, ${side})`);
            }
            restartRefreshFrames[side] = excluded.restartMetadataRefresh;
            const comparison = compareSuiteTrace(suite, traces, actual, stack[0], tests);
            if (evidence && stack.every(part => part === 'original')) {
              const passed = !result.error && !result.failures?.length
                && !originalLaunchRejection(result.launches ?? new Set(), lane, location);
              const receipt = originalTraceEvidence(lane, suite, side, traces.goldens.get(suite) ?? {},
                actual.get(suite) ?? {}, comparison.problems, passed);
              if (receipt) details.push(receipt);
            }
            for (const { test, nativeCounterpart, bothSides } of comparison.notCompared) {
              if (bothSides && reportedBothSides.has(test)) continue;
              if (bothSides) reportedBothSides.add(test);
              details.push(`TRACE NOT COMPARED ${location} :: ${test} (${bothSides ? 'both sides' : side}): ${originalOnlyTraceStatus(nativeCounterpart)}`);
            }
            for (const observation of comparison.receiveOrder) {
              details.push(`TRACE RECEIVE ORDER ${lane} ${observation.suite} :: ${observation.test} (${side}): ${formatReceiveOrderObservation(observation)}`);
            }
            for (const count of comparison.freeFrameCounts) {
              details.push(`TRACE FREE FRAME COUNT ${lane} ${count.suite} :: ${count.test} (${side}): ${count.group} socket ${count.socket}, expected ${count.expected}, got ${count.actual}`);
            }
            for (const count of comparison.republications) {
              details.push(`TRACE RE-PUBLICATION ${lane} ${count.suite} :: ${count.test} (${side}): ${count.path}, expected ${count.expected}, got ${count.actual}`);
            }
            for (const count of comparison.acceptedRebuildProgress) {
              details.push(formatSearchRebuildProgress(count, `${lane} (${side}) `));
            }
            for (const entry of comparison.stale) {
              details.push(`TRACE STALE GOLDEN ${lane} ${entry.suite} :: ${entry.test} (${side}): golden recorded with projection ${entry.found ?? 'none'}, re-record with ${PROJECTION_VERSION}`);
            }
            for (const entry of comparison.unstableOriginal) unstableOriginal.set(entry.test, entry.reason);
            const tracked = trackTraceRegressions(comparison, suite, traces, stack[0]);
            counters.traced += comparison.total;
            counters.traceDifferences += tracked.unexpected.length + tracked.stale.length;
            counters.openTraces += tracked.open.length + tracked.intermittentMatches.length;
            counters.staleGoldens += comparison.stale.length;
            outdated ||= comparison.stale.length > 0;
            traceFailed ||= tracked.unexpected.length > 0 || tracked.stale.length > 0;
            traceRegression ||= tracked.open.length > 0 || tracked.intermittentMatches.length > 0;
            const open = new Set(tracked.open);
            const moved = new Set(tracked.moved);
            for (const problem of comparison.problems) {
              const { suite: tracedSuite, test, difference } = problem;
              const category = moved.has(problem) ? 'MOVED TRACE REGRESSION' : open.has(problem) ? 'OPEN TRACE REGRESSION' : 'TRACE DIFFERS';
              details.push(`${category} ${lane} ${tracedSuite} :: ${test} (${side}) ${difference.path}: expected ${difference.expected}, got ${difference.actual}`);
            }
            for (const entry of tracked.stale) {
              details.push(`STALE TRACE REGRESSION ${location} :: ${entry.test} (${side}): remove the listed divergence at ${entry.path}`);
            }
            for (const entry of tracked.intermittentMatches) {
              details.push(`INTERMITTENT TRACE REGRESSION ${location} :: ${entry.test} (${side}): matched this run; listed divergence at ${entry.path}`);
            }
            const { excludedTests, excludedPaths, excludedBroadcasts } = comparison;
            if (excludedTests || excludedPaths || excludedBroadcasts) {
              details.push(`TRACE EXCLUSIONS ${location} (${side}): ${excludedTests} test(s), ${excludedPaths} path(s), ${excludedBroadcasts} broadcast group(s)`);
            }
            return result;
          };
          const before = await run('left', left, leftEnv);
          const after = await run('right', right, rightEnv);
          const fixtureReason = fixtureOnly[file];
          const hasLaunch = !!(before.launches?.size || after.launches?.size);
          if (fixtureReason && (hasLaunch || hasSuiteTrace(traces, suite))) {
            details.push(`ERROR ${location}: fixture-only declaration is invalid for a suite with launches or trace fixtures.`);
            different = true;
          }
          if (restartRefreshFrames.left || restartRefreshFrames.right) {
            details.push(`TRACE EXCLUSION ${location}: restart metadata refresh, left ${restartRefreshFrames.left}, right ${restartRefreshFrames.right}; ${RESTART_METADATA_REFRESH.reason} (not gating).`);
          }
          counters.unstableOriginalTraces += unstableOriginal.size;
          for (const [test, reason] of unstableOriginal) details.push(`UNSTABLE ORIGINAL ${location} :: ${test}: ${reason}`);
          const { exercised, required, paired, missing, coverage } = stackEvidence(before, after, left, right);
          const result = compareSuite(before, after, originalSide && tests ? { side: originalSide, tests } : undefined,
            coverage);
          for (const [side, sideRun] of [['left', before], ['right', after]] as const) {
            if (sideRun.strays?.length) {
              details.push(`STRAYS ${location} (${side}): ${sideRun.strays.length}: ${sideRun.strays[0]}`);
            }
          }
          details.push(`STACK EVIDENCE ${location}: paired=${paired.join(',') || 'none'}; missing changed=${missing.join(',') || 'none'}; required changed=${required.join(',') || 'none'}; left=${exercised.left.join(',') || 'none'}; right=${exercised.right.join(',') || 'none'}`);
          // A stale golden is neither a match nor a difference: the file is listed for re-recording.
          const status = outdated ? 'stale-golden' : traceFailed ? 'differing' : result.status !== 'equal' ? result.status
            : traceRegression ? 'trace-regression' : unstableOriginal.size ? 'unstable-original' : 'equal';
          counters[status]++;
          counters.originalOnlyTests += result.originalOnly.length;
          counters.failedBoth += result.failedBoth.length;
          counters.skippedBoth += result.skippedBoth.length;
          for (const { test, expected, actual } of result.differences) details.push(`DIFFERS ${location} :: ${test}: left=${expected}, right=${actual}`);
          for (const error of result.errors) details.push(`ERROR ${location}: ${error}`);
          for (const entry of result.originalOnly) details.push(`ORIGINAL ONLY ${location} :: ${entry.name}: original=pass, native=${entry.outcome}. ${entry.reason} Native: ${entry.nativeCounterpart}`);
          for (const test of result.failedBoth) details.push(`FAILED BOTH ${location} :: ${test}`);
          for (const [side, run, peer] of [['left', before, after], ['right', after, before]] as const) {
            for (const { test, text } of suiteFailures(run, peer)) {
              const excerpt = text.split(/\r?\n/).map(line => line.trim()).filter(Boolean).slice(0, 4)
                .map(line => line.slice(0, 400)).join(' | ');
              if (excerpt) details.push(`ASSERTION ${location} :: ${test} (${side}): ${excerpt}`);
            }
          }
          if (evidence) {
            const raw = await retainSuiteEvidence(evidence, lane, file, {
              left: { xml: xml.left, stderr: before.stderr },
              right: { xml: xml.right, stderr: after.stderr },
            });
            details.push(`RAW ${location}: ${raw}`);
          }
          for (const test of result.skippedBoth) details.push(`SKIPPED BOTH ${location} :: ${test}`);
          if (result.inProcess) {
            const counterpart = counterparts[file];
            if (fixtureReason && !hasLaunch) {
              details.push(`FIXTURE ONLY ${location}: ${fixtureReason}`);
            } else {
              const classification = hasLaunch ? 'NO PAIRED LAUNCH' : 'IN-PROCESS (TypeScript only)';
              details.push(`${classification} ${location}: no paired launch of a compared component. Native: ${counterpart ?? 'none'}`);
              if (!counterpart) different = true;
            }
          }
        }
        different ||= counters.differing > 0 || counters.failedBoth > 0 || counters['partial-stack'] > 0 || counters['stale-golden'] > 0;
        rows.push(`| ${lane} | ${counters.equal} | ${counters.differing} | ${counters['failed-in-both']} | ${counters['skipped-in-both']} | ${counters['partial-stack']} | ${counters['in-process']} | ${counters['original-only']} | ${counters.originalOnlyTests} | ${counters.failedBoth} | ${counters.skippedBoth} | ${counters.traced} | ${counters['trace-regression']} | ${counters.openTraces} | ${counters.traceDifferences} | ${counters['unstable-original']} | ${counters.unstableOriginalTraces} | ${counters['stale-golden']} | ${counters.staleGoldens} |`);
      }
    } finally {
      await rm(directory, { recursive: true, force: true });
    }
    const report = [`Stacks (controller, worker, CLI): left=${left.join(',')}; right=${right.join(',')}. Bun ${Bun.version}.`,
      '',
      '| Lane | Equal files | Differing files | Files failed in both | Files skipped in both | Partial stack files | Files with no compared launch | Original-only files | Original-only tests | Tests failed in both | Tests skipped in both | Traced tests | Files with open trace regressions | Open trace regressions | New or stale trace regressions | Files classified unstable-original | Unstable original trace titles | Files with stale goldens | Stale golden titles |',
      '| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |', ...rows, '', ...details].join('\n').trimEnd() + '\n';
    await writeSuiteReport(repoRoot, report, selectors, values.report, evidence);
    console.log(report.trimEnd());
    return different ? 1 : 0;
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    return 2;
  }
}

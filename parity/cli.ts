#!/usr/bin/env bun
// Records the TypeScript controller's observable HTTP and WebSocket behavior
// and replays it against the original or native build, following rust-anything's record/replay
// model. See docs/rust/README.md.

import { open, readFile, realpath, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { bunCheck, pinnedBunVersion } from './src/bun-version.js';
import { parseRemovalSpec } from './src/check-recording-field-removal.js';
import { commandBuild, originalBuild, type ServerBuild } from './src/environment.js';
import { mergeRuns, readGolden, writeGolden } from './src/golden.js';
import { readKnownDifferences, scenarioKnownDifferencesForBuild } from './src/known-differences.js';
import { compareScenario, renderReport, replayPassed, replaySummary, type ScenarioResult } from './src/report.js';
import { runScenario } from './src/runner.js';
import { loadScenarios } from './src/scenario.js';
import type { SettingsHeadLengths } from './src/settings-head-lengths.js';
import { suitesCli, SUITES_USAGE } from './src/suites-cli.js';
import { unitCli, UNIT_USAGE } from './src/unit/cli.js';
import { tracesCli, TRACES_USAGE } from './src/traces-cli.js';
import { isObject } from './src/wildcard.js';

const repoRoot = resolve(import.meta.dir, '..');

const usage = `Usage:
  bun parity/cli.ts record [--scenario <name>] [--any-bun]
  bun parity/cli.ts replay [--build "<native command>"] [--scenario <name>] [--report <path>] [--http-jsonl <path> [--http-shape <path>]] [--reload-jsonl <path>]
  bun parity/cli.ts unit record <module.ts> --tests <test file>... [--inputs <file.jsonl>] [--guard <function>:<argument index>=<guard>]... [--json <function>:<argument index>]... [--instances] [--any-bun] --out <dir>
  bun parity/cli.ts unit replay <dir>

record   Runs the original twice per scenario and writes parity/golden/.
         It runs only on the Bun the repository pins (ADR-026), unless
         --any-bun is given.
replay   Runs the original, or the native controller with --build, against
         the recordings. Native replay always applies native approvals.
         Writes a report with --report (partial if replay aborts) and fails
         on any remaining mismatch.
         It warns on another Bun.

Suite traces (ADR-020):
${TRACES_USAGE}

Suite outcome comparison:
${SUITES_USAGE}

Unit cases (ADR-020):
${UNIT_USAGE.split('\n').slice(1).join('\n')}`;

async function record(scenarioName: string | undefined): Promise<void> {
  const build = originalBuild();
  for (const scenario of await loadScenarios(repoRoot, scenarioName)) {
    const first = await runScenario(repoRoot, build, scenario);
    const second = await runScenario(repoRoot, build, scenario);
    const golden = mergeRuns(scenario, first, second);
    await writeGolden(repoRoot, golden);
    const noisy = golden.cases.filter((entry) => entry.noise.length > 0);
    console.log(`recorded ${scenario.name}: ${golden.cases.length} cases`);
    for (const entry of noisy) console.log(`  noise in ${entry.name}: ${entry.noise.join(', ')}`);
  }
}

async function replay(build: ServerBuild, scenarioName: string | undefined, reportPath: string | undefined,
  httpPath: string | undefined, headLengths: SettingsHeadLengths | undefined, reloadPath: string | undefined): Promise<boolean> {
  const results: ScenarioResult[] = [];
  try {
    const known = build.label === 'native'
      ? scenarioKnownDifferencesForBuild(await readKnownDifferences(repoRoot), build.label) : [];
    const scenarios = await loadScenarios(repoRoot, scenarioName);
    if (!scenarioName) {
      const names = new Set(scenarios.map((scenario) => scenario.name));
      const stale = known.find((entry) => !names.has(entry.name));
      if (stale) throw new Error(`Stale known difference for unknown scenario ${stale.name}`);
    }
    await using http = httpPath ? await open(resolve(repoRoot, httpPath), 'wx', 0o600) : undefined;
    await using reload = reloadPath ? await open(resolve(repoRoot, reloadPath), 'wx', 0o600) : undefined;
    for (const scenario of scenarios) {
      const golden = await readGolden(repoRoot, scenario.name);
      const witnessHeads = new Set(headLengths?.cases.filter(entry => entry.scenario === scenario.name).map(entry => entry.case));
      const runs = golden ? await runScenario(repoRoot, build, scenario, witnessHeads, reload ? async (step, evidence) => {
        await reload.writeFile(JSON.stringify({ scenario: scenario.name, step, ...evidence }) + '\n');
      } : undefined) : [];
      if (http) {
        const rows = runs.filter(({ capture }) => isObject(capture) && isObject(capture.request) && Object.hasOwn(capture, 'body'));
        await http.writeFile(rows.map(({ name, capture, headLengthEvidence }) =>
          JSON.stringify({ scenario: scenario.name, case: name, value: capture, headLengthEvidence }) + '\n').join(''));
      }
      results.push(compareScenario(golden, runs, scenario.name, known));
    }
  } catch (error) {
    if (reportPath) {
      const reason = error instanceof Error ? error.message : String(error);
      await writeFile(resolve(repoRoot, reportPath), renderReport(build.label, results, reason))
        .catch((writeError: unknown) => console.error('Could not write the incomplete replay report:', writeError));
    }
    throw error;
  }
  const report = renderReport(build.label, results);
  if (reportPath) await writeFile(resolve(repoRoot, reportPath), report);
  console.log(replaySummary(results, report));
  return replayPassed(results);
}

const args = Bun.argv.slice(2);
if (args[0] === 'unit') process.exit(await unitCli(args.slice(1), repoRoot));
if (args[0] === 'traces') process.exit(await tracesCli(args.slice(1), repoRoot));
if (args[0] === 'suites') process.exit(await suitesCli(args.slice(1), repoRoot));

const { positionals, values } = parseArgs({
  args,
  allowPositionals: true,
  options: {
    scenario: { type: 'string' },
    build: { type: 'string' },
    report: { type: 'string' },
    'http-jsonl': { type: 'string' },
    'http-shape': { type: 'string' },
    'reload-jsonl': { type: 'string' },
    // Records on another Bun than the pinned one.
    'any-bun': { type: 'boolean' },
    help: { type: 'boolean', short: 'h' },
  },
});

const command = positionals[0];
if (values.help || (command !== 'record' && command !== 'replay')) {
  console.log(usage);
  process.exit(values.help ? 0 : 2);
}
if (values['http-shape'] && (command !== 'replay' || !values['http-jsonl'])) {
  throw new Error('--http-shape requires replay --http-jsonl');
}
if (values['reload-jsonl'] && command !== 'replay') throw new Error('--reload-jsonl requires replay');
// The original behaves differently on another Bun, so a recording has to come from the pinned one.
const bun = bunCheck(command, Bun.version, await pinnedBunVersion(repoRoot), values['any-bun'] === true);
if (bun.refuse) {
  console.error(bun.warning);
  process.exit(2);
}
if (bun.warning) console.error(`warning: ${bun.warning}`);

// Scenario paths are normalized in bodies and snapshots, but HEAD lengths describe the wire bytes.
const recordedTempRoot = '/tmp';
const tempRoot = await realpath(tmpdir());
const recordedBytes = Buffer.byteLength(recordedTempRoot);
const tempBytes = Buffer.byteLength(tempRoot);
const tempJsonBytes = Buffer.byteLength(JSON.stringify(tempRoot)) - 2;
if (tempBytes !== recordedBytes || tempJsonBytes !== recordedBytes) {
  console.error(`Cannot ${command} scenarios: the recordings assume a ${recordedBytes}-byte temporary root (${recordedTempRoot}), `
    + `but ${JSON.stringify(tempRoot)} is ${tempBytes} bytes (${tempJsonBytes} in JSON). `
    + 'The root length affects recorded HEAD Content-Length values. Use TMPDIR=/tmp on Linux.');
  process.exit(2);
}

if (command === 'record') {
  await record(values.scenario);
} else {
  const build = values.build === undefined ? originalBuild() : commandBuild(values.build);
  const shape = values['http-shape'] && parseRemovalSpec(JSON.parse(await readFile(resolve(repoRoot, values['http-shape']), 'utf8')));
  if (values['http-shape'] && (!shape || !shape.headLengths)) throw new Error('--http-shape requires pinned settings HEAD cases');
  const passed = await replay(build, values.scenario, values.report, values['http-jsonl'], shape ? shape.headLengths : undefined, values['reload-jsonl']);
  process.exit(passed ? 0 : 1);
}

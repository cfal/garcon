#!/usr/bin/env bun

import { open, realpath, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { commandBuild, type ServerBuild } from './src/environment.js';
import { mergeRuns, readGolden, writeGolden } from './src/golden.js';
import { compareScenario, renderReport, replayPassed, replaySummary, type ScenarioResult } from './src/report.js';
import { runScenario } from './src/runner.js';
import { loadScenarios } from './src/scenario.js';

const repoRoot = resolve(import.meta.dir, '..');
const nativeCommand = 'target/release/garcon-controller';

const usage = `Usage:
  bun parity/cli.ts replay [--build "<native command>"] [--scenario <name>] [--report <path>] [--reload-jsonl <path>]
  bun parity/cli.ts record --scenario <name> [--build "<native command>"]

replay  Checks native HTTP, WebSocket and disk observations against the goldens.
record  Runs one scenario twice and updates its golden for review.
Both default to ${nativeCommand}.`;

async function record(build: ServerBuild, scenarioName: string): Promise<void> {
  for (const scenario of await loadScenarios(repoRoot, scenarioName)) {
    const first = await runScenario(repoRoot, build, scenario);
    const second = await runScenario(repoRoot, build, scenario);
    const golden = mergeRuns(scenario, first, second);
    await writeGolden(repoRoot, golden);
    console.log(`recorded ${scenario.name}: ${golden.cases.length} cases`);
    for (const entry of golden.cases.filter((entry) => entry.noise.length > 0)) {
      console.log(`  noise in ${entry.name}: ${entry.noise.join(', ')}`);
    }
  }
}

async function replay(build: ServerBuild, scenarioName: string | undefined, reportPath: string | undefined,
  reloadPath: string | undefined): Promise<boolean> {
  const results: ScenarioResult[] = [];
  try {
    const scenarios = await loadScenarios(repoRoot, scenarioName);
    await using reload = reloadPath ? await open(resolve(repoRoot, reloadPath), 'wx', 0o600) : undefined;
    for (const scenario of scenarios) {
      const golden = await readGolden(repoRoot, scenario.name);
      const runs = golden ? await runScenario(repoRoot, build, scenario, reload ? async (step, evidence) => {
        await reload.writeFile(JSON.stringify({ scenario: scenario.name, step, ...evidence }) + '\n');
      } : undefined) : [];
      results.push(compareScenario(golden, runs, scenario.name));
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

const { positionals, values } = parseArgs({
  args: Bun.argv.slice(2),
  allowPositionals: true,
  options: {
    scenario: { type: 'string' },
    build: { type: 'string', default: nativeCommand },
    report: { type: 'string' },
    'reload-jsonl': { type: 'string' },
    help: { type: 'boolean', short: 'h' },
  },
});

const [command] = positionals;
if (values.help || positionals.length !== 1 || (command !== 'record' && command !== 'replay')) {
  console.log(usage);
  process.exit(values.help ? 0 : 2);
}
if (command === 'record' && !values.scenario) {
  console.error('record requires --scenario');
  process.exit(2);
}
if (command === 'record' && (values.report || values['reload-jsonl'])) {
  throw new Error('--report and --reload-jsonl require replay');
}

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

const build = commandBuild(values.build);
if (command === 'record') await record(build, values.scenario!);
else process.exit(await replay(build, values.scenario, values.report, values['reload-jsonl']) ? 0 : 1);

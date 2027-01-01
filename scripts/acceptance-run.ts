import { mkdir, mkdtemp, rename, rm } from 'node:fs/promises';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import type { AcceptanceReport, AcceptanceResult } from '../integration-tests/acceptance/report.js';
import { missingPrerequisite } from './acceptance-binaries.js';
import { scenarios } from '../integration-tests/acceptance/catalog.js';

const { values } = parseArgs({
  options: {
    scenario: { type: 'string', multiple: true },
    all: { type: 'boolean' },
    list: { type: 'boolean' },
    record: { type: 'boolean' },
  },
});
const ids = new Set(values.scenario);
for (const id of ids) {
  if (!scenarios.some(entry => entry.id === id)) throw new Error(`Unknown acceptance scenario: ${id}`);
}
if (values.list) {
  for (const entry of scenarios) console.log(entry.id, entry.title);
  process.exit(0);
}
const selected = scenarios.filter(entry => values.all || ids.has(entry.id));
if (!selected.length) throw new Error('Choose --scenario ID, --all or --list');

const cwd = join(import.meta.dir, '../integration-tests');
const artifacts = join(cwd, 'artifacts/acceptance');
const report = join(artifacts, 'report.json');
const results: AcceptanceReport = { scenarios: [] };
const timeout = 270_000;
if (values.record) {
  await mkdir(artifacts, { recursive: true });
  await Bun.write(report, JSON.stringify(results));
  for (const { id } of scenarios) await rm(join(artifacts, id + '.webm'), { force: true });
}
const directory = values.record ? await mkdtemp(join(artifacts, '.run-')) : '';
try {
  for (const scenario of selected) {
    const { id, title, expectation, viewport, backend = 'local' } = scenario;
    const error = await missingPrerequisite(scenario, cwd);
    if (error) {
      console.error(error);
      process.exitCode = 1;
      if (directory) {
        results.scenarios.push({
          id, title, expectation, viewport, backend, browserVersion: null, clip: null,
          result: 'failed', durationMs: 0, error,
        });
        await Bun.write(report, JSON.stringify(results, null, 2));
      }
      continue;
    }
    await import('./prepare-integration-binaries.js');
    const started = performance.now();
    const child = Bun.spawn([
      process.execPath, 'test', '--max-concurrency=1', '--timeout=' + timeout,
      `tests/acceptance/${id}.test.ts`,
    ], {
      cwd, stdout: 'inherit', stderr: 'inherit', timeout: timeout + 15_000,
      env: { ...process.env, GARCON_ACCEPTANCE_DIRECTORY: directory },
    });
    const code = await child.exited;
    if (code !== 0) process.exitCode = 1;
    if (!directory) continue;
    const file = Bun.file(join(directory, id + '.json'));
    const recorded: AcceptanceResult | null = await file.json().catch(() => null);
    const result: AcceptanceResult = recorded?.id === id ? recorded : {
      id, title, expectation, viewport, backend, browserVersion: null, clip: null,
      result: 'failed', durationMs: Math.round(performance.now() - started), error: 'Missing test result',
    };
    if (result.clip !== id + '.webm') result.clip = null;
    if (result.clip) {
      await rename(join(directory, result.clip), join(artifacts, result.clip)).catch(() => { result.clip = null; });
    }
    if (code !== 0 || result.result !== 'passed' || !result.clip) {
      result.result = 'failed';
      result.error ??= 'Test process failed';
      if (!result.clip) result.error += '. Clip missing';
      process.exitCode = 1;
    }
    results.scenarios.push(result);
    await Bun.write(report, JSON.stringify(results, null, 2));
  }
} finally {
  if (directory) await rm(directory, { recursive: true, force: true });
}

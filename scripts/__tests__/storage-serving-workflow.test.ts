import { expect, test } from 'bun:test';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const workflow = Bun.YAML.parse(await Bun.file(new URL('../../.github/workflows/storage-decision-gate.yml', import.meta.url)).text()) as {
  jobs: Record<string, { steps: { name?: string; run?: string }[] }>;
};
const steps = Object.values(workflow.jobs).flatMap(job => job.steps);
const run = steps.find(step => step.name === 'Score the paired serving captures')!.run!;
const validate = steps.find(step => step.name === 'Validate lifecycle capture selection')!.run!;

test.each([
  ['all stops', '', ['--ledger-lifecycle', '--option-a']],
  ['warm writer inverse', 'warm_writer', ['--ledger-lifecycle', '--option-a', '--inline-control', 'warm_writer']],
  ['other lifecycle inverse', 'Handoff FULL', ['--ledger-lifecycle', '--option-a', '--inline-control', 'Handoff FULL']],
] as const)('paired serving workflow flags: %s', async (_label, lifecycleControl, flags) => {
  const scratch = mkdtempSync(join(tmpdir(), 'serving-workflow-'));
  try {
    const result = Bun.spawnSync(['bash', '-c', `
      jq() { return 0; }
      bun() { printf '%s\\n' "$@" > "$RUNNER_TEMP/arguments"; }
      ${run}
    `], { env: { ...process.env, RUNNER_TEMP: scratch, GITHUB_SHA: 'test-sha', CAPTURE_RESULT: 'success',
      LIFECYCLE_INLINE_CONTROL: lifecycleControl } });
    expect(result.exitCode).toBe(0);
    expect(result.stderr.toString()).toBe('');
    const output = await Bun.file(join(scratch, 'arguments')).text();
    expect(output.trim().split('\n')).toEqual([
      'scripts/storage-serving-gate.ts', ...flags, `${scratch}/serving-linux/storage-gate.json`,
      `${scratch}/serving-windows/storage-gate.json`,
    ]);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

test.each([
  ['complete lifecycle capture', 'true', 'true', 'all', 0],
  ['capture without scoring', 'true', 'false', 'all', 1],
  ['inline control without capture', 'false', 'true', 'all', 1],
  ['explicit stops', 'true', 'true', 'open-probe,physical-close', 1],
  ['empty stops', 'true', 'true', '', 1],
] as const)('lifecycle capture selection: %s', (_label, capture, scoreServing, stops, expected) => {
  const result = Bun.spawnSync(['bash', '-c', validate], {
    env: { ...process.env, CAPTURE: capture, SCORE_SERVING: scoreServing, GARCON_GATE_LIFECYCLE_STOPS: stops },
  });
  expect(result.exitCode).toBe(expected);
});

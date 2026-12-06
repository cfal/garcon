import { expect, test } from 'bun:test';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const workflow = Bun.YAML.parse(await Bun.file(new URL('../../.github/workflows/storage-decision-gate.yml', import.meta.url)).text()) as {
  jobs: Record<string, { steps: { name?: string; run?: string }[] }>;
};
const run = Object.values(workflow.jobs).flatMap(job => job.steps).find(step => step.name === 'Score the paired serving captures')!.run!;

test.each([
  ['all stops', 'all', '', 'none', ['--ledger-lifecycle', '--option-a']],
  ['warm writer inverse', 'all', 'warm_writer', 'none', ['--ledger-lifecycle', '--option-a', '--inline-control', 'warm_writer']],
  ['other lifecycle inverse', 'all', 'Handoff FULL', 'none', ['--ledger-lifecycle', '--option-a', '--inline-control', 'Handoff FULL']],
  ['explicit stops', 'open-probe,physical-close', '', 'none', ['--ledger-lifecycle-stops', 'open-probe,physical-close', '--lifecycle']],
  ['stock baseline', '', '', 'none', ['--lifecycle']],
  ['stock inverse', '', '', 'cold_open', ['--inline-control', 'cold_open']],
] as const)('paired serving workflow flags: %s', async (_label, stops, lifecycleControl, control, flags) => {
  const scratch = mkdtempSync(join(tmpdir(), 'serving-workflow-'));
  try {
    const result = Bun.spawnSync(['bash', '-c', `
      jq() { return 0; }
      bun() { printf '%s\\n' "$@" > "$RUNNER_TEMP/arguments"; }
      ${run}
    `], { env: { ...process.env, RUNNER_TEMP: scratch, GITHUB_SHA: 'test-sha', CAPTURE_RESULT: 'success',
      LIFECYCLE_STOPS: stops, LIFECYCLE_INLINE_CONTROL: lifecycleControl, INLINE_CONTROL: control } });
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

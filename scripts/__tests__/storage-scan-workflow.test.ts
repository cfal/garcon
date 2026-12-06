import { expect, test } from 'bun:test';
import { mkdtempSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const workflow = Bun.YAML.parse(await Bun.file(new URL('../../.github/workflows/storage-decision-gate.yml', import.meta.url)).text()) as {
  jobs: Record<string, { steps: { name?: string; run?: string }[] }>;
};
const run = workflow.jobs['capture-storage-evidence']!.steps.find(step => step.name === 'Measure warm inline history scans')!.run!;
const testName = 'input_composition::measurement::measure_literal_history_scans';
const summary = (rows: number) => `${rows} rows, min/median/max ms: compose=(1.000, 1.100, 1.200) resend=(2.000, 2.100, 2.200)`;
const summaries = [1000, 10000, 100000].map(summary);

test.each([
  ['original output', summaries, 1, 0],
  ['rows visited trailer and separate scenario lines', summaries.flatMap((row, index) => [
    `${row} rows_visited: compose=${index}, resend=${index}`,
    `1000 rows, rows_visited: fresh compose=${index}`,
    `aged: ${row} rows_visited=compose:${index},resend:${index}`,
    `stopping-row: ${row}`,
  ]), 1, 0],
  ['zero tests', summaries, 0, 1],
  ['missing canonical row even with a scenario row', [...summaries.slice(0, 2), `aged: ${summary(100000)}`], 1, 1],
  ['duplicate canonical row', [...summaries, summary(1000)], 1, 1],
  ['malformed timing tuple', [summary(1000).replace('2.200', 'missing'), ...summaries.slice(1)], 1, 1],
  ['empty trailer', [`${summary(1000)} rows_visited= `, ...summaries.slice(1)], 1, 1],
  ['unexpected trailer', [`${summary(1000)} unrelated output`, ...summaries.slice(1)], 1, 1],
] as const)('inline history scan verifier: %s', async (_title, lines, passed, expected) => {
  const scratch = mkdtempSync(join(tmpdir(), 'storage-scan-workflow-'));
  try {
    const evidence = join(scratch, 'storage-gate-evidence');
    const fixture = [
      `test ${testName} ... ${lines[0]}`, ...lines.slice(1), 'ok',
      `test result: ok. ${passed} passed; 0 failed; 0 ignored; 0 measured; 107 filtered out; finished in 0.02s`,
    ].join('\r\n') + '\r\n';
    const input = join(scratch, 'fixture.log');
    await Bun.write(input, fixture);
    const execute = Bun.spawnSync(['bash', '-c', `
      mkdir "$RUNNER_TEMP/storage-gate-evidence"
      cargo() {
        [[ "$*" == 'test --locked --release -p garcon-ledger --lib ${testName} -- --ignored --exact --nocapture --test-threads=1' ]] || return 2
        cat "$SCAN_FIXTURE"
      }
      ${run}
    `], { env: { ...process.env, RUNNER_TEMP: scratch, RUNNER_OS: 'Linux', SCAN_FIXTURE: input } });
    expect(execute.exitCode).toBe(expected);
    expect(readdirSync(evidence)).toEqual(['storage-inline-history-scans.log']);
    expect(await Bun.file(join(evidence, 'storage-inline-history-scans.log')).text()).toBe(fixture);
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});

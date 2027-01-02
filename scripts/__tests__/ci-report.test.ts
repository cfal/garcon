import { expect, test } from 'bun:test';
import { renderCiReport } from '../ci-report.ts';

test('the report ranks jobs by runner time and ignores jobs that did not run', () => {
  const at = (minute: number) => new Date(Date.UTC(2027, 0, 1, 10, minute)).toISOString();
  const job = (name: string, [created, started, completed]: number[], extra = {}) => ({
    name, conclusion: 'success', run_attempt: 1, runner_name: 'runner',
    created_at: at(created!), started_at: at(started!), completed_at: at(completed!), ...extra,
  });
  const report = renderCiReport([{
    trigger: at(0),
    jobs: [
      job('lint', [0, 1, 3]),
      job('macos', [0, 10, 20], { conclusion: 'failure' }),
      job('macos', [21, 25, 35], { run_attempt: 2 }),
      job('lint', [21, 1, 3], { run_attempt: 2 }),
      job('cancelled early', [0, 0, 5], { runner_name: '' }),
    ],
  }]);
  expect(report).toContain('Until the last job finished: median 35.0');
  expect(report).toContain('Runner time: median 22.0');
  expect(report.split('\n').slice(-2)).toEqual([
    '| macos | 2 | 20 | 10.0 | 4.0 | 10.0 | 1 | 1 | 1 |',
    '| lint | 1 | 2 | 2.0 | 1.0 | 1.0 | 0 | 0 | 0 |',
  ]);
});

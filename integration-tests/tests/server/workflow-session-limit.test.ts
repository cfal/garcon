import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { saveWorkflowSource, singleFileWorkflowBundle, startWorkflowWithoutBypass, waitForRunDetail } from '../../support/workflow-runs.js';

test('parallel Shell steps wait for session capacity without spending extra launches', async () => {
  await withIntegrationFixture('workflow-session-limit', async fixture => {
    const source = singleFileWorkflowBundle(`async def run(wf, inputs):
    async def step(branch):
        return (await branch.run_shell_blocking("while [ ! -f release-steps ]; do sleep 0.05; done; printf done"))["output"]
    return await wf.parallel({"first": step, "second": step, "third": step, "fourth": step})
workflow(name="Session capacity", run=run)`);
    const { runId } = await startWorkflowWithoutBypass(fixture.client, {
      source: await saveWorkflowSource(fixture.client, source),
      inputs: {},
      budget: { maxLaunches: 4 },
      target: { executorId: fixture.client.executorId, projectPath: fixture.executionDirs.project, agentId: 'shell' },
    });
    try {
      const waiting = await waitForRunDetail(fixture, runId, d =>
        d.run.status === 'needs-attention' || d.trace.filter(step => step.receipt).length >= 2);
      const pending = waiting.trace.filter(step => step.status === 'pending');
      expect(pending).toHaveLength(2);
      expect(pending.every(step => step.attempts.length === 0 && !step.receipt)).toBe(true);
      expect(waiting.budget.launchesUsed).toBe(2);
    } finally {
      await writeFile(join(fixture.executionDirs.project, 'release-steps'), '');
    }
    const detail = await waitForRunDetail(fixture, runId, d =>
      d.run.status === 'completed' || d.run.status === 'needs-attention');
    expect(detail.run.status).toBe('completed');
    expect(detail.result).toEqual({ first: 'done', second: 'done', third: 'done', fourth: 'done' });
    expect(detail.budget.launchesUsed).toBe(4);
    expect(detail.trace.map(step => step.attempts.length)).toEqual([1, 1, 1, 1]);
  }, { projectRoots: 'separate', serverEnvironment: { GARCON_MAX_SESSIONS: '2', GARCON_TERMINAL_SHELL: '/bin/sh' } });
}, 60_000);

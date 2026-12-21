import { afterEach, describe, expect, test } from 'bun:test';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { WorkflowDecideRequest, WorkflowRetryRequest } from '../../../contract/workflow-types.js';
import { withTimeout } from '../../support/deferred.js';
import { chatCompletionsText } from '../../support/fake-chat-completions-model.js';
import { fxProbeFixtureOptions } from '../../support/fx-acp-probe.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { LIVE_TURN_TIMEOUT_MS } from '../../support/live-agent.js';
import { rejectionOf } from '../../support/promise-assertions.js';
import { FX_BINARY, setupScriptedFx } from '../../support/scripted-fx.js';
import {
  saveWorkflowSource, singleFileWorkflowBundle, startWorkflowWithoutBypass, waitForRunDetail,
} from '../../support/workflow-runs.js';

const guidance = 'Check the synthetic coverage report.';
const bundle = singleFileWorkflowBundle(`async def run(wf, inputs):
    original = await wf.start_chat("Prepare a synthetic review.")
    await wf.ask("Guide now?", choices=[{"id": "yes"}])
    return await wf.resume_chat(original["chat_id"], "${guidance}", allow_steer=True)
workflow(name="Unconfirmed guidance", run=run)`);

describe.skipIf(!FX_BINARY)('workflow steering after fx exits before acknowledgment', () => {
  const startFx = setupScriptedFx(afterEach);

  test('uncertain guidance cannot be retried or replayed', async () => {
    const env = startFx();
    const held = env.model.scriptHeldTurn([chatCompletionsText('Unsent answer')]);
    const options = fxProbeFixtureOptions(env.fixtureOptions, FX_BINARY, { dieAfterSteer: true });
    try {
      await withIntegrationFixture('workflow-uncertain-steer', async fixture => {
        const { client, executionDirs } = fixture;
        const { runId } = await startWorkflowWithoutBypass(client, {
          source: await saveWorkflowSource(client, bundle), inputs: {}, budget: { maxLaunches: 3 },
          target: { executorId: client.executorId, projectPath: executionDirs.project, agentId: 'fx' },
        });
        await withTimeout(held.requested, LIVE_TURN_TIMEOUT_MS, () => 'fx did not start the review');
        const pending = await waitForRunDetail(fixture, runId, detail => detail.pending.length === 1);
        await client.post('/api/v1/workflows/runs/decide', {
          runId, operationId: pending.pending[0]!.operationId, choice: 'yes', fields: {}, requestId: crypto.randomUUID(),
        } satisfies WorkflowDecideRequest);

        async function checkUncertainDelivery() {
          const detail = await waitForRunDetail(fixture, runId, d => d.run.status === 'needs-attention');
          const resume = detail.trace.find(op => op.kind === 'resume_agent');
          if (!resume) throw new Error('Missing workflow resume');
          expect(resume.status).toBe('unknown');
          expect(resume.receipt).toBeUndefined();
          expect(resume.attempts).toMatchObject([{ number: 1, status: 'unknown' }]);
          expect(resume.attempts).toHaveLength(1);
          expect(detail.budget.launchesUsed).toBe(2);
          expect(await rejectionOf(fixture.client.post('/api/v1/workflows/runs/retry', {
            runId, operationId: resume.id, attempt: 1, requestId: crypto.randomUUID(),
          } satisfies WorkflowRetryRequest))).toMatchObject({ status: 409 });
          const steerInputs = await readFile(join(executionDirs.home, 'steer-inputs.jsonl'), 'utf8');
          expect(steerInputs.trim().split('\n')).toEqual([expect.stringContaining(guidance)]);
          expect(env.model.requests()).toHaveLength(1);
          return resume.id;
        }

        const operationId = await checkUncertainDelivery();
        held.release();
        await fixture.restartGarcon();
        expect(await checkUncertainDelivery()).toBe(operationId);
        env.model.assertSettled();
      }, options);
    } finally {
      held.release();
    }
  }, 120_000);
});

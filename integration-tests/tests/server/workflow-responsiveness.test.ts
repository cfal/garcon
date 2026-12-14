import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect, test } from 'bun:test';
import type { WorkflowPreviewResponse, WorkflowSimulateRequest, WorkflowSimulateResponse } from '../../../contract/workflow-types.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { singleFileWorkflowBundle } from '../../support/workflow-runs.js';
import { withPingProbe } from '../../support/ping-probe.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

test('a large simulated review stays off the controller loop and leaves no live chats', async () => {
  await withIntegrationFixture('workflow-authoring-responsiveness', async ({ client }) => {
    const passes = 500;
    const source = `writer = agent(name="write", prompt="Write.")
async def run(wf, inputs):
    last = ""
    for i in range(1, ${passes} + 1):
        last = (await wf.run(writer, {"pass": i}))["text"]
    return last
workflow(name="Many passes", run=run)`;
    const body: WorkflowSimulateRequest = {
      draftRevision: 1, inputs: {}, limits: { maxOperations: passes },
      bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': source } },
      scenario: Array.from({ length: passes }, (_, i) => ({
        branchPath: [], occurrence: i + 1, actionId: 'write',
        observation: { agent: { text: 'Synthetic result ' + (i + 1) + ': ' + 'a'.repeat(1024) } },
      })),
    };
    const chats = await client.listChats();
    const responsiveness = await withPingProbe(client, async () => {
      const until = performance.now() + 250;
      do {
        const result = await client.post<WorkflowSimulateResponse>('/api/v1/workflows/simulate', body);
        expect(result.status).toBe('completed');
        expect(result.trace).toHaveLength(passes);
        expect(result.result).toContain('Synthetic result ' + passes + ':');
      } while (performance.now() < until);
    });
    expect(responsiveness.samples).toBeGreaterThan(2);
    expect(responsiveness.maxRoundTripMs).toBeLessThan(500);
    expect((await client.listChats()).sessions.map(s => s.id)).toEqual(chats.sessions.map(s => s.id));
  });
}, 60_000);

function agentBundle(actionCount: number) {
  const ids = Array.from({ length: actionCount }, (_, index) => `review${index}`);
  const declarations = ids.map(id => `${id} = agent(name="${id}", prompt="Review.")`);
  const entry = 'dense.py';
  const files = { [entry]: [...declarations, 'async def run(wf, inputs):\n    return True\nworkflow(name="Dense preview", run=run)'].join('\n') };
  return { entry, semanticsVersion: WORKFLOW_SEMANTICS, files };
}

test('live preview stays responsive and refuses an oversized declaration list without dispatch', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('workflow-preview-responsiveness', async ({ client, executionDirs }) => {
      const preview = (count: number) => client.post<WorkflowPreviewResponse>('/api/v1/workflows/preview', {
        source: { draft: { bundle: agentBundle(count) } },
        target: { executorId: client.executorId, projectPath: executionDirs.project, agentId: 'claude' },
        inputs: {}, budget: { maxLaunches: 1 },
      });
      const chats = await client.listChats();
      const responsiveness = await withPingProbe(client, async () => {
        const until = performance.now() + 250;
        do {
          const accepted = await preview(32);
          expect(accepted.diagnostics.filter(d => d.severity === 'error')).toEqual([]);
          expect(accepted.actions).toHaveLength(32);
          const refused = await preview(257);
          expect(refused.diagnostics.some(d => d.severity === 'error')).toBe(true);
          expect(refused.previewDigest).toBe('');
        } while (performance.now() < until);
      });
      expect(responsiveness.samples).toBeGreaterThan(2);
      expect(responsiveness.maxRoundTripMs).toBeLessThan(500);
      expect((await client.listChats()).sessions.map(s => s.id)).toEqual(chats.sessions.map(s => s.id));
      expect(env.model.requests()).toHaveLength(0);
    }, { projectRoots: 'separate', serverEnvironment: { ...env.serverEnvironment, GARCON_WORKFLOW_LIVE: '1' } });
  } finally {
    env.dispose();
  }
}, 60_000);

test('an infinite Python workflow hits its deadline while pings and subsequent simulations succeed', async () => {
  await withIntegrationFixture('workflow-deadline', async ({ client, executionDirs }) => {
    const simulate = (bundle: WorkflowSimulateRequest['bundle']) => client.post<WorkflowSimulateResponse>(
      '/api/v1/workflows/simulate', { bundle, draftRevision: 1, inputs: {}, scenario: [], limits: { maxOperations: 1 } },
    );
    const looping = singleFileWorkflowBundle(`async def run(wf, inputs):
    while True:
        pass
workflow(name="Infinite loop", run=run)`);
    const probe = await withPingProbe(client, () => simulate(looping));
    expect(probe.samples).toBeGreaterThan(2);
    expect(probe.maxRoundTripMs).toBeLessThan(500);
    expect(probe.result.diagnostics).toContainEqual(expect.objectContaining({ code: 'deadline-exceeded' }));
    expect(probe.result.trace).toEqual([]);
    const bundle = singleFileWorkflowBundle(`async def run(wf, inputs):
    return "ready"
workflow(name="Recovered", run=run)`);
    expect(await simulate(bundle)).toMatchObject({ status: 'completed', result: 'ready' });
    const preview = await client.post<WorkflowPreviewResponse>('/api/v1/workflows/preview', {
      source: { draft: { bundle } }, target: { executorId: client.executorId, projectPath: executionDirs.project, agentId: 'shell' },
      inputs: {}, budget: { maxLaunches: 1 },
    });
    expect(preview.previewDigest).toBe('');
    expect(preview.diagnostics).toContainEqual(expect.objectContaining({ code: 'workflow-live-disabled' }));
  }, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '0' } });
}, 60_000);

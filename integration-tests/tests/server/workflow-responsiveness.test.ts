import { expect, test } from 'bun:test';
import type { WorkflowPreviewResponse, WorkflowSimulateRequest, WorkflowSimulateResponse } from '../../../contract/workflow-types.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { withPingProbe } from '../../support/ping-probe.js';
import { startScriptedClaudeTestEnvironment } from '../../support/scripted-claude.js';

test('a large simulated review stays off the controller loop and leaves no live chats', async () => {
  await withIntegrationFixture('workflow-authoring-responsiveness', async ({ client }) => {
    const passes = 500;
    const source = `local writer=agent{id="write", prompt="Write."}
return workflow{name="Many passes",run=function()
  local last
  for i=1,${passes} do last=writer:run{pass=i}.text end
  return last
end}`;
    const body: WorkflowSimulateRequest = {
      draftRevision: 1, inputs: {}, limits: { maxOperations: passes },
      bundle: { entry: 'main.lua', files: { 'main.lua': source } },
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

function forkBundle(actionCount: number) {
  const ids = Array.from({ length: actionCount }, (_, index) => `review${index}`);
  const sources = ids.map(id => JSON.stringify(id)).join(',');
  const declarations = ids.map(id => `agent{id="${id}",prompt="Review.",fork_sources={${sources}}}`);
  const entry = 'dense.lua';
  const files = { [entry]: [...declarations, 'return workflow{name="Dense preview",run=function() return true end}'].join('\n') };
  return { entry, files };
}

test('live preview stays responsive and refuses an oversized fork matrix without dispatch', async () => {
  const env = await startScriptedClaudeTestEnvironment();
  try {
    await withIntegrationFixture('workflow-preview-responsiveness', async ({ client, executionDirs }) => {
      const preview = (count: number) => client.post<WorkflowPreviewResponse>('/api/v1/workflows/preview', {
        source: { draft: { bundle: forkBundle(count) } },
        target: { executorId: client.executorId, projectPath: executionDirs.project, agentId: 'claude' },
        inputs: {}, budget: { maxLaunches: 1 },
      });
      const chats = await client.listChats();
      const responsiveness = await withPingProbe(client, async () => {
        const until = performance.now() + 250;
        do {
          const accepted = await preview(16);
          expect(accepted.diagnostics.filter(d => d.severity === 'error')).toEqual([]);
          expect(accepted.forkPairs).toHaveLength(16 * 16);
          expect(accepted.forkPairs.every(pair => pair.status === 'supported')).toBe(true);
          const refused = await preview(64);
          expect(refused.diagnostics.some(d => d.severity === 'error' && d.code === 'workflow-fork-pairs-limit')).toBe(true);
          expect(refused.forkPairs).toEqual([]);
        } while (performance.now() < until);
      });
      expect(responsiveness.samples).toBeGreaterThan(2);
      expect(responsiveness.maxRoundTripMs).toBeLessThan(500);
      expect((await client.listChats()).sessions.map(s => s.id)).toEqual(chats.sessions.map(s => s.id));
      expect(env.model.requests()).toHaveLength(0);
    }, { projectRoots: 'separate', serverEnvironment: env.serverEnvironment });
  } finally {
    env.dispose();
  }
}, 60_000);

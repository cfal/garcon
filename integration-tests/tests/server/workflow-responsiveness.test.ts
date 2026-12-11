import { expect, test } from 'bun:test';
import type { WorkflowSimulateRequest, WorkflowSimulateResponse } from '../../../contract/workflow-types.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { withPingProbe } from '../../support/ping-probe.js';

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

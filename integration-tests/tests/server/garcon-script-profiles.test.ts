import { expect, test } from 'bun:test';
import {
  cliPreset, scriptPreset, type ChatScriptPolicySnapshot, type ExecutorScriptPolicySnapshot,
  type WorkspaceScriptPolicySnapshot,
} from '../../../contract/script-permissions.js';
import { withTimeout } from '../../support/deferred.js';
import { workspacePolicyRequest } from '../../support/garcon-script.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const workspacePath = '/api/v1/script-permissions/workspace';
const chatPolicyPath = '/api/v1/chats/script-permissions';

test('executor defaults are copied once and stale saves cannot replace live rules', async () => {
  await withIntegrationFixture('script-presets', async fixture => {
    const { client, directAgents, executionDirs, fakeProviders } = fixture;
    const chatId = fixture.newChatId();
    const prompt = 'Synthetic executor policy chat.';
    const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const turn = await client.startDirectChat({
      chatId, content: prompt, projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    await withTimeout(held.received, 20_000, () => 'The synthetic executor policy chat prompt never reached the model.');
    expect(held.releaseText('Synthetic executor policy reply.')).toBe(true);
    expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
    const initial = await client.get<WorkspaceScriptPolicySnapshot>(workspacePath);
    expect(initial.localScript).toEqual({ rules: scriptPreset('standard'), scope: 'this-executor' });
    expect(initial.initialScript).toEqual({ rules: scriptPreset('read-only'), scope: 'this-executor' });
    const route = `/api/v1/script-permissions/executors/${client.executorId}`;
    const worker = client.executorId === 'local' ? null : await client.get<ExecutorScriptPolicySnapshot>(route);
    const request = {
      ...workspacePolicyRequest(initial),
      localScript: { scope: 'direct', rules: scriptPreset('off') },
      initialScript: { scope: 'all-executors', rules: scriptPreset('admin') },
      initialCli: { scope: 'this-executor', rules: cliPreset('read-only') },
    } as const;
    const saved = await client.put<WorkspaceScriptPolicySnapshot>(workspacePath, request);
    expect(saved).toEqual({ ...request, policyRevision: expect.any(String) });
    expect(await rejectionOf(client.put(workspacePath, initial))).toMatchObject({ status: 409 });
    expect(await client.get(workspacePath)).toEqual(saved);
    if (worker) expect(await client.get(route)).toEqual(worker);
    const created = await client.post<{ id: string }>('/api/v1/executors', {
      label: 'Synthetic copied defaults', direction: 'executor-connects',
    });
    const createdPath = `/api/v1/script-permissions/executors/${created.id}`;
    const copied = await client.get<ExecutorScriptPolicySnapshot>(createdPath);
    expect(copied.script).toEqual(request.initialScript);
    expect(copied.effectiveCliPermissions).toEqual({ ...request.initialCli, allowsManagement: false });
    await client.put(workspacePath, {
      ...workspacePolicyRequest(saved), initialScript: initial.initialScript, initialCli: initial.initialCli,
    });
    expect(await client.get(createdPath)).toEqual(copied);
    const chat = await client.get<ChatScriptPolicySnapshot>(`${chatPolicyPath}?chatId=${chatId}`);
    expect(chat.effective.chat_id.value).toBe(worker ? 'allow' : 'deny');
    expect(chat).not.toHaveProperty('scriptPermissions');
  });
}, 60_000);

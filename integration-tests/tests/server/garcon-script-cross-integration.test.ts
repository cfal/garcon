import { expect, test } from 'bun:test';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { effectiveExecutorId } from '../../../contract/executors.js';
import { seedCurrentWorkspace } from '../../support/current-workspace.js';
import { withTimeout } from '../../support/deferred.js';
import { setChatScriptRules } from '../../support/garcon-script.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

async function prepareControllerWorkspace({ workspace }: { workspace: string }) {
  await seedCurrentWorkspace(workspace);
  await writeFile(join(workspace, 'project-settings.json'), JSON.stringify({
    scriptPermissions: {
      scriptsEnabled: true,
      scriptDefaults: { change_target: 'ask' },
      localScriptLimits: { allowWorkspaceReads: false },
      cliDefaults: { rules: {}, scope: 'this-executor' },
    },
  }));
}

test('cross-integration bypass requires fresh approval even for an identical target', async () => {
  await withIntegrationFixture('script-cross-integration', async fixture => {
    const { client, directAgents, fakeProviders: { openAi, openAiResponses } } = fixture;
    const parent = fixture.newChatId();
    const target = directAgents.openAiResponses;
    const route = '/api/v1/chats/script-permissions';
    const approvals = new Set<string>();

    async function launch(
      mode: 'default' | 'bypassPermissions',
      changeTarget: 'ask' | 'allow' | 'deny',
      decision?: 'deny' | 'allow-once',
    ) {
      const chatId = mode === 'default' ? fixture.newChatId() : parent;
      const read = () => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
      const children = async () => (await client.listChats()).sessions.filter(chat => chat.parentChatId === chatId);
      const prompt = `Synthetic cross-integration task ${mode}`;
      const requests = () => openAiResponses.requests().filter(request => request.lastUserText === prompt);
      const before = (await children()).map(child => child.id).sort();
      const content = `Synthetic delegation ${approvals.size} ${mode} ${decision ?? 'without approval'}`;
      const initial = openAi.holdNext({ lastUserText: content });
      const followUp = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
      const input = { chatId, content, agent: directAgents.openAi };
      const turn = !(await client.listChats()).sessions.some(chat => chat.id === chatId)
        ? await client.startChat({
          ...client.directStartRequest({ ...input, projectPath: fixture.executionDirs.project }),
          permissionMode: mode,
        })
        : await client.runChat({ ...client.directRunRequest(input), permissionMode: mode });
      await withTimeout(initial.received, 15_000, () => 'Missing parent request');
      const args = {
        prompt, agent_id: target.agentId, provider_id: target.provider.providerId,
        model: target.provider.model, permission_mode: mode,
      };
      expect(initial.releaseText(`<garcon-script>return start_chat(${JSON.stringify(args)})</garcon-script>`)).toBe(true);
      expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
      const { policyRevision, effective } = await read();
      expect(effective.change_target.value).toBe(changeTarget);
      if (decision) {
        const end = Date.now() + 10_000;
        let { approval } = await read();
        while (!approval && Date.now() < end) {
          await Bun.sleep(25);
          approval = (await read()).approval;
        }
        if (!approval) throw new Error('Missing cross-integration approval');
        expect(approval.allowsSession).toBe(mode === 'default');
        expect(approvals.has(approval.approvalId)).toBe(false);
        approvals.add(approval.approvalId);
        expect(approval.operation.details).toEqual(expect.arrayContaining([
          `${target.agentId} on ${client.executorId}`, `${target.provider.model} / ${mode}`,
          `Provider ${target.provider.providerId}, endpoint ${target.provider.endpointId}`, prompt,
        ]));
        expect((await children()).map(child => child.id).sort()).toEqual(before);
        expect(requests()).toHaveLength(before.length);
        await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision });
      }
      const response = await withTimeout(followUp.received, 15_000, () => 'Missing delegation receipt');
      const afterIndex = client.markEvents();
      expect(followUp.releaseText('Synthetic receipt acknowledged')).toBe(true);
      expect((await client.waitForTurnTerminal(chatId, undefined, { afterIndex })).type).toBe('agent-run-finished');
      const match = /<garcon-script-result>\s*(\{[^\n]*\})\s*<\/garcon-script-result>/u.exec(response.lastUserText);
      if (!match) throw new Error('Malformed delegation receipt');
      const result = JSON.parse(match[1]);
      expect(await read()).toMatchObject({
        policyRevision, effective: { change_target: { value: changeTarget } }, approval: null, sessionGrants: [],
      });
      if (decision !== 'allow-once') {
        expect(result).toMatchObject({
          status: 'error', effects: [],
          error: { function: 'start_chat', code: decision ? 'USER_DENIED' : 'PERMISSION_DENIED' },
        });
        expect((await children()).map(child => child.id).sort()).toEqual(before);
        expect(requests()).toHaveLength(before.length);
        return;
      }
      expect(result.status).toBe('ok');
      const { chat_id: child, turn_id: accepted } = result.value;
      expect((await client.waitForTurnTerminal(child, accepted)).type).toBe('agent-run-finished');
      expect((await children()).map(entry => entry.id).sort()).toEqual([...before, child].sort());
      expect(requests()).toHaveLength(before.length + 1);
      const { chat } = await client.getChatSnapshot(child);
      expect(effectiveExecutorId(chat.executorId)).toBe(client.executorId);
      expect(chat).toMatchObject({
        agentId: target.agentId, apiProviderId: target.provider.providerId,
        modelEndpointId: target.provider.endpointId, model: target.provider.model, permissionMode: mode,
      });
    }

    await launch('bypassPermissions', 'ask', 'allow-once');
    await launch('bypassPermissions', 'ask', 'deny');
    await setChatScriptRules(fixture, parent, { change_target: 'allow' });
    await launch('bypassPermissions', 'allow', 'deny');
    await launch('bypassPermissions', 'allow', 'allow-once');
    await setChatScriptRules(fixture, parent, { change_target: 'deny' });
    await launch('bypassPermissions', 'deny');
    await launch('default', 'ask', 'allow-once');
  }, { prepareControllerWorkspace });
}, 90_000);

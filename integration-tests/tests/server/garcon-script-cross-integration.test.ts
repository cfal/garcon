import { expect, test } from 'bun:test';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { effectiveExecutorId } from '../../../contract/executors.js';
import { withTimeout } from '../../support/deferred.js';
import { acceptedEffectTurnId, withScriptRow, resultFromModelInput, setExecutorScriptRules, waitForApproval, prepareScriptWorkspace, scriptKeywords } from '../../support/garcon-script.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';

const prepareControllerWorkspace = prepareScriptWorkspace({ run_child_chats: 'ask' });

test('cross-integration bypass follows start_child_chat and needs fresh approval even for an identical target', async () => {
  await withIntegrationFixture('script-cross-integration', async fixture => {
    const { client, directAgents, fakeProviders: { openAi, openAiResponses } } = fixture;
    const parent = fixture.newChatId();
    const target = directAgents.openAiResponses;
    const route = '/api/v1/chats/script-permissions';
    const approvals = new Set<string>();

    async function launch(
      mode: 'default' | 'bypassPermissions',
      startChat: 'ask' | 'allow' | 'deny',
      decision?: 'deny' | 'allow-once',
    ) {
      const chatId = mode === 'default' ? fixture.newChatId() : parent;
      const read = () => client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
      const children = async () => (await client.listChats()).sessions.filter(chat => chat.parentChatId === chatId);
      const prompt = `Synthetic cross-integration task ${mode} ${chatId}`;
      const requests = () => openAiResponses.requests().filter(request => request.lastUserText === prompt);
      const before = (await children()).map(child => child.id).sort();
      const content = `Synthetic delegation ${approvals.size} ${mode} ${decision ?? 'without approval'}`;
      const initial = openAi.holdNext({ lastUserText: content });
      const followUp = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result') });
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
      expect(initial.releaseText(`<garcon-script>return start_child_chat(${scriptKeywords(args)})</garcon-script>`)).toBe(true);
      expect((await client.waitForTurnTerminal(chatId, turn.turnId)).type).toBe('agent-run-finished');
      const { policyRevision, effective } = await read();
      expect(effective.rules.run_child_chats.value).toBe(startChat);
      if (decision) {
        const approval = await waitForApproval(read);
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
      const result = await withScriptRow(client, chatId, resultFromModelInput(response.lastUserText));
      expect(await read()).toMatchObject({
        policyRevision, effective: { rules: { run_child_chats: { value: startChat } } }, approval: null, sessionGrants: [],
      });
      if (decision !== 'allow-once' && !(mode === 'default' && startChat === 'allow')) {
        expect(result).toMatchObject({
          status: 'error', effects: [],
          error: { function: 'start_child_chat', code: decision ? 'USER_DENIED' : 'PERMISSION_DENIED' },
        });
        expect((await children()).map(child => child.id).sort()).toEqual(before);
        expect(requests()).toHaveLength(before.length);
        return;
      }
      expect(result.status).toBe('ok');
      const { chat_id: child } = result.value as { chat_id: string };
      expect(result.value).not.toHaveProperty('turn_id');
      const accepted = acceptedEffectTurnId(result);
      expect(typeof accepted).toBe('string');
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
    await setExecutorScriptRules(fixture, { run_child_chats: 'allow' });
    await launch('bypassPermissions', 'allow', 'deny');
    await launch('bypassPermissions', 'allow', 'allow-once');
    await launch('default', 'allow');
    await setExecutorScriptRules(fixture, { run_child_chats: 'deny' });
    await launch('bypassPermissions', 'deny');
    await launch('default', 'deny');
    await setExecutorScriptRules(fixture, { run_child_chats: 'ask' });
    await launch('default', 'ask', 'allow-once');
  }, { prepareControllerWorkspace });
}, 90_000);

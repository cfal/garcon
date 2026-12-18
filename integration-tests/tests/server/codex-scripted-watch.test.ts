import { expect, test } from 'bun:test';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import type { ChatScriptPermissionsInvalidatedMessage } from '../../../contract/ws-events.js';
import { withTimeout } from '../../support/deferred.js';
import { codexAssistantMessage, codexExecCommandCall } from '../../support/fake-codex-model.js';
import { prepareScriptWorkspace, resultFromModelInput } from '../../support/garcon-script.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { liveCodexRunRequest, liveCodexStartRequest } from '../../support/live-codex.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';

test('watch_turns steers one child result into the originating Codex turn after its receipt', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const { model } = environment;
  try {
    await withIntegrationFixture('codex-scripted-watch', async fixture => {
      const { client, directAgents: { openAi: target } } = fixture;
      const chatId = fixture.newChatId();
      const child = fixture.fakeProviders.openAi.holdNext({ lastUserText: 'Synthetic child task' });
      const script = [
        '<garcon-script>',
        `child = start_chat("Synthetic child task", agent_id="${target.agentId}",`,
        `  provider_id="${target.provider.providerId}", model="${target.provider.model}", permission_mode="default")`,
        'return watch_turns([child])',
        '</garcon-script>',
      ].join('\n');
      model.scriptTurn([
        { ...codexAssistantMessage(script), phase: 'commentary' },
        codexExecCommandCall('call_watch_context', 'printf ready'),
      ]);
      const initial = model.scriptHeldStreamTurn([codexAssistantMessage('Before receipt')]);
      const receipt = model.scriptHeldStreamTurn([codexAssistantMessage('Before callback')]);
      const callback = model.scriptHeldTurn([codexAssistantMessage('Watch acknowledged')]);
      const followUp = model.scriptHeldTurn([codexAssistantMessage('Follow-up acknowledged')]);
      try {
        const afterIndex = client.markEvents();
        const { turnId } = await client.startChat(liveCodexStartRequest({
          chatId, projectPath: fixture.executionDirs.project, command: 'Watch the child',
          permissionMode: 'default',
        }));
        if (!turnId) throw new Error('Missing parent turn ID');
        await withTimeout(initial.requested, 15_000, () => 'Missing initial continuation');
        await client.waitForEvent(
          (event): event is ChatScriptPermissionsInvalidatedMessage =>
            event.type === 'chat-script-permissions-invalidated' && event.chatId === chatId,
          'child launch approval', { afterIndex },
        );
        const route = '/api/v1/chats/script-permissions';
        const { approval } = await client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${chatId}`);
        if (!approval) throw new Error('Missing child launch approval');
        await client.post(`${route}/decision`, { chatId, approvalId: approval.approvalId, decision: 'allow-once' });
        const request = await withTimeout(receipt.requested, 15_000, () => 'Missing watch receipt');
        const result = resultFromModelInput(request.lastUserText);
        expect(result).toMatchObject({ status: 'ok', value: { watch_id: expect.any(String) } });
        const [launch] = result.effects as [{ chatId: string; turnId: string }];
        await withTimeout(child.received, 15_000, () => 'Missing child request');
        expect(child.releaseText('Synthetic answer')).toBe(true);
        expect((await client.waitForTurnTerminal(launch.chatId, launch.turnId, { afterIndex })).type)
          .toBe('agent-run-finished');
        const steered = await withTimeout(callback.requested, 10_000,
          () => 'Watch callback did not steer the active Codex turn after child completion');
        const results = steered.userTexts.filter(text => text.includes('<garcon-script-result>'));
        expect(results).toEqual([request.lastUserText, steered.lastUserText]);
        expect(resultFromModelInput(steered.lastUserText)).toMatchObject({
          status: 'ok',
          value: {
            watch_id: (result.value as { watch_id: string }).watch_id,
            turns: [{ chat_id: launch.chatId, turn_id: launch.turnId, status: 'completed', text: 'Synthetic answer' }],
          },
        });
        const terminals = () => client.eventsSince(afterIndex).filter(event =>
          (event.type === 'agent-run-finished' || event.type === 'agent-run-failed') && event.chatId === chatId);
        expect(terminals()).toHaveLength(0);
        callback.release();
        expect((await client.waitForTurnTerminal(chatId, turnId, { afterIndex })).type).toBe('agent-run-finished');
        expect(terminals()).toHaveLength(1);
        expect(model.requests()).toHaveLength(4);

        const cursor = client.markEvents();
        const prompt = 'Synthetic follow-up after the watch';
        const next = await client.runChat(liveCodexRunRequest({ chatId, command: prompt }));
        if (!next.turnId) throw new Error('Missing follow-up turn ID');
        expect(next.turnId).not.toBe(turnId);
        const input = await withTimeout(followUp.requested, 10_000, () => 'Missing follow-up request');
        expect(input.lastUserText).toBe(prompt);
        expect(input.userTexts.filter(text => text.includes('<garcon-script-result>'))).toEqual(results);
        followUp.release();
        expect((await client.waitForTurnTerminal(chatId, next.turnId, { afterIndex: cursor })).type)
          .toBe('agent-run-finished');
        expect(terminals()).toHaveLength(2);
        expect(model.requests()).toHaveLength(5);
        model.assertSettled();
      } finally {
        initial.release();
        receipt.release();
        callback.release();
        followUp.release();
      }
    }, {
      serverEnvironment: environment.serverEnvironment,
      prepareWorkspace: environment.prepareWorkspace,
      prepareControllerWorkspace: prepareScriptWorkspace({ change_target: 'ask' }),
    });
  } finally {
    await environment.dispose();
  }
}, 90_000);

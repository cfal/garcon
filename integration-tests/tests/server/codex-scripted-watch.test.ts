import { expect, test } from 'bun:test';
import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import { parseTranscriptMessages, type TranscriptMessage } from '../../../contract/chat-view.js';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import type { ChatScriptPermissionsInvalidatedMessage } from '../../../contract/ws-events.js';
import type { PrimaryWsServerMessage } from '../../../contract/ws-protocol.js';
import { withTimeout } from '../../support/deferred.js';
import { codexAssistantMessage, codexExecCommandCall } from '../../support/fake-codex-model.js';
import { directScriptRunner, prepareScriptWorkspace, resultFromModelInput, waitForApproval } from '../../support/garcon-script.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { liveCodexRunRequest, liveCodexStartRequest } from '../../support/live-codex.js';
import { reloadUntilNativeContains } from '../../support/live-agent.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';

function scriptEntries(messages: readonly TranscriptMessage[]): TranscriptMessage[] {
  return messages.filter(({ message }) =>
    message.type === 'garcon-script-tool-use'
    || message.type === 'garcon-script-update'
    || (message.type === 'tool-result' && parseGarconScriptResultContent(message.content) !== null));
}

function liveScriptEntries(events: readonly PrimaryWsServerMessage[], chatId: string): TranscriptMessage[] {
  return scriptEntries(events.flatMap(event =>
    event.type === 'chat-messages' && event.chatId === chatId ? event.messages : []));
}

test('watch_child_turns steers one child result into the originating Codex turn after its receipt', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const { model } = environment;
  try {
    await withIntegrationFixture('codex-scripted-watch', async fixture => {
      const { client, directAgents: { openAi: target } } = fixture;
      const chatId = fixture.newChatId();
      const child = fixture.fakeProviders.openAi.holdNext({ lastUserText: 'Synthetic child task' });
      const script = [
        '<garcon-script>',
        `child = start_child_chat("Synthetic child task", agent_id="${target.agentId}",`,
        `  provider_id="${target.provider.providerId}", model="${target.provider.model}", permission_mode="default")`,
        'return watch_child_turns([child])',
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

        const source = script.split('\n').slice(1, -1).join('\n');
        const liveScriptBeforeFollowUp = liveScriptEntries(client.eventsSince(afterIndex), chatId);
        const transcript = await client.getMessages(chatId, { limit: 200 });
        const viewId = transcript.transcriptViewId;
        const committedScript = scriptEntries(transcript.messages);
        expect(committedScript.map(entry => entry.message.type)).toEqual([
          'garcon-script-tool-use', 'tool-result', 'garcon-script-update',
        ]);
        expect(liveScriptBeforeFollowUp).toEqual(committedScript);
        const [useEntry, resultEntry, updateEntry] = committedScript;
        if (!useEntry || !resultEntry || !updateEntry
          || useEntry.message.type !== 'garcon-script-tool-use'
          || resultEntry.message.type !== 'tool-result'
          || updateEntry.message.type !== 'garcon-script-update') {
          throw new Error('Missing committed typed script evidence');
        }
        expect(useEntry.ordinal).toBeLessThan(resultEntry.ordinal);
        expect(resultEntry.ordinal).toBeLessThan(updateEntry.ordinal);
        const toolId = useEntry.message.toolId;
        expect(toolId).toMatch(/^garcon-script:[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
        expect(useEntry.message).toMatchObject({
          type: 'garcon-script-tool-use', toolId, kind: 'ordinary', source: { code: source },
        });
        expect(resultEntry.message).toMatchObject({ type: 'tool-result', toolId, isError: false });
        const resultContent = parseGarconScriptResultContent(resultEntry.message.content);
        if (!resultContent) throw new Error('Missing typed script result content');
        expect(resultContent).toMatchObject({
          type: 'garcon-script-result',
          requestViewId: viewId,
          requestOrdinal: useEntry.ordinal,
          status: 'ok',
          returnKind: 'value',
          effectCount: 2,
        });
        const update = updateEntry.message;
        expect(update).toMatchObject({
          type: 'garcon-script-update',
          toolId,
          updateId: 'watch:1',
          kind: 'watch',
          status: 'ok',
          count: 1,
          requestViewId: viewId,
          requestOrdinal: useEntry.ordinal,
        });
        expect(update.code).toBeUndefined();
        const updateEvidence = JSON.stringify(update);
        for (const privateFragment of [
          '<garcon-script', '<garcon-script-result>', 'Synthetic answer', 'Synthetic child task',
          'watch_id', '"turns"', '"value"', '"effects"', launch.chatId, launch.turnId,
        ]) {
          expect(updateEvidence).not.toContain(privateFragment);
        }

        const redactedWindow = await client.post<{
          transcriptViewId: string;
          messages: unknown;
          truncated: boolean;
        }>('/api/v1/chats/read-window', {
          chatId, limit: 100, includedCategories: ['tool-calls', 'tool-results'],
        });
        expect(redactedWindow.transcriptViewId).toBe(viewId);
        expect(redactedWindow.truncated).toBe(false);
        const redactedMessages = parseTranscriptMessages(redactedWindow.messages);
        if (!redactedMessages) throw new Error('Invalid redacted read-window messages');
        const redactedUse = redactedMessages.find(entry => entry.message.type === 'garcon-script-tool-use');
        const redactedResult = redactedMessages.find(entry => entry.message.type === 'tool-result'
          && parseGarconScriptResultContent(entry.message.content) !== null);
        const redactedUpdate = redactedMessages.find(entry => entry.message.type === 'garcon-script-update');
        expect(redactedUse?.message).toMatchObject({
          type: 'garcon-script-tool-use', toolId, kind: 'ordinary', source: { unavailable: 'redacted' },
        });
        expect(redactedUpdate?.message).toEqual(update);
        if (!redactedResult || redactedResult.message.type !== 'tool-result') {
          throw new Error('Missing redacted script result evidence');
        }
        const redactedResultContent = parseGarconScriptResultContent(redactedResult.message.content);
        expect(redactedResultContent).toMatchObject({
          type: 'garcon-script-result',
          requestViewId: viewId,
          requestOrdinal: useEntry.ordinal,
          status: 'ok',
          returnKind: 'value',
          effectCount: 2,
        });
        expect(redactedResultContent?.executorId).toBeUndefined();
        const redactedEvidence = JSON.stringify(redactedWindow);
        const uniqueSourceLine = 'return watch_child_turns([child])';
        expect(source).toContain(uniqueSourceLine);
        expect(redactedEvidence).not.toContain(uniqueSourceLine);
        for (const privateFragment of [
          '<garcon-script-result>', 'Synthetic answer', 'Synthetic child task', 'watch_id', '"turns"',
        ]) {
          expect(redactedEvidence).not.toContain(privateFragment);
        }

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
        expect(liveScriptEntries(client.eventsSince(afterIndex), chatId)).toEqual(committedScript);
        expect(liveScriptEntries(client.eventsSince(cursor), chatId)).toEqual([]);
        expect(scriptEntries((await client.getMessages(chatId, { limit: 200 })).messages))
          .toEqual(committedScript);
        model.assertSettled();

        await reloadUntilNativeContains(fixture, chatId, 'Follow-up acknowledged');
        const reloaded = await client.getMessages(chatId, { limit: 200 });
        const reloadedViewId = reloaded.transcriptViewId;
        expect(reloadedViewId).not.toBe(viewId);
        const reloadedUses = reloaded.messages.filter(entry => entry.message.type === 'garcon-script-tool-use');
        expect(reloadedUses).toHaveLength(1);
        expect(reloadedUses[0]?.message).toMatchObject({
          type: 'garcon-script-tool-use', kind: 'ordinary', source: { code: source },
        });
        const reloadedUpdates = reloaded.messages.filter(entry => entry.message.type === 'garcon-script-update');
        expect(reloadedUpdates).toEqual([]);
        const reloadedPrimary = reloaded.messages.filter(entry => entry.message.type === 'tool-result'
          && parseGarconScriptResultContent(entry.message.content) !== null);
        expect(reloadedPrimary).toEqual([]);
        const reloadedEvidence = JSON.stringify(reloaded.messages);
        for (const privateFragment of [
          '<garcon-script-result>', 'Synthetic answer', 'watch_id', '"turns"',
        ]) {
          expect(reloadedEvidence).not.toContain(privateFragment);
        }
      } finally {
        initial.release();
        receipt.release();
        callback.release();
        followUp.release();
      }
    }, {
      serverEnvironment: environment.serverEnvironment,
      prepareWorkspace: environment.prepareWorkspace,
      prepareControllerWorkspace: prepareScriptWorkspace(),
    });
  } finally {
    await environment.dispose();
  }
}, 90_000);

test('resume_chat steers an unrelated running turn and preserves its bypass setting', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  const initial = environment.model.scriptHeldStreamTurn([codexAssistantMessage('Initial reply')]);
  const steered = environment.model.scriptHeldTurn([codexAssistantMessage('Steered reply')]);
  try {
    await withIntegrationFixture('script-independent-steering', async fixture => {
      const caller = fixture.newChatId();
      const run = directScriptRunner(fixture, caller, 'steer an independent chat');
      const chatId = fixture.newChatId();
      const turn = await fixture.client.startChat(liveCodexStartRequest({
        chatId, projectPath: fixture.executionDirs.project, command: 'Independent task', permissionMode: 'bypassPermissions',
      }));
      await withTimeout(initial.requested, 15_000, () => 'Missing initial request');
      const receipt = await run(`return resume_chat("${chatId}", "New direction", allow_steer=True)`, async () => {
        const route = '/api/v1/chats/script-permissions';
        const approval = await waitForApproval(() => fixture.client.get<ChatScriptPolicySnapshot>(`${route}?chatId=${caller}`));
        expect(approval.operation.details).toContain(`<garcon-message from="${caller}">\nNew direction\n</garcon-message>`);
        expect(approval.operation.details.join(' ')).toContain('codex (counts as bypassPermissions)');
        await fixture.client.post(`${route}/decision`, { chatId: caller, approvalId: approval.approvalId, decision: 'allow-once' });
      });
      expect(receipt).toMatchObject({ status: 'ok', value: { chat_id: chatId, turn_id: turn.turnId, delivery: 'steered' } });
      const request = await withTimeout(steered.requested, 15_000, () => 'Missing steered request');
      expect(request.lastUserText).toContain(`<garcon-message from="${caller}">\nNew direction\n</garcon-message>`);
      steered.release();
      await fixture.client.waitForTurnTerminal(chatId, turn.turnId);
      expect((await fixture.client.getChatSnapshot(chatId)).chat.permissionMode).toBe('bypassPermissions');
    }, {
      serverEnvironment: environment.serverEnvironment,
      prepareWorkspace: environment.prepareWorkspace,
      prepareControllerWorkspace: prepareScriptWorkspace({ run_chats: 'allow' }),
    });
  } finally {
    initial.release();
    steered.release();
    await environment.dispose();
  }
}, 90_000);

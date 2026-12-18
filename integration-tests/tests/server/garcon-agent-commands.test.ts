import { admission, enableAgentScripts, script, scriptResult, waitForScriptOutcome } from '../../support/agent-scripts.js';
import { scriptKeywords } from '../../support/garcon-script.js';
import { describe, expect, test } from 'bun:test';
import { readFile, writeFile } from 'node:fs/promises';
import { seedCurrentWorkspace } from '../../support/current-workspace.js';
import { join } from 'node:path';
import type { ChatRegistrySnapshot } from '../../support/persisted-chat.js';
import { isRecord } from '../../../contract/json.js';
import type { AgentRunFailedMessage, AgentRunFinishedMessage, ChatMessagesMessage, ChatScriptPermissionsInvalidatedMessage, ScheduledPromptsInvalidatedMessage } from '../../../contract/ws-events.js';
import type { PreamblesMutationResponse, PreamblesSnapshot } from '../../../contract/preambles.js';
import type { ApiProviderCatalogEntry } from '../../../contract/api-providers.js';
import type { ChatScriptPolicySnapshot, WorkspaceScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import type { RemoteSettingsSnapshot } from '../../../contract/settings.js';
import { effectiveExecutorId } from '../../../contract/executors.js';
import { assistantContents, messagesOfType, userContents } from '../../support/chat-assertions.js';
import { FakeOpenAiServer } from '../../support/fake-openai-server.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';
import { INTEGRATION_OPENAI_API_KEY } from '../../support/openai-test-contract.js';

async function scriptReceipt(fixture: IntegrationFixture, chatId: string, cursor: number) {
  const notice = await waitForScriptOutcome(fixture, chatId, cursor);
  const { lastUserText } = await fixture.fakeProviders.openAi.waitForRequest({
    matchesLastUserText: text => {
      if (!text.startsWith('<garcon-script-result>')) return false;
      const { requestViewId, requestOrdinal } = scriptResult(text);
      return requestViewId === notice.requestViewId && requestOrdinal === notice.requestOrdinal;
    },
  });
  const result = scriptResult(lastUserText);
  expect(result).toMatchObject({ requestViewId: notice.requestViewId, requestOrdinal: notice.requestOrdinal, status: notice.status });
  return lastUserText;
}

async function waitForAssistantTerminal(fixture: IntegrationFixture, chatId: string, content: string, cursor: number) {
  const reply = await fixture.client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
      && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === content),
    'final assistant message', { afterIndex: cursor },
  );
  const afterIndex = fixture.client.events().lastIndexOf(reply) + 1;
  expect((await fixture.client.waitForTurnTerminal(chatId, undefined, { afterIndex })).type).toBe('agent-run-finished');
}

async function waitForNamedProviderTerminal(
  fixture: IntegrationFixture, chatId: string, content: string, cursor: number,
  role: 'parent private-result follow-up' | 'accepted child', excludeTurnId?: string,
) {
  const client = fixture.client;
  const answer = await client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId
      && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === content),
    `${role} assistant row`, { afterIndex: cursor },
  );
  const terminalRow = await client.waitForEvent(
    (event): event is ChatMessagesMessage & { turnId: string } =>
      event.type === 'chat-messages' && event.chatId === chatId && event.turnId !== undefined
      && event.turnId !== excludeTurnId,
    `${role} committed terminal row`, { afterIndex: client.events().lastIndexOf(answer) + 1 },
  );
  const terminal = await client.waitForEvent(
    (event): event is AgentRunFinishedMessage | AgentRunFailedMessage =>
      (event.type === 'agent-run-finished' || event.type === 'agent-run-failed')
      && event.chatId === chatId && event.turnId === terminalRow.turnId,
    `${role} agent-run-finished`, { afterIndex: client.events().lastIndexOf(terminalRow) + 1 },
  );
  expect(terminal).toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
  return terminal;
}

describe('assistant start and schedule commands', () => {
  test('migrates a disabled resumeAgent gate to Global resume, stop and removal denials', async () => {
    await withIntegrationFixture('resume-agent-denials', async fixture => {
      const path = '/api/v1/script-permissions/workspace';
      const denials = { resume_chat: 'deny', stop_chat: 'deny', delete_chat: 'deny' };
      const migrated = { masterEnabled: true, scriptPolicyConfigured: false, scriptsEnabled: false, scriptDefaults: denials };
      const disk = JSON.parse(await readFile(join(fixture.dirs.workspace, 'project-settings.json'), 'utf8'));
      expect(disk.features.agentCommands).not.toHaveProperty('resumeAgent');
      expect(disk).toMatchObject({ scriptPolicyConfigured: false, scriptPermissions: { scriptDefaults: denials } });
      expect(await fixture.client.get<WorkspaceScriptPolicySnapshot>(path)).toMatchObject(migrated);
      await fixture.restartGarcon();
      const { client, fakeProviders: { openAi } } = fixture;
      expect(await client.get<WorkspaceScriptPolicySnapshot>(path)).toMatchObject(migrated);
      await enableAgentScripts(fixture);
      expect(await client.get<WorkspaceScriptPolicySnapshot>(path)).toMatchObject({
        ...migrated, scriptPolicyConfigured: true, scriptsEnabled: true,
      });

      const parent = fixture.newChatId();
      const content = 'Delegate a synthetic task under the migrated defaults.';
      const childPrompt = 'Keep this synthetic task active.';
      const initial = openAi.holdNext({ lastUserText: content });
      const child = openAi.holdNext({ lastUserText: childPrompt });
      const acknowledgment = openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
      const cursor = client.markEvents();
      const started = await client.startDirectChat({
        chatId: parent, content, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi,
      });
      await initial.received;
      expect(await client.get<ChatScriptPolicySnapshot>(`/api/v1/chats/script-permissions?chatId=${parent}`)).toMatchObject({
        scriptPermissions: { mode: 'global' },
        effective: {
          start_chat: { value: 'allow' }, resume_chat: { value: 'deny' },
          stop_chat: { value: 'deny' }, delete_chat: { value: 'deny' },
        },
      });
      initial.releaseText(script(`return start_chat(${JSON.stringify(childPrompt)}, ref="migration")`));
      await client.waitForTurnTerminal(parent, started.turnId, { afterIndex: cursor });
      const admitted = admission((await acknowledgment.received).lastUserText, 'migration');
      await child.received;
      const stopCursor = client.markEvents();
      acknowledgment.releaseText(script(`return stop_chat("${admitted.chatId}")`));
      const receipt = await scriptReceipt(fixture, parent, stopCursor);
      expect(scriptResult(receipt)).toMatchObject({ status: 'error', error: { code: 'PERMISSION_DENIED' }, effects: [] });
      await waitForAssistantTerminal(fixture, parent, `echo:${receipt}`, stopCursor);
      expect(child.releaseText('Synthetic task finished normally.')).toBe(true);
      expect(await client.waitForTurnTerminal(admitted.chatId, admitted.turnId, { afterIndex: cursor }))
        .toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
    }, { prepareControllerWorkspace: async ({ workspace }) => {
      await seedCurrentWorkspace(workspace);
      await writeFile(join(workspace, 'project-settings.json'), JSON.stringify({
        features: { agentCommands: { resumeAgent: false } },
      }));
    } });
  }, 60_000);

  test('honors a saved chat ID denial after restart with scripts off and discovery previously enabled', async () => {
    await withIntegrationFixture('chat-id-policy-restart', async fixture => {
      const path = '/api/v1/script-permissions/workspace';
      const settings = await fixture.client.get<RemoteSettingsSnapshot>('/api/v1/app/settings');
      expect(settings.features.agentCommands.chatIdDiscovery).toBe(true);
      const { masterEnabled, scriptPolicyConfigured, ...policy } = await fixture.client.get<WorkspaceScriptPolicySnapshot>(path);
      expect(masterEnabled).toBe(true);
      expect(scriptPolicyConfigured).toBe(false);
      expect(policy.scriptsEnabled).toBe(false);
      const saved = await fixture.client.put<WorkspaceScriptPolicySnapshot>(path, {
        ...policy, configureScriptPolicy: true, scriptsEnabled: false,
        scriptDefaults: { ...policy.scriptDefaults, chat_id: 'deny' },
      });
      expect(saved).toMatchObject({ scriptPolicyConfigured: true, scriptsEnabled: false, scriptDefaults: { chat_id: 'deny' } });
      await fixture.restartGarcon();
      const { client, fakeProviders: { openAi } } = fixture;
      expect(await client.get<WorkspaceScriptPolicySnapshot>(path)).toMatchObject({
        masterEnabled: true, scriptPolicyConfigured: true, scriptsEnabled: false, scriptDefaults: { chat_id: 'deny' },
      });
      const chatId = fixture.newChatId();
      const content = 'Request the synthetic chat identity after restart.';
      const initial = openAi.holdNext({ lastUserText: content });
      const cursor = client.markEvents();
      const turn = await client.startDirectChat({
        chatId, content, projectPath: fixture.executionDirs.project, agent: fixture.directAgents.openAi,
      });
      await initial.received;
      expect(initial.releaseText('<garcon-get-chat-id />')).toBe(true);
      expect(await client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex: cursor }))
        .toMatchObject({ type: 'agent-run-finished', outcome: 'finished' });
      const deadline = performance.now() + 10_000;
      while (!fixture.garcon.logs.some(line => line.includes('operation mode=ChatId family=ChatId') && line.includes('denied: 1'))) {
        if (performance.now() >= deadline) throw new Error('Missing controller decision denying chat ID disclosure');
        await Bun.sleep(20);
      }
      const history = await client.getMessages(chatId);
      expect(assistantContents(history.messages)).toEqual([]);
      expect(messagesOfType(history.messages, 'transcript-notice')).toEqual([]);
      expect(openAi.requests().map(request => request.lastUserText)).toEqual([content]);
    }, { serverEnvironment: { GARCON_LOG_LEVEL: 'info' } });
  }, 60_000);

  test('keeps retired actions inert before and after script opt-in while identity and Python work', async () => {
    await withIntegrationFixture('retired-actions', async (fixture) => {
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const path = '/api/v1/script-permissions/workspace';
      const scheduleTag = '<garcon-schedule in="10m" />';
      const chatIdTag = '<garcon-get-chat-id />';
      const dispatch = async (content: string, answer: string) => {
        const chatId = fixture.newChatId();
        const reply = fakeProviders.openAi.holdNext({ lastUserText: content });
        const cursor = client.markEvents();
        const turn = await client.startDirectChat({
          chatId, content, projectPath: executionDirs.project, agent: directAgents.openAi,
        });
        await reply.received;
        expect(reply.releaseText(answer)).toBe(true);
        expect(await client.waitForTurnTerminal(chatId, turn.turnId, { afterIndex: cursor }))
          .toMatchObject({ type: 'agent-run-finished' });
        return { chatId, cursor };
      };
      const expectChatIdReply = async ({ chatId, cursor }: Awaited<ReturnType<typeof dispatch>>) => {
        await waitForAssistantTerminal(fixture, chatId, `echo:<garcon-chat-id>${chatId}</garcon-chat-id>`, cursor);
        const transcript = await client.getMessages(chatId);
        expect(messagesOfType(transcript.messages, 'transcript-notice').map(({ detail }) => detail?.type))
          .toContain('chat-id-disclosure');
      };
      const target = await dispatch('Prepare a synthetic recipient.', 'Ready.');
      const retired = [
        scheduleTag,
        '<garcon-start-agent ref="example">Synthetic child task.</garcon-start-agent>',
        `<garcon-resume-agent chat-id="${target.chatId}" ref="example">Synthetic continuation.</garcon-resume-agent>`,
        `<garcon-send-message to="${target.chatId}" hide-sender="false">Synthetic message.</garcon-send-message>`,
        `<garcon-stop-agent chat-id="${target.chatId}" remove="true" />`,
        '<garcon-ticket-create ref="example">{"title":"Synthetic ticket","project":"Synthetic"}</garcon-ticket-create>',
        '<garcon-ticket-list />',
        '<garcon-get-chat-id/>',
        `<garcon-message from="${target.chatId}">Synthetic incoming text.</garcon-message>`,
      ];
      const assertInert = async (phase: string) => {
        const before = fakeProviders.openAi.requests().length;
        const chats = (await client.listChats()).sessions.length;
        for (const [index, output] of retired.entries()) {
          const { chatId } = await dispatch(`Synthetic ${phase} example ${index}`, output);
          const history = await client.getMessages(chatId);
          expect(assistantContents(history.messages)).toEqual([output]);
          expect(messagesOfType(history.messages, 'transcript-notice')).toEqual([]);
          const notices = probeTranscriptLedger(transcriptLedgerPath(fixture.dirs.workspace, chatId))
            .filter(row => row.kind === 'notice' && isRecord(row.value.detail) && String(row.value.detail.type).endsWith('-request'));
          expect(notices).toEqual([]);
        }
        expect(fakeProviders.openAi.requests()).toHaveLength(before + retired.length);
        expect((await client.listChats()).sessions).toHaveLength(chats + retired.length);
        expect((await client.getScheduledPrompts()).prompts).toEqual([]);
        expect(await client.get('/api/v1/tickets')).toMatchObject({ items: [] });
        expect(assistantContents((await client.getMessages(target.chatId)).messages)).toEqual(['Ready.']);
      };
      await assertInert('default');
      await expectChatIdReply(await dispatch('Synthetic Chat ID before opt-in', chatIdTag));
      const { masterEnabled, scriptPolicyConfigured, ...policy } =
        await client.get<WorkspaceScriptPolicySnapshot>(path);
      expect(masterEnabled).toBe(true);
      expect(scriptPolicyConfigured).toBe(false);
      expect(policy.scriptsEnabled).toBe(false);
      const saved = await client.put<WorkspaceScriptPolicySnapshot>(path, {
        ...policy, configureScriptPolicy: true,
      });
      expect(saved).toEqual({ ...policy, masterEnabled, scriptPolicyConfigured: true, policyRevision: saved.policyRevision });
      expect(saved.policyRevision).not.toBe(policy.policyRevision);
      expect(await client.get<WorkspaceScriptPolicySnapshot>(path)).toEqual(saved);

      await expectChatIdReply(await dispatch('Synthetic Chat ID after exact save', chatIdTag));
      await enableAgentScripts(
        fixture,
        { schedule: 'ask', manage_schedules: 'allow', start_chat: 'allow', send_message: 'allow', write_tickets: 'allow' },
        { allowWorkspaceReads: true },
      );
      await assertInert('enabled');
      await expectChatIdReply(await dispatch('Synthetic Chat ID with Python enabled', chatIdTag));
      const identity = script('return chat_id()');
      const active = await dispatch('Synthetic Python ID', identity);
      const result = await scriptReceipt(fixture, active.chatId, active.cursor);
      expect(scriptResult(result)).toMatchObject({ status: 'ok', value: active.chatId, effects: [] });
      await waitForAssistantTerminal(fixture, active.chatId, `echo:${result}`, active.cursor);
      const schedule = await dispatch('Synthetic schedule after opt-in', script('return create_schedule(after="10m")'));
      const chatPolicyPath = '/api/v1/chats/script-permissions';
      await client.waitForEvent(
        (event): event is ChatScriptPermissionsInvalidatedMessage =>
          event.type === 'chat-script-permissions-invalidated' && event.chatId === schedule.chatId,
        'the script schedule approval', { afterIndex: schedule.cursor },
      );
      const { approval, effective } = await client.get<ChatScriptPolicySnapshot>(`${chatPolicyPath}?chatId=${schedule.chatId}`);
      if (!approval) throw new Error('Missing pending approval for the script schedule');
      expect(effective.chat_id.value).toBe('allow');
      expect(effective.schedule.value).toBe('ask');
      expect(approval.operation.summary).toBe('create_schedule');
      expect(approval.operation.details).toContain(`Chat ${schedule.chatId}`);
      expect((await client.getScheduledPrompts()).prompts).toEqual([]);
      const denied = await client.post<ChatScriptPolicySnapshot>(`${chatPolicyPath}/decision`, {
        chatId: schedule.chatId, approvalId: approval.approvalId, decision: 'deny',
      });
      expect(denied.approval).toBeNull();
      const notice = await waitForScriptOutcome(fixture, schedule.chatId, schedule.cursor);
      expect(notice).toMatchObject({ status: 'error', code: 'USER_DENIED', effectCount: 0 });
      const deniedReply = await fakeProviders.openAi.waitForRequest({ matchesLastUserText: text => text.includes('USER_DENIED') });
      await waitForAssistantTerminal(fixture, schedule.chatId, `echo:${deniedReply.lastUserText}`, schedule.cursor);
      expect((await client.getScheduledPrompts()).prompts).toEqual([]);
    });
  }, 45_000);

  test('gates script provider-model delegation through ChangeTarget after policy cutover', async () => {
    const alternate = FakeOpenAiServer.start();
    try {
      await withIntegrationFixture('script-provider-model-change-target', async (fixture) => {
        const { client, directAgents, fakeProviders, executionDirs } = fixture;
        const agent = directAgents.openAi;
        const target = await client.createOpenAiProvider(alternate.baseUrl);
        const workspacePath = '/api/v1/script-permissions/workspace';
        const { masterEnabled, scriptPolicyConfigured, ...policy } = await client.get<WorkspaceScriptPolicySnapshot>(workspacePath);
        expect(masterEnabled).toBe(true);
        expect(scriptPolicyConfigured).toBe(false);
        const saved = await client.put<WorkspaceScriptPolicySnapshot>(workspacePath, {
          ...policy, scriptsEnabled: true,
        });
        expect(saved).toMatchObject({ scriptPolicyConfigured: true, scriptsEnabled: true });

        const parent = fixture.newChatId();
        const prompt = 'Evaluate synthetic script provider-model delegation.';
        const childPrompt = 'Synthetic child task through the alternate provider.';
        const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
        const cursor = client.markEvents();
        const started = await client.startDirectChat({ chatId: parent, content: prompt, projectPath: executionDirs.project, agent });
        expect((await held.received).body.model).toBe(agent.provider.model);
        expect(held.releaseText(`<garcon-script>return start_chat("${childPrompt}", ref="provider-model", provider_id="${target.providerId}", model="${target.model}")</garcon-script>`)).toBe(true);
        expect((await client.waitForTurnTerminal(parent, started.turnId, { afterIndex: cursor })).type).toBe('agent-run-finished');
        await client.waitForEvent(
          (event): event is ChatScriptPermissionsInvalidatedMessage =>
            event.type === 'chat-script-permissions-invalidated' && event.chatId === parent,
          'script provider-model ChangeTarget approval', { afterIndex: cursor },
        );
        const chatPath = '/api/v1/chats/script-permissions';
        const { approval, effective } = await client.get<ChatScriptPolicySnapshot>(`${chatPath}?chatId=${parent}`);
        if (!approval) throw new Error('Missing ChangeTarget approval for the script provider-model route');
        expect(effective.start_chat.value).toBe('allow');
        expect(effective.change_target.value).toBe('ask');
        expect(approval.operation.summary).toBe('Start a delegated child');
        expect(approval.operation.details).toEqual(expect.arrayContaining([
          `${agent.agentId} on ${client.executorId}`, `${target.model} / default`, childPrompt,
        ]));
        expect((await client.listChats()).sessions.map(({ id }) => id)).toEqual([parent]);
        expect(alternate.requests()).toHaveLength(0);
        expect(fakeProviders.openAi.requests().some(({ lastUserText }) => lastUserText === childPrompt)).toBe(false);
        await client.post(`${chatPath}/decision`, { chatId: parent, approvalId: approval.approvalId, decision: 'allow-once' });

        const result = await scriptReceipt(fixture, parent, cursor);
        const outcome = admission(result, 'provider-model');
        expect((await alternate.waitForRequest({ lastUserText: childPrompt })).body.model).toBe(target.model);
        const { chat } = await client.getChatSnapshot(outcome.chatId);
        expect(effectiveExecutorId(chat.executorId)).toBe(client.executorId);
        expect(chat).toMatchObject({
          agentId: agent.agentId, apiProviderId: target.providerId, modelEndpointId: target.endpointId,
          modelProtocol: target.protocol, model: target.model, permissionMode: 'default',
        });
        expect((await client.listChats()).sessions.filter(({ parentChatId }) => parentChatId === parent).map(({ id }) => id)).toEqual([outcome.chatId]);
        expect((await client.waitForTurnTerminal(outcome.chatId, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
        await fakeProviders.openAi.waitForRequest({ lastUserText: result });
        await waitForAssistantTerminal(fixture, parent, `echo:${result}`, cursor);
        expect(alternate.requests()).toHaveLength(1);
        expect(fakeProviders.openAi.requests().some(({ lastUserText }) => lastUserText === childPrompt)).toBe(false);
        alternate.assertNoProtocolViolations();
      });
    } finally {
      alternate.stop();
    }
  }, 60_000);

  test.each(['inherited', 'model-only', 'provider-model', 'native-only'])('resolves delegated %s selection through the server and persistence', async (selection) => {
    await withIntegrationFixture(`agent-command-selection-${selection}`, async (fixture) => {
      await enableAgentScripts(fixture, { start_chat: 'allow', change_target: 'allow' });
      const original = fixture.directAgents.openAi;
      const provider = await fixture.client.post<ApiProviderCatalogEntry>(`/api/v1/api-providers?executorId=${fixture.client.executorId}`, {
        templateId: 'custom', label: 'Synthetic Selection', endpoint: {
          protocol: 'openai-compatible', baseUrl: `${fixture.fakeProviders.openAi.baseUrl}/v1`,
          apiKey: INTEGRATION_OPENAI_API_KEY, capabilities: { chatCompletions: true, responses: false },
          defaultModel: original.provider.model,
          models: [
            { value: original.provider.model, label: 'Original' }, { value: 'synthetic-alternate', label: 'Alternate' },
          ], supportsImages: false, modelDiscovery: 'none',
        },
      });
      const endpoint = provider.endpoints[0]!;
      const source = fixture.newChatId();
      const prompt = 'Delegate using the selected configuration.';
      const childPrompt = 'Synthetic selection child task.';
      const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
      const cursor = fixture.client.markEvents();
      const parentRequest = fixture.client.directStartRequest({
        chatId: source, content: prompt, projectPath: fixture.dirs.project, agent: original,
      });
      await fixture.client.startChat({ ...parentRequest, apiProviderId: provider.id, modelEndpointId: endpoint.id });
      await held.received;
      let attributes: Record<string, string> = {};
      let expectedProvider = provider.id;
      let expectedEndpoint = endpoint.id;
      let expectedModel = original.provider.model;
      if (selection === 'model-only') {
        attributes = { model: 'synthetic-alternate' }; expectedModel = 'synthetic-alternate';
      } else if (selection === 'provider-model') {
        attributes = { provider_id: original.provider.providerId, model: original.provider.model };
        expectedProvider = original.provider.providerId; expectedEndpoint = original.provider.endpointId;
      } else if (selection === 'native-only') {
        attributes = { agent_id: original.agentId, model: original.provider.model };
      }
      held.releaseText(script(`return start_chat(${JSON.stringify(childPrompt)}, ${scriptKeywords({ ref: 'selection', ...attributes })})`));
      const commandResult = await scriptReceipt(fixture, source, cursor);
      if (selection === 'native-only') {
        expect(scriptResult(commandResult)).toMatchObject({ status: 'error', error: { code: 'START_REFUSED' } });
      } else {
        const outcome = admission(commandResult, 'selection');
        const request = await fixture.fakeProviders.openAi.waitForRequest({ lastUserText: childPrompt });
        expect(request.body.model).toBe(expectedModel);
        const persisted: ChatRegistrySnapshot = JSON.parse(await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8'));
        expect(persisted.sessions[outcome.chatId]).toMatchObject({
          agentId: original.agentId, model: expectedModel,
          apiProviderId: expectedProvider, modelEndpointId: expectedEndpoint, modelProtocol: original.provider.protocol,
          thinkingMode: parentRequest.thinkingMode, permissionMode: parentRequest.permissionMode,
          agentSettingsById: { [original.agentId]: original.agentSettings },
          projectPath: fixture.dirs.project, parentChatId: source, lineage: null,
          preambleSelection: { revision: 0, orderedPreambleIds: [] },
        });
        const childTerminal = await fixture.client.waitForTurnTerminal(outcome.chatId, undefined, { afterIndex: cursor });
        expect(childTerminal.type).toBe('agent-run-finished');
        await fixture.client.waitForProcessing(outcome.chatId, false, { afterIndex: cursor });
      }
      await fixture.fakeProviders.openAi.waitForRequest({ lastUserText: commandResult });
      if (selection !== 'native-only') {
        await waitForAssistantTerminal(fixture, source, `echo:${commandResult}`, cursor);
      }
      await fixture.restartGarcon();
      expect((await fixture.client.listChats()).sessions).toHaveLength(selection === 'native-only' ? 1 : 2);
      expect(userContents((await fixture.client.getMessages(source)).messages)).toEqual([prompt]);
      if (selection === 'native-only') {
        expect(fixture.fakeProviders.openAi.requests().some((request) => request.lastUserText === childPrompt)).toBe(false);
      }
    });
  }, 60_000);

  test.each([['false', false], ['true', true]] as const)('resolves provider display names before child admission (ambiguous: %s)', async (_label, ambiguous) => {
    await withIntegrationFixture(`agent-command-provider-name-${ambiguous}`, async (fixture) => {
      const agent = fixture.directAgents.openAi;
      await enableAgentScripts(fixture, { start_chat: 'allow', change_target: 'allow' });
      if (ambiguous) await fixture.client.createOpenAiProvider(fixture.fakeProviders.openAi.baseUrl);
      const providerName = (await fixture.client.listAgentCatalog()).apiProviders
        .find((provider) => provider.id === agent.provider.providerId)?.label;
      if (!providerName) throw new Error('Missing fixture provider');
      const source = fixture.newChatId();
      const prompt = 'Request a child through a named provider.';
      const childPrompt = 'Synthetic named-provider child task.';
      const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
      const cursor = fixture.client.markEvents();
      const start = await fixture.client.startDirectChat({ chatId: source, content: prompt, projectPath: fixture.dirs.project, agent });
      await held.received;
      held.releaseText(`<garcon-script>return start_chat("${childPrompt}", ref="named-provider", agent_id="${agent.agentId}", provider_id="${providerName}", model="${agent.provider.model}")</garcon-script>`);
      const receipt = await scriptReceipt(fixture, source, cursor);
      const outcome = ambiguous ? undefined : admission(receipt, 'named-provider');
      if (!outcome) {
        expect(scriptResult(receipt)).toMatchObject({ status: 'error', error: { code: 'START_REFUSED' }, effects: [] });
      } else {
        expect((await fixture.fakeProviders.openAi.waitForRequest({ lastUserText: childPrompt })).lastUserText).toBe(childPrompt);
        const persisted: ChatRegistrySnapshot = JSON.parse(await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8'));
        expect(persisted.sessions[outcome.chatId]).toMatchObject({
          apiProviderId: agent.provider.providerId, modelEndpointId: agent.provider.endpointId,
          parentChatId: source,
          lineage: null,
        });
      }
      const control = await fixture.fakeProviders.openAi.waitForRequest({ lastUserText: receipt });
      expect(control.lastUserText).toBe(receipt);
      expect((await fixture.client.listChats()).sessions).toHaveLength(ambiguous ? 1 : 2);
      if (ambiguous) expect(fixture.fakeProviders.openAi.requests().some((request) => request.lastUserText === childPrompt)).toBe(false);
      expect(userContents((await fixture.client.getMessages(source)).messages)).toEqual([prompt]);
      if (outcome) {
        expect(start.turnId).toBeString();
        const terminals = await Promise.all([
          waitForNamedProviderTerminal(fixture, source, `echo:${receipt}`, cursor,
            'parent private-result follow-up', start.turnId),
          waitForNamedProviderTerminal(fixture, outcome.chatId, `echo:${childPrompt}`, cursor, 'accepted child'),
        ]);
        for (const { chatId, turnId } of terminals) {
          const completions = fixture.client.events().slice(cursor).filter(event =>
            (event.type === 'agent-run-finished' || event.type === 'agent-run-failed')
            && event.chatId === chatId && event.turnId === turnId);
          expect(completions).toHaveLength(1);
        }
      }
    });
  }, 60_000);

  test('does not dispatch schedules from malformed or nested assistant markup', async () => {
    await withIntegrationFixture('agent-command-nested-schedules', async fixture => {
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const requests = (chatId: string) => probeTranscriptLedger(transcriptLedgerPath(fixture.dirs.workspace, chatId))
        .flatMap(({ kind, value }) => kind === 'notice' && isRecord(value.detail)
          && typeof value.detail.type === 'string' && value.detail.type.endsWith('-request') ? [value.detail] : []);
      const nested = '<garcon-schedule in="1m" />';
      const leading = '<garcon-start-agent ref="task">Example.</garcon-start-agent>';
      const invalid = [
        `<garcon-start-agent\n${nested}\n<garcon-schedule in="5m" />`,
        `Answer\n<garcon-schedule>\n~~~xml\n</garcon-schedule>\n${nested}`,
        `${leading}\n${nested}\n<garcon-resume-agent ref="sibling" chat-id="2222222222222222">Unbalanced </garcon-start-agent></garcon-resume-agent>`,
        `${leading}\n${nested}\n<garcon-ticket-create ref="example">Unmatched </garcon-start-agent> closer.</garcon-ticket-create>`,
      ];
      const respond = async (output: string) => {
        const chatId = fixture.newChatId();
        const prompt = `Synthetic schedule markup ${chatId}`;
        const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
        const cursor = client.markEvents();
        const start = await client.startDirectChat({
          chatId, agent: directAgents.openAi, projectPath: executionDirs.project, content: prompt,
        });
        await held.received;
        expect(held.releaseText(output)).toBe(true);
        expect(await client.waitForTurnTerminal(chatId, start.turnId, { afterIndex: cursor }))
          .toMatchObject({ type: 'agent-run-finished' });
        return { chatId, cursor };
      };
      for (const output of invalid) {
        const { chatId } = await respond(output);
        const transcript = await client.getMessages(chatId);
        expect(assistantContents(transcript.messages)).toContain(output);
        expect(requests(chatId)).toEqual([]);
        expect((await client.getScheduledPrompts()).prompts).toEqual([]);
      }

      const literal = `<example broken="\n${nested}`;
      await enableAgentScripts(fixture, { schedule: 'allow', manage_schedules: 'allow' }, { allowWorkspaceReads: true });
      const { chatId, cursor } = await respond(`Answer\n${script(`return create_schedule(after="10m", body=${JSON.stringify(literal)})`)}`);
      expect(await waitForScriptOutcome(fixture, chatId, cursor)).toMatchObject({ status: 'ok', effectCount: 1 });
      expect(assistantContents((await client.getMessages(chatId)).messages)).toContain('Answer');
      expect(requests(chatId)).toMatchObject([{ type: 'script-request' }]);
      expect((await client.getScheduledPrompts()).prompts).toHaveLength(1);
    });
  }, 45_000);

  test('claims a minute recurrence while the source is busy and applies its queue or skip policy', async () => {
    await withIntegrationFixture('agent-command-recurring-busy', async fixture => {
      await enableAgentScripts(fixture, { schedule: 'allow', manage_schedules: 'allow', start_chat: 'allow' }, { allowWorkspaceReads: true });
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const model = fakeProviders.openAi;
      const minute = 60_000;
      const now = Date.now();
      let due = Math.floor(now / minute) * minute + minute;
      if (due - now < 20_000) due += minute;
      const first = new Date(due).toISOString();
      const next = new Date(due + 5 * minute).toISOString();
      const cursor = client.markEvents();
      const scenarios = [];
      for (const busyBehavior of ['queue', 'skip'] as const) {
        const chatId = fixture.newChatId();
        const prompt = `Synthetic schedule ${busyBehavior}`;
        const held = model.holdNext({ lastUserText: prompt });
        const start = await client.startDirectChat({
          chatId, agent: directAgents.openAi, projectPath: executionDirs.project, content: prompt,
        });
        await held.received;
        const acknowledgment = model.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') });
        held.releaseText(script(`return create_schedule(at="${first}", every="5m", busy="${busyBehavior}", body="Inspect {{chat_id}} & report.")`));
        const result = scriptResult((await acknowledgment.received).lastUserText);
        const id = (result.value as { schedule_id?: unknown })?.schedule_id;
        if (typeof id !== 'string') throw new Error('Schedule was not created');
        expect(result).toMatchObject({
          status: 'ok',
          effects: [{ kind: 'workspace', operation: 'create_schedule', status: 'accepted', callIndex: 0 }],
          value: { schedule_id: id, next_run_at: first },
        });
        await client.waitForTurnTerminal(chatId, start.turnId, { afterIndex: cursor });
        scenarios.push({ chatId, prompt, busyBehavior, id, acknowledgment,
          scheduledInput: `<garcon-schedule-action>\nInspect ${chatId} &amp; report.\n</garcon-schedule-action>` });
      }
      const before = await client.getScheduledPrompts();
      expect(before.prompts.map(({ schedule }) => schedule.nextRunAt)).toEqual([first, first]);
      await client.waitForEventCount((event): event is ScheduledPromptsInvalidatedMessage =>
        event.type === 'scheduled-prompts-invalidated' && event.reason === 'executed',
      2, 'both recurring occurrences claimed', { afterIndex: cursor, timeoutMs: 95_000 });
      const after = await client.getScheduledPrompts();
      for (const scenario of scenarios) {
        const { chatId, prompt, busyBehavior, id, scheduledInput } = scenario;
        expect(after.prompts.find(schedule => schedule.id === id)).toMatchObject({
          schedule: { nextRunAt: next, intervalMinutes: 5 }, target: { chatId, busyBehavior },
        });
        expect(after.runLog.filter(entry => entry.scheduledPromptId === id)).toMatchObject([
          { chatId, outcome: busyBehavior === 'queue' ? 'queued' : 'skipped-busy' },
        ]);
        expect(userContents((await client.getMessages(chatId)).messages)).toEqual([prompt]);
        expect((await client.getExecutionControl(chatId)).queue.entries.map(entry => entry.content))
          .toEqual(busyBehavior === 'queue' ? [scheduledInput] : []);
        expect((await client.getChatSnapshot(chatId)).chat).toMatchObject({
          agentId: directAgents.openAi.agentId, model: directAgents.openAi.provider.model, permissionMode: 'default',
        });
      }
      for (const scenario of scenarios) scenario.acknowledgment.releaseText('Synthetic confirmation.');
      const queued = scenarios.find(({ busyBehavior }) => busyBehavior === 'queue')!;
      const request = await model.waitForRequest({ lastUserText: queued.scheduledInput });
      expect(request.lastUserText).toBe(queued.scheduledInput);
      await waitForAssistantTerminal(fixture, queued.chatId, `echo:${queued.scheduledInput}`, cursor);
      expect(userContents((await client.getMessages(queued.chatId)).messages)).toEqual([queued.prompt, queued.scheduledInput]);
    });
  }, 120_000);

  test('delivers an empty scheduled action through the actual UTC cron job as ordinary same-chat input', async () => {
    await withIntegrationFixture('agent-command-cron-delivery', async (fixture) => {
      await enableAgentScripts(fixture, { schedule: 'allow', manage_schedules: 'allow', start_chat: 'allow' }, { allowWorkspaceReads: true });
      const agent = fixture.directAgents.openAi;
      const source = fixture.newChatId();
      const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: 'Schedule the synthetic action.' });
      const action = fixture.fakeProviders.openAi.holdNext({ lastUserText: '<garcon-schedule-action />' });
      const cursor = fixture.client.markEvents();
      await fixture.client.startDirectChat({ chatId: source, content: 'Schedule the synthetic action.', projectPath: fixture.dirs.project, agent });
      await held.received;
      const now = Date.now();
      let next = Math.floor(now / 60_000) * 60_000 + 60_000;
      if (next - now < 10_000) next += 60_000;
      held.releaseText(script(`return create_schedule(at="${new Date(next).toISOString()}")`));
      expect(await waitForScriptOutcome(fixture, source, cursor)).toMatchObject({ status: 'ok', effectCount: 1 });
      const received = await fixture.fakeProviders.openAi.waitForRequest(
        { lastUserText: '<garcon-schedule-action />' }, { timeoutMs: 90_000 },
      );
      expect(received.lastUserText).toBe('<garcon-schedule-action />');
      action.releaseText('Scheduled action complete.');
      expect(userContents((await fixture.client.getMessages(source)).messages))
        .toEqual(['Schedule the synthetic action.', '<garcon-schedule-action />']);
      expect((await fixture.client.listChats()).sessions).toHaveLength(1);
      expect((await fixture.client.getScheduledPrompts()).prompts).toEqual([]);
      if (process.env.GARCON_TEST_TRACE_DIR) {
        await waitForAssistantTerminal(fixture, source, 'Scheduled action complete.', cursor);
        await fixture.client.ping();
      }
    });
  }, 120_000);
  test.each([['false', false], ['true', true]] as const)('creates one independent child with persisted parentage and schedules wrapped input in the source chat (held acknowledgment: %s)', async (_label, holdAcknowledgment) => {
    await withIntegrationFixture(`agent-command-creation-${holdAcknowledgment}`, async (fixture) => {
      await enableAgentScripts(fixture, { schedule: 'allow', manage_schedules: 'allow', start_chat: 'allow' }, { allowWorkspaceReads: true });
      const agent = fixture.directAgents.openAi;
      const source = fixture.newChatId();
      const prompt = 'Start a synthetic child and schedule a follow-up.';
      const childPrompt = 'Perform the independent synthetic task.';
      const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
      const child = fixture.fakeProviders.openAi.holdNext({ lastUserText: childPrompt });
      const firstAcknowledgment = holdAcknowledgment ? fixture.fakeProviders.openAi.holdNext({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') }) : null;
      const cursor = fixture.client.markEvents();
      const started = await fixture.client.startDirectChat({ chatId: source, content: prompt, projectPath: fixture.dirs.project, agent });
      await held.received;
      held.releaseText(script([
        `child = start_chat("${childPrompt}", ref="task")`,
        'scheduled = create_schedule(every="5m", body="Review task {{chat_id}} & report.")',
        'return [child, scheduled]',
      ].join('\n')));
      const [notice, childRequest, acknowledgment] = await Promise.all([
        waitForScriptOutcome(fixture, source, cursor), child.received,
        fixture.fakeProviders.openAi.waitForRequest({ matchesLastUserText: text => text.startsWith('<garcon-script-result>') }),
      ]);
      expect(notice).toMatchObject({ status: 'ok', effectCount: 2, requestOrdinal: 3 });
      const result = scriptResult(acknowledgment.lastUserText);
      const scheduleValue = (result.value as [{ chat_id?: unknown }, { schedule_id?: unknown; next_run_at?: unknown }])[1];
      const scheduleId = scheduleValue?.schedule_id;
      if (typeof scheduleId !== 'string') throw new Error('Missing created schedule ID');
      expect(result).toMatchObject({ requestViewId: notice.requestViewId, requestOrdinal: notice.requestOrdinal, status: 'ok',
        effects: [{ kind: 'start_chat', ref: 'task', status: 'accepted', callIndex: 0 },
          { kind: 'workspace', operation: 'create_schedule', status: 'accepted', callIndex: 1 }],
        value: [{ chat_id: result.effects[0]?.chatId }, { schedule_id: scheduleId, revision: 1 }],
      });
      expect(typeof scheduleValue.next_run_at).toBe('string');
      const startOutcome = result.effects[0]!;
      expect(childRequest.lastUserText).toBe(childPrompt);
      child.releaseText('Synthetic child complete.');
      const chats = await fixture.client.listChats();
      expect(chats.sessions).toHaveLength(2);
      const created = chats.sessions.find((chat) => chat.id === startOutcome.chatId);
      expect(created).toMatchObject({ parentChatId: source, lineage: null, projectPath: fixture.dirs.project, permissionMode: 'default' });
      const schedules = await fixture.client.getScheduledPrompts();
      expect(schedules.prompts).toHaveLength(1);
      expect(schedules.prompts[0]).toMatchObject({
        target: { type: 'existing-chat', chatId: source, busyBehavior: 'queue' },
        prompt: '<garcon-schedule-action>\nReview task {{chat_id}} &amp; report.\n</garcon-schedule-action>',
      });
      await fixture.client.waitForTurnTerminal(source, started.turnId, { afterIndex: cursor });
      const transcript = await fixture.client.getMessages(source);
      expect(userContents(transcript.messages)).toEqual([prompt]);
      expect(messagesOfType(transcript.messages, 'transcript-notice').filter((row) => row.detail?.type === 'script-outcome')).toHaveLength(1);
      expect(scheduleId).toBe(schedules.prompts[0]?.id);
      const answer = firstAcknowledgment ? 'Synthetic acknowledgment processed.' : `echo:${acknowledgment.lastUserText}`;
      if (firstAcknowledgment) {
        expect((await firstAcknowledgment.received).lastUserText).toBe(acknowledgment.lastUserText);
        firstAcknowledgment.releaseText(answer);
      }
      await waitForNamedProviderTerminal(fixture, source, answer, cursor, 'parent private-result follow-up', started.turnId);
      expect(fixture.fakeProviders.openAi.requests().filter(request => request.lastUserText.startsWith('<garcon-script-result>'))).toHaveLength(1);
      await fixture.restartGarcon();
      expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === startOutcome.chatId)?.parentChatId)
        .toEqual(source);
      expect((await fixture.client.getScheduledPrompts()).prompts).toHaveLength(1);
    });
  }, 60_000);

  test('starts without preambles even when enabled defaults would block a slash command', async () => {
    await withIntegrationFixture('agent-command-no-preambles', async (fixture) => {
      await enableAgentScripts(fixture, { schedule: 'allow', start_chat: 'allow' });
      const agent = fixture.directAgents.openAi;
      const source = fixture.newChatId();
      const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: 'Request a child.' });
      const cursor = fixture.client.markEvents();
      await fixture.client.startDirectChat({ chatId: source, content: 'Request a child.', projectPath: fixture.dirs.project, agent });
      await held.received;
      const catalog = await fixture.client.get<PreamblesSnapshot>('/api/v1/preambles');
      await fixture.client.post<PreamblesMutationResponse>('/api/v1/preambles', {
        expectedRevision: catalog.revision,
        preamble: { enabled: true, title: 'Synthetic default', content: 'Synthetic boundary instructions.', scope: { type: 'global' } },
      });
      held.releaseText(`<garcon-script>return start_chat("/synthetic-command", ref="task", agent_id="${agent.agentId}", provider_id="${agent.provider.providerId}", model="${agent.provider.model}")</garcon-script>`);
      const receipt = await scriptReceipt(fixture, source, cursor);
      const outcome = admission(receipt, 'task');
      const received = await fixture.fakeProviders.openAi.waitForRequest({ lastUserText: '/synthetic-command' });
      expect(received.lastUserText).toBe('/synthetic-command');
      const chats = await fixture.client.listChats();
      expect(chats.sessions).toHaveLength(2);
      expect(chats.sessions.find((chat) => chat.id === outcome.chatId)?.parentChatId).toEqual(source);
      const child = await fixture.client.getMessages(outcome.chatId);
      expect(userContents(child.messages)).toEqual(['/synthetic-command']);
      expect(messagesOfType(child.messages, 'transcript-notice').some((notice) => notice.detail?.type === 'preamble-application')).toBe(false);
      const persisted: ChatRegistrySnapshot = JSON.parse(await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8'));
      const registry = persisted.sessions[outcome.chatId]!;
      expect(registry.preambleSelection).toEqual({ revision: 0, orderedPreambleIds: [] });
      if (process.env.GARCON_TEST_TRACE_DIR) {
        await Promise.all([
          waitForAssistantTerminal(fixture, source, `echo:${receipt}`, cursor),
          fixture.client.waitForTurnTerminal(outcome.chatId, undefined, { afterIndex: cursor }),
        ]);
        await fixture.client.ping();
      }
    });
  }, 60_000);
});

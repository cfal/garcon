import { describe, expect, test } from 'bun:test';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import type { ChatRegistrySnapshot } from '../../support/persisted-chat.js';
import { isRecord } from '../../../contract/json.js';
import type { AgentRunFailedMessage, AgentRunFinishedMessage, ChatMessagesMessage, ChatScriptPermissionsInvalidatedMessage, ScheduledPromptsInvalidatedMessage } from '../../../contract/ws-events.js';
import type { PreamblesMutationResponse, PreamblesSnapshot } from '../../../contract/preambles.js';
import type { ApiProviderCatalogEntry } from '../../../contract/api-providers.js';
import type { ChatScriptPolicySnapshot, WorkspaceScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { effectiveExecutorId } from '../../../contract/executors.js';
import { garconCommandResultContent, parseGarconCommandResult, type AgentCommandOutcomeNoticeDetail } from '../../../contract/garcon-command-results.js';
import { assistantContents, messagesOfType, userContents } from '../../support/chat-assertions.js';
import { withTimeout } from '../../support/deferred.js';
import { FakeOpenAiServer } from '../../support/fake-openai-server.js';
import { workspacePolicyRequest } from '../../support/garcon-script.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { probeTranscriptLedger, transcriptLedgerPath } from '../../support/transcript-ledger-probe.js';
import { INTEGRATION_OPENAI_API_KEY } from '../../support/openai-test-contract.js';

async function waitForOutcome(
  fixture: IntegrationFixture, chatId: string, type: 'agent-start-outcome' | 'agent-schedule-outcome', cursor: number,
  matches?: (detail: AgentCommandOutcomeNoticeDetail, viewId: string) => boolean,
) {
  const outcome = (event: ChatMessagesMessage) => messagesOfType(event.messages, 'transcript-notice')
    .find(({ detail }) => detail?.type === type && (!matches || matches(detail, event.transcriptViewId)))?.detail;
  const event = await fixture.client.waitForEvent(
    (event): event is ChatMessagesMessage => event.type === 'chat-messages' && event.chatId === chatId && outcome(event) !== undefined,
    type, { afterIndex: cursor },
  );
  const detail = outcome(event);
  if (detail?.type !== type) throw new Error('Missing action outcome');
  return detail;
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
  test('keeps unrelated legacy commands before script cutover and never falls back after an exact save', async () => {
    await withIntegrationFixture('legacy-policy-cutover', async (fixture) => {
      const { client, directAgents, executionDirs, fakeProviders } = fixture;
      const path = '/api/v1/script-permissions/workspace';
      const scheduleTag = '<garcon-schedule in="10m" />';
      const chatIdTag = '<garcon-get-chat-id />';
      await client.updateSettings({ features: { agentCommands: { tickets: false } } });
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
      const scheduledIds = async () => (await client.getScheduledPrompts()).prompts.map(({ id }) => id);
      const legacy = await dispatch('Synthetic legacy dispatch before opt-in', `${chatIdTag}\n${scheduleTag}`);
      const created = await waitForOutcome(fixture, legacy.chatId, 'agent-schedule-outcome', legacy.cursor);
      if (created.type !== 'agent-schedule-outcome' || created.status !== 'created') {
        throw new Error('The unrelated legacy schedule did not run before cutover');
      }
      await expectChatIdReply(legacy);
      await waitForAssistantTerminal(fixture, legacy.chatId, `echo:${garconCommandResultContent(created)}`, legacy.cursor);
      expect(await scheduledIds()).toEqual([created.scheduleId]);

      const snapshot = await client.get<WorkspaceScriptPolicySnapshot>(path);
      expect(snapshot.masterEnabled).toBe(true);
      expect(snapshot.scriptPolicyConfigured).toBe(false);
      const policy = workspacePolicyRequest(snapshot);
      expect(policy.scriptsEnabled).toBe(false);
      expect(policy.scriptDefaults.write_tickets).toBe('deny');
      const saved = await client.put<WorkspaceScriptPolicySnapshot>(path, {
        ...policy, configureScriptPolicy: true,
      });
      expect(saved).toEqual({ ...snapshot, scriptPolicyConfigured: true, policyRevision: saved.policyRevision });
      expect(saved.policyRevision).not.toBe(snapshot.policyRevision);
      expect(await client.get<WorkspaceScriptPolicySnapshot>(path)).toEqual(saved);

      await expectChatIdReply(await dispatch('Synthetic Chat ID after exact save', chatIdTag));
      const migrated = await dispatch('Synthetic schedule after exact save', scheduleTag);
      const chatPolicyPath = '/api/v1/chats/script-permissions';
      await client.waitForEvent(
        (event): event is ChatScriptPermissionsInvalidatedMessage =>
          event.type === 'chat-script-permissions-invalidated' && event.chatId === migrated.chatId,
        'the typed legacy schedule approval', { afterIndex: migrated.cursor },
      );
      const { approval, effective } = await client.get<ChatScriptPolicySnapshot>(`${chatPolicyPath}?chatId=${migrated.chatId}`);
      if (!approval) throw new Error('Missing pending approval for the typed legacy schedule');
      expect(effective.chat_id.value).toBe('allow');
      expect(effective.schedule.value).toBe('ask');
      expect(approval.operation.summary).toBe('Schedule a prompt in this chat');
      expect(approval.operation.details).toContain(`Chat ${migrated.chatId}`);
      expect(await scheduledIds()).toEqual([created.scheduleId]);
      const denied = await client.post<ChatScriptPolicySnapshot>(`${chatPolicyPath}/decision`, {
        chatId: migrated.chatId, approvalId: approval.approvalId, decision: 'deny',
      });
      expect(denied.approval).toBeNull();
      const outcome = await waitForOutcome(fixture, migrated.chatId, 'agent-schedule-outcome', migrated.cursor);
      expect(outcome).toMatchObject({ status: 'failed' });
      await waitForAssistantTerminal(fixture, migrated.chatId, `echo:${garconCommandResultContent(outcome)}`, migrated.cursor);
      expect(await scheduledIds()).toEqual([created.scheduleId]);
    });
  }, 45_000);

  test('gates legacy provider-model delegation through ChangeTarget after policy cutover', async () => {
    const alternate = FakeOpenAiServer.start();
    try {
      await withIntegrationFixture('legacy-provider-model-change-target', async (fixture) => {
        const { client, directAgents, fakeProviders, executionDirs } = fixture;
        const agent = directAgents.openAi;
        const target = await client.createOpenAiProvider(alternate.baseUrl);
        const workspacePath = '/api/v1/script-permissions/workspace';
        const snapshot = await client.get<WorkspaceScriptPolicySnapshot>(workspacePath);
        expect(snapshot.masterEnabled).toBe(true);
        expect(snapshot.scriptPolicyConfigured).toBe(false);
        const saved = await client.put<WorkspaceScriptPolicySnapshot>(workspacePath, {
          ...workspacePolicyRequest(snapshot), configureScriptPolicy: true,
        });
        expect(saved).toMatchObject({ scriptPolicyConfigured: true, scriptsEnabled: false });

        const parent = fixture.newChatId();
        const prompt = 'Evaluate synthetic legacy provider-model delegation.';
        const childPrompt = 'Synthetic child task through the alternate provider.';
        const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
        const cursor = client.markEvents();
        const started = await client.startDirectChat({ chatId: parent, content: prompt, projectPath: executionDirs.project, agent });
        expect((await held.received).body.model).toBe(agent.provider.model);
        expect(held.releaseText(`<garcon-start-agent ref="provider-model" async="true" provider="${target.providerId}" model="${target.model}">${childPrompt}</garcon-start-agent>`)).toBe(true);
        expect((await client.waitForTurnTerminal(parent, started.turnId, { afterIndex: cursor })).type).toBe('agent-run-finished');
        await client.waitForEvent(
          (event): event is ChatScriptPermissionsInvalidatedMessage =>
            event.type === 'chat-script-permissions-invalidated' && event.chatId === parent,
          'legacy provider-model ChangeTarget approval', { afterIndex: cursor },
        );
        const chatPath = '/api/v1/chats/script-permissions';
        const { approval, effective } = await client.get<ChatScriptPolicySnapshot>(`${chatPath}?chatId=${parent}`);
        if (!approval) throw new Error('Missing ChangeTarget approval for the legacy provider-model route');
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

        const outcome = await waitForOutcome(fixture, parent, 'agent-start-outcome', cursor);
        expect(outcome).toMatchObject({ ref: 'provider-model', status: 'accepted', async: true });
        if (outcome.type !== 'agent-start-outcome' || outcome.status !== 'accepted') throw new Error('Missing legacy child receipt');
        expect((await alternate.waitForRequest({ lastUserText: childPrompt })).body.model).toBe(target.model);
        const { chat } = await client.getChatSnapshot(outcome.chatId);
        expect(effectiveExecutorId(chat.executorId)).toBe(client.executorId);
        expect(chat).toMatchObject({
          agentId: agent.agentId, apiProviderId: target.providerId, modelEndpointId: target.endpointId,
          modelProtocol: target.protocol, model: target.model, permissionMode: 'default',
        });
        expect((await client.listChats()).sessions.filter(({ parentChatId }) => parentChatId === parent).map(({ id }) => id)).toEqual([outcome.chatId]);
        expect((await client.waitForTurnTerminal(outcome.chatId, undefined, { afterIndex: cursor })).type).toBe('agent-run-finished');
        const result = garconCommandResultContent(outcome);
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
      let attributes = '';
      let expectedProvider = provider.id;
      let expectedEndpoint = endpoint.id;
      let expectedModel = original.provider.model;
      if (selection === 'model-only') {
        attributes = 'model="synthetic-alternate"'; expectedModel = 'synthetic-alternate';
      } else if (selection === 'provider-model') {
        attributes = `provider="${original.provider.providerId}" model="${original.provider.model}"`;
        expectedProvider = original.provider.providerId; expectedEndpoint = original.provider.endpointId;
      } else if (selection === 'native-only') {
        attributes = `agent="${original.agentId}" model="${original.provider.model}"`;
      }
      held.releaseText(`<garcon-start-agent ref="selection" async="true" ${attributes}>${childPrompt}</garcon-start-agent>`);
      const outcome = await waitForOutcome(fixture, source, 'agent-start-outcome', cursor);
      if (selection === 'native-only') {
        expect(outcome).toMatchObject({ status: 'rejected', reason: 'unknown-model' });
      } else {
        if (outcome.type !== 'agent-start-outcome' || outcome.status !== 'accepted') throw new Error('Missing selection child');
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
      const commandResult = garconCommandResultContent(outcome);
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
      held.releaseText(`<garcon-start-agent ref="named-provider" async="true" agent="${agent.agentId}" provider="${providerName}" model="${agent.provider.model}">${childPrompt}</garcon-start-agent>`);
      const outcome = await waitForOutcome(fixture, source, 'agent-start-outcome', cursor);
      expect(outcome).toMatchObject({ type: 'agent-start-outcome', ref: 'named-provider', async: true });
      if (ambiguous) {
        expect(outcome).toMatchObject({ status: 'rejected', reason: 'ambiguous-provider' });
        expect(outcome).not.toHaveProperty('chatId');
      } else {
        expect(outcome.status).toBe('accepted');
        if (outcome.type !== 'agent-start-outcome' || outcome.status !== 'accepted') throw new Error('Missing child');
        expect((await fixture.fakeProviders.openAi.waitForRequest({ lastUserText: childPrompt })).lastUserText).toBe(childPrompt);
        const persisted: ChatRegistrySnapshot = JSON.parse(await readFile(join(fixture.dirs.workspace, 'chats.json'), 'utf8'));
        expect(persisted.sessions[outcome.chatId]).toMatchObject({
          apiProviderId: agent.provider.providerId, modelEndpointId: agent.provider.endpointId,
          parentChatId: source,
          lineage: null,
        });
      }
      const control = await fixture.fakeProviders.openAi.waitForRequest({ lastUserText: garconCommandResultContent(outcome) });
      expect(control.lastUserText).toBe(garconCommandResultContent(outcome));
      expect((await fixture.client.listChats()).sessions).toHaveLength(ambiguous ? 1 : 2);
      if (ambiguous) expect(fixture.fakeProviders.openAi.requests().some((request) => request.lastUserText === childPrompt)).toBe(false);
      expect(userContents((await fixture.client.getMessages(source)).messages)).toEqual([prompt]);
      if (!ambiguous && outcome.status === 'accepted') {
        expect(start.turnId).toBeString();
        const terminals = await Promise.all([
          waitForNamedProviderTerminal(fixture, source, `echo:${garconCommandResultContent(outcome)}`, cursor,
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
      const { chatId, cursor } = await respond(
        `Answer\n<garcon-start-agent ref="literal" async="true">\n${literal}\n</garcon-start-agent>\n<garcon-schedule in="10m" />`,
      );
      expect(await waitForOutcome(fixture, chatId, 'agent-schedule-outcome', cursor))
        .toMatchObject({ status: 'created' });
      const transcript = await client.getMessages(chatId);
      expect(assistantContents(transcript.messages)).toContain('Answer');
      expect(requests(chatId)).toMatchObject([
        { type: 'agent-start-request', command: { prompt: literal } },
        { type: 'agent-schedule-request', command: { firstRun: { type: 'after', minutes: 10 } } },
      ]);
      expect((await client.getScheduledPrompts()).prompts).toHaveLength(1);
    });
  }, 45_000);

  test('claims a minute recurrence while the source is busy and applies its queue or skip policy', async () => {
    await withIntegrationFixture('agent-command-recurring-busy', async fixture => {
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
        const acknowledgment = model.holdNext({ matchesLastUserText: text =>
          parseGarconCommandResult(text)?.type === 'agent-schedule-outcome',
        });
        held.releaseText(`<garcon-schedule at="${first}" every="5m" busy="${busyBehavior}">Inspect {{chat_id}} &amp; report.</garcon-schedule>`);
        const outcome = await waitForOutcome(fixture, chatId, 'agent-schedule-outcome', cursor);
        if (outcome.type !== 'agent-schedule-outcome' || outcome.status !== 'created') throw new Error('Schedule was not created');
        await client.waitForTurnTerminal(chatId, start.turnId, { afterIndex: cursor });
        await acknowledgment.received;
        scenarios.push({ chatId, prompt, busyBehavior, id: outcome.scheduleId, acknowledgment,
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
      held.releaseText(`<garcon-schedule at="${new Date(next).toISOString()}" />`);
      expect(await waitForOutcome(fixture, source, 'agent-schedule-outcome', cursor)).toMatchObject({ status: 'created' });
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
      const agent = fixture.directAgents.openAi;
      const source = fixture.newChatId();
      const prompt = 'Start a synthetic child and schedule a follow-up.';
      const childPrompt = 'Perform the independent synthetic task.';
      const held = fixture.fakeProviders.openAi.holdNext({ lastUserText: prompt });
      const child = fixture.fakeProviders.openAi.holdNext({ lastUserText: childPrompt });
      const firstAcknowledgment = holdAcknowledgment ? fixture.fakeProviders.openAi.holdNext({}) : null;
      const scheduleAcknowledgment = holdAcknowledgment ? null : fixture.fakeProviders.openAi.holdNext({
        matchesLastUserText: (text) => {
          const result = parseGarconCommandResult(text);
          return result?.type === 'agent-schedule-outcome' && result.status === 'created' && result.requestOrdinal === 4;
        },
      });
      const cursor = fixture.client.markEvents();
      const started = await fixture.client.startDirectChat({ chatId: source, content: prompt, projectPath: fixture.dirs.project, agent });
      await held.received;
      held.releaseText(`<garcon-start-agent ref="task" async="true" agent="${agent.agentId}" provider="${agent.provider.providerId}" model="${agent.provider.model}">${childPrompt}</garcon-start-agent>\n<garcon-schedule every="5m">Review task {{chat_id}} &amp; report.</garcon-schedule>`);
      const startObserved = scheduleAcknowledgment
        ? waitForOutcome(fixture, source, 'agent-start-outcome', cursor, (detail, viewId) =>
          detail.type === 'agent-start-outcome' && detail.status === 'accepted' && detail.ref === 'task'
          && detail.requestOrdinal === 3 && detail.requestViewId === viewId).then((outcome) => {
          scheduleAcknowledgment.releaseEcho();
          return outcome;
        })
        : waitForOutcome(fixture, source, 'agent-start-outcome', cursor);
      const [startOutcome, scheduleOutcome, childRequest] = await Promise.all([
        startObserved,
        waitForOutcome(fixture, source, 'agent-schedule-outcome', cursor),
        child.received,
      ]);
      expect(startOutcome).toMatchObject({ status: 'accepted' });
      if (startOutcome.type !== 'agent-start-outcome' || startOutcome.status !== 'accepted') throw new Error('Child was not created');
      expect(scheduleOutcome).toMatchObject({ status: 'created', intervalMinutes: 5, busyBehavior: 'queue' });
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
      expect(messagesOfType(transcript.messages, 'transcript-notice').filter((notice) => notice.detail?.type === 'agent-start-outcome')).toHaveLength(1);
      expect(messagesOfType(transcript.messages, 'transcript-notice').filter((notice) => notice.detail?.type === 'agent-schedule-outcome')).toHaveLength(1);
      const expectedStartResult = garconCommandResultContent(startOutcome);
      const expectedScheduleResult = garconCommandResultContent(scheduleOutcome);
      if (firstAcknowledgment) {
        const firstRequest = await firstAcknowledgment.received;
        expect([expectedStartResult, expectedScheduleResult]).toContain(firstRequest.lastUserText);
        await fixture.client.waitForProcessing(source, false, { afterIndex: cursor });
        expect(fixture.fakeProviders.openAi.requests().filter((request) =>
          request.lastUserText === expectedStartResult || request.lastUserText === expectedScheduleResult,
        )).toHaveLength(1);
        firstAcknowledgment.releaseText('Synthetic acknowledgment processed.');
      }
      const [startResult, scheduleResult] = await Promise.all([
        fixture.fakeProviders.openAi.waitForRequest({ lastUserText: expectedStartResult }),
        fixture.fakeProviders.openAi.waitForRequest({ lastUserText: expectedScheduleResult }),
      ]);
      expect(startResult.lastUserText).toBe(expectedStartResult);
      expect(scheduleResult.lastUserText).toBe(expectedScheduleResult);
      if (scheduleAcknowledgment) {
        const heldResult = await withTimeout(scheduleAcknowledgment.received, 10_000, () => 'Missing held schedule result request');
        expect(heldResult.lastUserText).toBe(expectedScheduleResult);
        const [startTerminal, scheduleTerminal] = await Promise.all([expectedStartResult, expectedScheduleResult].map((result) =>
          waitForNamedProviderTerminal(fixture, source, `echo:${result}`, cursor, 'parent private-result follow-up', started.turnId)));
        expect(startTerminal.turnId).not.toBe(scheduleTerminal.turnId);
        await fixture.client.ping();
      }
      await fixture.restartGarcon();
      expect((await fixture.client.listChats()).sessions.find((chat) => chat.id === startOutcome.chatId)?.parentChatId)
        .toEqual(source);
      expect((await fixture.client.getScheduledPrompts()).prompts).toHaveLength(1);
    });
  }, 60_000);

  test('starts without preambles even when enabled defaults would block a slash command', async () => {
    await withIntegrationFixture('agent-command-no-preambles', async (fixture) => {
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
      held.releaseText(`<garcon-start-agent ref="task" async="true" agent="${agent.agentId}" provider="${agent.provider.providerId}" model="${agent.provider.model}">/synthetic-command</garcon-start-agent>`);
      const outcome = await waitForOutcome(fixture, source, 'agent-start-outcome', cursor);
      expect(outcome).toMatchObject({ status: 'accepted' });
      if (outcome.type !== 'agent-start-outcome' || outcome.status !== 'accepted') throw new Error('Missing child');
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
          waitForAssistantTerminal(fixture, source, `echo:${garconCommandResultContent(outcome)}`, cursor),
          fixture.client.waitForTurnTerminal(outcome.chatId, undefined, { afterIndex: cursor }),
        ]);
        await fixture.client.ping();
      }
    });
  }, 60_000);
});

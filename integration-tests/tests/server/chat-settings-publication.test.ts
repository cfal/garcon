import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  AgentHandoffCommandRequest,
  AgentHandoffCommandResponse,
  ExecutionSettingsPatchRequest,
  ExecutionSettingsPatchResponse,
  ModelPatchRequest,
  ProjectPathPatchRequest,
  ProjectPathPatchResponse,
} from '../../../contract/chat-command-contracts.js';
import type { ChatListRefreshRequestedMessage, ChatProjectPathUpdatedMessage } from '../../../contract/ws-events.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const EXECUTION_SETTINGS_PATH = '/api/v1/chats/execution-settings';
const PROJECT_PATH_ROUTE = '/api/v1/chats/project-path';

async function startIdleChat(fixture: IntegrationFixture, content: string): Promise<string> {
  const { client, directAgents, executionDirs } = fixture;
  const chatId = fixture.newChatId();
  const started = await client.startDirectChat({
    chatId, projectPath: executionDirs.project, agent: directAgents.openAi, content,
  });
  await client.waitForTurnTerminal(chatId, started.turnId);
  await client.waitForProcessing(chatId, false);
  await client.waitForStartupPreferences('beforeSettingsObserver');
  return chatId;
}

function bypassSettings(chatId: string): ExecutionSettingsPatchRequest {
  return { chatId, permissionMode: 'bypassPermissions' };
}

test('publishes committed model and execution settings to another connected client', async () => {
  await withIntegrationFixture('chat-settings-publication', async (fixture) => {
    const { client, directAgents } = fixture;
    const agent = directAgents.openAi;
    await client.put(`/api/v1/api-providers?id=${agent.provider.providerId}`, {
      endpoint: {
        id: agent.provider.endpointId,
        models: [
          { value: agent.provider.model, label: 'Synthetic initial model' },
          { value: 'integration-second', label: 'Synthetic second model' },
        ],
      },
    });
    const chatId = await startIdleChat(fixture, 'Synthetic settings input');
    const observer = await fixture.connectObserver('settings-observer');
    const expectPublication = async (route: string, patch: object, afterIndex: number) => {
      await observer.waitForEvent(
        (event): event is ChatListRefreshRequestedMessage => event.type === 'chat-list-refresh-requested'
          && event.chatId === chatId && event.reason === 'execution-settings-updated',
        `committed ${route} invalidation`, { afterIndex },
      );
      expect((await observer.getChatSnapshot(chatId)).chat).toMatchObject(patch);
    };
    const modelPatch = { model: 'integration-second' };
    const modelIndex = observer.markEvents();
    expect(await client.patch('/api/v1/chats/model', { chatId, ...modelPatch })).toMatchObject({
      success: true, chatId, model: 'integration-second',
    });
    await expectPublication('model', modelPatch, modelIndex);

    const before = (await client.getChatSnapshot(chatId)).chat;
    expect(before).toMatchObject({ model: 'integration-second', permissionMode: 'default' });
    const bypassIndex = observer.markEvents();
    const bypassStart = client.exchanges().length;
    expect(await client.patch<ExecutionSettingsPatchResponse>(EXECUTION_SETTINGS_PATH, bypassSettings(chatId))).toMatchObject({
      success: true, chatId, permissionMode: 'bypassPermissions',
    });
    expect(client.exchanges().slice(bypassStart).map((exchange) => [exchange.method, exchange.path, exchange.status]))
      .toEqual([['PATCH', EXECUTION_SETTINGS_PATH, 200]]);
    await expectPublication('execution-settings', {
      model: 'integration-second', permissionMode: 'bypassPermissions', agentOwnershipEpoch: before.agentOwnershipEpoch,
    }, bypassIndex);
    expect(observer.eventsSince(bypassIndex).filter((event) => event.type === 'chat-list-refresh-requested'
      && event.chatId === chatId && event.reason === 'execution-settings-updated')).toHaveLength(1);
  }, { projectRoots: 'separate' });
}, 60_000);

test('rejects stale settings, model and project requests after another client changes the target', async () => {
  await withIntegrationFixture('chat-settings-stale-requests', async (fixture) => {
    const { client, directAgents, fakeProviders } = fixture;
    const chatId = await startIdleChat(fixture, 'Synthetic stale settings input');
    const otherTab = await fixture.connectObserver('settings-other-tab');
    const before = (await client.getChatSnapshot(chatId)).chat;
    const folder = join(before.projectPath, 'relocated');
    const nextFolder = join(before.projectPath, 'next');
    await mkdir(folder);
    await mkdir(nextFolder);
    const executorId = before.executorId ?? 'local';
    const handoffRequest = (
      expectedAgentOwnershipEpoch: string,
      agent: Parameters<typeof otherTab.directHandoffRequest>[0]['agent'],
    ): AgentHandoffCommandRequest => ({
      chatId, clientRequestId: crypto.randomUUID(),
      handoff: otherTab.directHandoffRequest({
        agent, executorId: otherTab.executorId, projectPath: folder, expectedAgentOwnershipEpoch,
      }),
    });

    expect(await otherTab.updateProjectPath({ chatId, projectPath: folder }))
      .toMatchObject({ success: true, projectPath: folder });
    const staleMove: ProjectPathPatchRequest = {
      chatId, projectPath: nextFolder, expectedExecutorId: executorId,
      expectedAgentOwnershipEpoch: before.agentOwnershipEpoch, expectedProjectPath: before.projectPath,
    };
    const staleProject = await rejectionOf(client.patch<ProjectPathPatchResponse>(PROJECT_PATH_ROUTE, staleMove));
    expect(staleProject).toMatchObject({
      status: 409, body: { success: false, errorCode: 'STALE_CHAT_OWNERSHIP', retryable: false },
    });

    const switched = await otherTab.post<AgentHandoffCommandResponse>(
      '/api/v1/chats/agent-handoff', handoffRequest(before.agentOwnershipEpoch, directAgents.anthropic),
    );
    const switchedEpoch = switched.chat.agentOwnershipEpoch;
    expect(switchedEpoch).not.toBe(before.agentOwnershipEpoch);
    const switchedDestination = {
      agentOwnershipEpoch: switchedEpoch, agentId: directAgents.anthropic.agentId,
      projectPath: folder, permissionMode: 'default',
    };
    const staleSettings = await rejectionOf(client.patch<ExecutionSettingsPatchResponse>(EXECUTION_SETTINGS_PATH, {
      ...bypassSettings(chatId), expectedAgentOwnershipEpoch: before.agentOwnershipEpoch,
    } satisfies ExecutionSettingsPatchRequest));
    expect(staleSettings).toMatchObject({
      status: 409, body: { success: false, errorCode: 'STALE_CHAT_OWNERSHIP', retryable: false },
    });

    const otherProvider = await client.createOpenAiProvider(fakeProviders.openAi.baseUrl);
    const staleModel: ModelPatchRequest = {
      chatId, model: otherProvider.model, apiProviderId: otherProvider.providerId,
      modelEndpointId: otherProvider.endpointId, modelProtocol: otherProvider.protocol,
      expectedAgentOwnershipEpoch: before.agentOwnershipEpoch,
    };
    expect(await rejectionOf(client.patch('/api/v1/chats/model', staleModel))).toMatchObject({
      status: 409, body: { success: false, errorCode: 'STALE_CHAT_OWNERSHIP', retryable: false },
    });
    expect((await otherTab.getChatSnapshot(chatId)).chat).toMatchObject(switchedDestination);

    const returned = await otherTab.post<AgentHandoffCommandResponse>(
      '/api/v1/chats/agent-handoff', handoffRequest(switchedEpoch, directAgents.openAi),
    );
    const currentEpoch = returned.chat.agentOwnershipEpoch;
    expect(currentEpoch).not.toBe(switchedEpoch);
    expect(await client.patch<ExecutionSettingsPatchResponse>(EXECUTION_SETTINGS_PATH, {
      ...bypassSettings(chatId), expectedAgentOwnershipEpoch: currentEpoch,
    } satisfies ExecutionSettingsPatchRequest)).toMatchObject({
      success: true, chatId, permissionMode: 'bypassPermissions',
    });
    expect((await otherTab.getChatSnapshot(chatId)).chat).toMatchObject({
      agentOwnershipEpoch: currentEpoch, projectPath: folder, permissionMode: 'bypassPermissions',
    });
    expect(client.exchanges().filter((exchange) => exchange.method === 'PATCH'
      && exchange.path === EXECUTION_SETTINGS_PATH).map((exchange) => exchange.status)).toEqual([409, 200]);
    expect(client.exchanges().filter((exchange) => exchange.method === 'PATCH'
      && exchange.path === PROJECT_PATH_ROUTE).map((exchange) => exchange.status)).toEqual([409]);
  }, { projectRoots: 'separate' });
}, 60_000);

test('moves a bypass chat to another folder directly with its mode preserved and rejects unsupported modes', async () => {
  await withIntegrationFixture('chat-settings-bypass-project-move', async (fixture) => {
    const { client, fakeProviders } = fixture;
    const chatId = await startIdleChat(fixture, 'Synthetic bypass move input');
    const observer = await fixture.connectObserver('settings-observer');
    expect(await client.patch<ExecutionSettingsPatchResponse>(EXECUTION_SETTINGS_PATH, bypassSettings(chatId)))
      .toMatchObject({ success: true, chatId, permissionMode: 'bypassPermissions' });

    expect(await client.patch<ExecutionSettingsPatchResponse>(EXECUTION_SETTINGS_PATH, {
      chatId, permissionMode: 'plan',
    } satisfies ExecutionSettingsPatchRequest)).toMatchObject({
      success: true, chatId, permissionMode: 'plan',
    });

    const otherProvider = await client.createOpenAiProvider(fakeProviders.openAi.baseUrl);
    const reroute: ModelPatchRequest = {
      chatId, model: otherProvider.model, apiProviderId: otherProvider.providerId,
      modelEndpointId: otherProvider.endpointId, modelProtocol: otherProvider.protocol,
    };
    expect(await client.patch('/api/v1/chats/model', reroute)).toMatchObject({ success: true, chatId });
    const before = (await client.getChatSnapshot(chatId)).chat;
    expect(before).toMatchObject({
      model: otherProvider.model, apiProviderId: otherProvider.providerId,
      modelEndpointId: otherProvider.endpointId, permissionMode: 'plan',
    });

    expect(await rejectionOf(client.runChat({
      chatId, command: 'Unsupported plan run', permissionMode: 'plan',
      clientRequestId: crypto.randomUUID(), clientMessageId: crypto.randomUUID(),
    }))).toMatchObject({
      status: 422, body: { success: false, errorCode: 'VALIDATION_FAILED' },
    });
    expect((await observer.getChatSnapshot(chatId)).chat).toMatchObject({
      projectPath: before.projectPath, model: otherProvider.model, permissionMode: 'plan',
    });
    expect(await client.patch<ExecutionSettingsPatchResponse>(EXECUTION_SETTINGS_PATH, bypassSettings(chatId)))
      .toMatchObject({ success: true, chatId, permissionMode: 'bypassPermissions' });

    const folder = join(before.projectPath, 'relocated');
    await mkdir(folder);
    const move: ProjectPathPatchRequest = {
      chatId, projectPath: folder, expectedExecutorId: before.executorId ?? 'local',
      expectedAgentOwnershipEpoch: before.agentOwnershipEpoch, expectedProjectPath: before.projectPath,
    };
    const afterIndex = observer.markEvents();
    const moveStart = client.exchanges().length;
    expect(await client.patch<ProjectPathPatchResponse>(PROJECT_PATH_ROUTE, move)).toMatchObject({
      success: true, chatId, projectPath: folder, effectiveProjectKey: folder, previousProjectPath: before.projectPath,
    });
    expect(client.exchanges().slice(moveStart).map((exchange) => [exchange.method, exchange.path, exchange.status]))
      .toEqual([['PATCH', PROJECT_PATH_ROUTE, 200]]);
    await observer.waitForEvent(
      (event): event is ChatProjectPathUpdatedMessage => event.type === 'chat-project-path-updated'
        && event.chatId === chatId,
      'the relocated folder publication', { afterIndex },
    );
    const relocated = { projectPath: folder, permissionMode: 'bypassPermissions' };
    expect((await observer.getChatSnapshot(chatId)).chat).toMatchObject({
      ...relocated, agentOwnershipEpoch: before.agentOwnershipEpoch,
    });
    expect((await observer.listChats()).sessions.find((entry) => entry.id === chatId)).toMatchObject(relocated);
  }, { projectRoots: 'separate' });
}, 60_000);

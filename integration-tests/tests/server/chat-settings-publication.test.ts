import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import type { ApiProviderCatalogEntry, ApiProviderManagement } from '../../../contract/api-providers.js';
import type {
  ExecutionSettingsPatchRequest,
  ExecutionSettingsPatchResponse,
  ModelPatchRequest,
  ProjectPathPatchRequest,
  ProjectPathPatchResponse,
} from '../../../contract/chat-command-contracts.js';
import type { PermissionMode } from '../../../contract/chat-modes.js';
import { isRecord } from '../../../contract/json.js';
import {
  parsePermissionReview,
  type PermissionConfirmation,
  type PermissionOperation,
  type PermissionReview,
} from '../../../contract/permission-review.js';
import type { ChatListRefreshRequestedMessage, ChatProjectPathUpdatedMessage } from '../../../contract/ws-events.js';
import { GarconApiError } from '../../support/garcon-client.js';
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

function bypassSettings(chatId: string, permissionConfirmation?: PermissionConfirmation): ExecutionSettingsPatchRequest {
  return {
    chatId,
    permissionMode: 'bypassPermissions',
    ...(permissionConfirmation ? { permissionConfirmation } : {}),
  };
}

async function requiredReview(send: () => Promise<unknown>, operation: PermissionOperation): Promise<PermissionReview> {
  const refusal = await rejectionOf(send());
  expect(refusal).toMatchObject({
    status: 409, body: { success: false, errorCode: 'PERMISSION_REVIEW_REQUIRED', retryable: false },
  });
  if (!(refusal instanceof GarconApiError && isRecord(refusal.body))) throw refusal;
  const review = parsePermissionReview(refusal.body.permissionReview);
  if (!review || review.confirmation.operation !== operation) {
    throw new Error(`Missing valid ${operation} permission review`);
  }
  return review;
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
    await client.patch('/api/v1/chats/model', { chatId, ...modelPatch });
    await expectPublication('model', modelPatch, modelIndex);

    const bypassIndex = observer.markEvents();
    const review = await requiredReview(
      () => client.patch(EXECUTION_SETTINGS_PATH, bypassSettings(chatId)), 'settings',
    );
    const { confirmation } = review;
    const { chat: refused } = await observer.getChatSnapshot(chatId);
    const { providers } = await client.get<ApiProviderManagement>('/api/v1/api-providers');
    const provider = providers.find((entry) => entry.id === agent.provider.providerId);
    if (!provider) throw new Error('The bypass review provider is missing');
    expect(confirmation).toMatchObject({
      operation: 'settings', chatId, requestId: null, agentOwnershipEpoch: refused.agentOwnershipEpoch,
      source: {
        agentId: agent.agentId, executorId: client.executorId, projectPath: refused.projectPath,
        model: 'integration-second', apiProviderId: agent.provider.providerId,
        modelEndpointId: agent.provider.endpointId, modelProtocol: 'openai-compatible', permissionMode: 'default',
      },
    });
    expect(confirmation.target).toEqual({ ...confirmation.source, permissionMode: 'bypassPermissions' });
    expect(confirmation.source.providerRevision).toBe(provider.revision);
    expect(review.supportedModes).toContain('bypassPermissions');
    expect(refused).toMatchObject({ permissionMode: 'default' });
    expect(await client.patch<ExecutionSettingsPatchResponse>(EXECUTION_SETTINGS_PATH, bypassSettings(chatId, confirmation))).toMatchObject({
      success: true, chatId, permissionMode: 'bypassPermissions',
    });
    await expectPublication('execution-settings', { permissionMode: 'bypassPermissions' }, bypassIndex);
    expect(observer.eventsSince(bypassIndex).filter((event) => event.type === 'chat-list-refresh-requested'
      && event.chatId === chatId && event.reason === 'execution-settings-updated')).toHaveLength(1);
  }, { projectRoots: 'separate' });
}, 60_000);

test('rejects a stale bypass confirmation after another client changes the project, endpoint or provider revision', async () => {
  await withIntegrationFixture('chat-settings-stale-confirmation', async (fixture) => {
    const { client, fakeProviders } = fixture;
    const chatId = await startIdleChat(fixture, 'Synthetic stale confirmation input');
    const otherTab = await fixture.connectObserver('settings-other-tab');
    const { agentOwnershipEpoch, projectPath } = (await client.getChatSnapshot(chatId)).chat;
    const folder = join(projectPath, 'relocated');
    await mkdir(folder);
    const otherProvider = await client.createOpenAiProvider(fakeProviders.openAi.baseUrl);
    const reviewBypass = () => requiredReview(
      () => client.patch(EXECUTION_SETTINGS_PATH, bypassSettings(chatId)), 'settings',
    );
    const expectNoBypass = async (confirmation: PermissionConfirmation, destination: Record<string, unknown>) => {
      const refusal = await rejectionOf(client.patch(EXECUTION_SETTINGS_PATH, bypassSettings(chatId, confirmation)));
      expect(refusal).toMatchObject({
        status: 409, body: { success: false, errorCode: 'STALE_CHAT_OWNERSHIP', retryable: false },
      });
      expect(refusal).not.toHaveProperty('body.permissionReview');
      expect((await otherTab.getChatSnapshot(chatId)).chat).toMatchObject({
        agentOwnershipEpoch, permissionMode: 'default', ...destination,
      });
    };

    const projectReview = await reviewBypass();
    const moved = { projectPath: (await otherTab.updateProjectPath({ chatId, projectPath: folder })).projectPath };
    await expectNoBypass(projectReview.confirmation, moved);

    const endpointReview = await reviewBypass();
    await otherTab.patch('/api/v1/chats/model', {
      chatId, model: otherProvider.model, apiProviderId: otherProvider.providerId,
      modelEndpointId: otherProvider.endpointId, modelProtocol: otherProvider.protocol,
    } satisfies ModelPatchRequest);
    const rerouted = { ...moved, apiProviderId: otherProvider.providerId, modelEndpointId: otherProvider.endpointId };
    await expectNoBypass(endpointReview.confirmation, rerouted);

    const revisionReview = await reviewBypass();
    const { providerRevision: reviewed } = revisionReview.confirmation.source;
    if (reviewed === null) throw new Error('The settings review omitted the provider revision');
    const edited = await otherTab.put<ApiProviderCatalogEntry>(`/api/v1/api-providers?id=${otherProvider.providerId}`, {
      endpoint: { id: otherProvider.endpointId, models: [{ value: otherProvider.model, label: 'Synthetic revised model' }] },
    });
    expect(edited.revision).toBe(reviewed + 1);
    await expectNoBypass(revisionReview.confirmation, rerouted);

    const fresh = await reviewBypass();
    expect(fresh.confirmation).toMatchObject({
      operation: 'settings', requestId: null, agentOwnershipEpoch,
      source: { ...rerouted, providerRevision: edited.revision, permissionMode: 'default' },
      target: { permissionMode: 'bypassPermissions' },
    });
    await client.patch(EXECUTION_SETTINGS_PATH, bypassSettings(chatId, fresh.confirmation));
    expect((await otherTab.getChatSnapshot(chatId)).chat).toMatchObject({
      agentOwnershipEpoch, ...rerouted, permissionMode: 'bypassPermissions',
    });
  }, { projectRoots: 'separate' });
}, 60_000);

test('moving a bypass chat to another folder offers a supported safer mode and commits the folder and mode together', async () => {
  await withIntegrationFixture('chat-settings-bypass-project-move', async (fixture) => {
    const { client } = fixture;
    const chatId = await startIdleChat(fixture, 'Synthetic bypass move input');
    const observer = await fixture.connectObserver('settings-observer');
    const { confirmation: bypass } = await requiredReview(
      () => client.patch(EXECUTION_SETTINGS_PATH, bypassSettings(chatId)), 'settings',
    );
    await client.patch(EXECUTION_SETTINGS_PATH, bypassSettings(chatId, bypass));
    const before = (await client.getChatSnapshot(chatId)).chat;
    expect(before).toMatchObject({ permissionMode: 'bypassPermissions' });
    const folder = join(before.projectPath, 'relocated');
    await mkdir(folder);
    const move = (permissionConfirmation?: PermissionConfirmation): ProjectPathPatchRequest => ({
      chatId, projectPath: folder, expectedExecutorId: before.executorId ?? 'local',
      expectedAgentOwnershipEpoch: before.agentOwnershipEpoch, expectedProjectPath: before.projectPath,
      ...(permissionConfirmation ? { permissionConfirmation } : {}),
    });
    const { confirmation, supportedModes } = await requiredReview(() => client.patch(PROJECT_PATH_ROUTE, move()), 'project');
    expect(supportedModes).toEqual(['default', 'acceptEdits', 'manualBypass', 'bypassPermissions']);
    expect(confirmation).toMatchObject({
      operation: 'project', chatId, requestId: null, agentOwnershipEpoch: before.agentOwnershipEpoch,
      source: { projectPath: before.projectPath, permissionMode: 'bypassPermissions' },
    });
    expect(confirmation.target).toEqual({ ...confirmation.source, projectPath: folder });
    const safer = (permissionMode: PermissionMode) => move({
      ...confirmation, target: { ...confirmation.target, permissionMode },
    });
    expect(await rejectionOf(client.patch(PROJECT_PATH_ROUTE, safer('plan')))).toMatchObject({
      status: 422, body: { success: false, errorCode: 'VALIDATION_FAILED' },
    });
    expect((await observer.getChatSnapshot(chatId)).chat).toMatchObject({
      projectPath: before.projectPath, permissionMode: 'bypassPermissions',
    });
    const afterIndex = observer.markEvents();
    expect(await client.patch<ProjectPathPatchResponse>(PROJECT_PATH_ROUTE, safer('acceptEdits'))).toMatchObject({
      success: true, chatId, projectPath: folder, effectiveProjectKey: folder, previousProjectPath: before.projectPath,
    });
    const relocated = { projectPath: folder, permissionMode: 'acceptEdits' };
    await observer.waitForEvent(
      (event): event is ChatProjectPathUpdatedMessage => event.type === 'chat-project-path-updated'
        && event.chatId === chatId,
      'the relocated folder publication', { afterIndex },
    );
    expect((await observer.getChatSnapshot(chatId)).chat).toMatchObject({
      ...relocated, agentOwnershipEpoch: before.agentOwnershipEpoch,
    });
    await observer.waitForEvent(
      (event): event is ChatListRefreshRequestedMessage => event.type === 'chat-list-refresh-requested'
        && event.chatId === chatId && event.reason === 'execution-settings-updated',
      'the lowered permission mode publication', { afterIndex },
    );
    expect((await observer.listChats()).sessions.find((entry) => entry.id === chatId)).toMatchObject(relocated);
  }, { projectRoots: 'separate' });
}, 60_000);

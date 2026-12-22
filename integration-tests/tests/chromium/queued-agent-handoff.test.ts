import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { expect as browserExpect } from 'playwright/test';
import type { ApiProviderCatalogEntry } from '../../../contract/api-providers.js';
import type {
  ModelPatchRequest,
  QueueEntryCreateCommandRequest,
} from '../../../contract/chat-command-contracts.js';
import type { ChatListRefreshRequestedMessage } from '../../../contract/ws-events.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { INTEGRATION_OPENAI_API_KEY } from '../../support/openai-test-contract.js';

test('keeps a busy handoff with its chat and queues it from the composer', async () => {
  await withChromiumFixture('queued-agent-handoff', async ({ page, integration, assertNoBrowserErrors }) => {
    const { client, directAgents, fakeProviders, dirs } = integration;
    const chatId = integration.newChatId();
    const idleChatId = integration.newChatId();
    const start = (id: string, content: string) => client.startDirectChat({
      chatId: id, content, projectPath: dirs.project, agent: directAgents.openAi,
    });
    const idle = await start(idleChatId, 'Synthetic idle conversation');
    await client.waitForTurnTerminal(idleChatId, idle.turnId);
    const held = fakeProviders.openAi.holdNext({ lastUserText: 'Synthetic held turn' });
    try {
      await start(chatId, 'Synthetic held turn');
      await held.received;
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      const composer = page.locator('[data-composer]');
      const editor = composer.locator('textarea');
      const pending = page.locator('[data-pending-agent-switch]');
      const model = composer.locator('[data-slot="model-selector-trigger"]');
      await browserExpect(model).toHaveAttribute(
        'title',
        /^Direct \(Chat Completions\) \/ (?:[^/]+ \/ )?(?:Integration Echo|integration-echo)$/,
        { timeout: 20_000 },
      );
      await model.click();
      await page.getByRole('button', { name: 'Anthropic', exact: true }).click();
      await page.getByRole('option', { name: 'Integration Anthropic Echo', exact: true }).click();
      await browserExpect(pending).toContainText('Your next message switches this chat');
      await editor.fill('Synthetic message for the next agent');
      await editor.evaluate(element => element.setAttribute('data-handoff-editor', 'retained'));

      for (const id of [idleChatId, chatId, idleChatId, chatId]) {
        await page.locator(`[data-sidebar-virtual-row="${id}"]`).click();
        await browserExpect(page.locator('[data-conversation-panel-chat-id]')).toHaveAttribute('data-conversation-panel-chat-id', id);
        await browserExpect(pending).toHaveCount(id === chatId ? 1 : 0);
        await browserExpect(editor).toHaveAttribute('data-handoff-editor', 'retained');
        await browserExpect(editor).toHaveValue(id === chatId ? 'Synthetic message for the next agent' : '');
      }

      const evidence = process.env.GARCON_QUEUED_HANDOFF_ARTIFACTS;
      if (evidence) {
        await mkdir(evidence, { recursive: true });
        for (const [name, width] of [['desktop', 1440], ['mobile', 390]] as const) {
          await page.setViewportSize({ width, height: 900 });
          await browserExpect(pending).toBeVisible();
          await browserExpect(page.locator('[data-conversation-panel-chat-id]').getByText('Synthetic held turn', { exact: true })).toBeVisible();
          await page.screenshot({ path: join(evidence, `queued-handoff-${name}.png`) });
        }
        await page.setViewportSize({ width: 1440, height: 900 });
      }

      const queued = page.waitForResponse(response =>
        new URL(response.url()).pathname === '/api/v1/chats/queue/entries'
        && response.request().method() === 'POST');
      await editor.press('Enter');
      expect((await queued).status()).toBe(202);
      await browserExpect(pending).toHaveCount(0);
      await browserExpect(page.getByText('Switches to', { exact: false })).toBeVisible();
      expect((await client.getExecutionControl(chatId)).queue.entries[0]?.owner?.agentId)
        .toBe(directAgents.anthropic.agentId);
      expect((await client.getChatSnapshot(chatId)).chat.agentId).toBe(directAgents.openAi.agentId);
      assertNoBrowserErrors();
    } finally {
      held.releaseText('Synthetic held reply');
    }
  });
}, 120_000);

test('queues a busy composer agent switch without a permission prompt or early handoff', async () => {
  await withChromiumFixture('queued-handoff-no-review', async ({
    page, integration, assertNoBrowserErrors,
  }) => {
    const { client, directAgents, fakeProviders, executionDirs } = integration;
    const target = directAgents.anthropic;
    const projectPath = executionDirs.project;
    const chatId = integration.newChatId();
    const content = 'Synthetic held source';
    const held = fakeProviders.openAi.holdNext({ lastUserText: content });
    try {
      await client.startDirectChat({ chatId, content, projectPath, agent: directAgents.openAi });
      await held.received;
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      const composer = page.locator('[data-composer]');
      const editor = composer.locator('textarea');
      const pending = page.locator('[data-pending-agent-switch]');
      const model = composer.locator('[data-slot="model-selector-trigger"]');
      await browserExpect(model).toHaveAttribute('title', /^Direct \(Chat Completions\) \//, { timeout: 20_000 });
      await model.click();
      await page.getByRole('button', { name: 'Anthropic', exact: true }).click();
      await page.getByRole('option', { name: 'Integration Anthropic Echo', exact: true }).click();
      await browserExpect(pending).toContainText('Your next message switches this chat');
      const draft = 'Synthetic queued handoff';
      await editor.fill(draft);

      const dialog = page.getByRole('dialog', { name: 'Review permissions', exact: true });
      const posts: QueueEntryCreateCommandRequest[] = [];
      page.on('request', (request) => {
        if (request.method() !== 'POST' || new URL(request.url()).pathname !== '/api/v1/chats/queue/entries') return;
        posts.push(request.postDataJSON() as QueueEntryCreateCommandRequest);
      });
      expect((await client.getExecutionControl(chatId)).queue.entries).toHaveLength(0);

      const queued = page.waitForResponse(response =>
        new URL(response.url()).pathname === '/api/v1/chats/queue/entries'
        && response.request().method() === 'POST');
      await editor.press('Enter');
      const accepted = await queued;
      expect(accepted.status()).toBe(202);
      expect(accepted.request().postDataJSON()).toMatchObject({ content: draft });

      await browserExpect(dialog).toHaveCount(0);
      await browserExpect(pending).toHaveCount(0);
      await browserExpect(editor).toHaveValue('');
      expect(posts).toHaveLength(1);
      const { queue } = await client.getExecutionControl(chatId);
      expect(queue.entries).toHaveLength(1);
      expect(queue.entries[0]).toMatchObject({
        content: draft, owner: { agentId: target.agentId },
      });
      expect((await client.getChatSnapshot(chatId)).chat).toMatchObject({
        agentId: directAgents.openAi.agentId, permissionMode: 'default',
      });
      assertNoBrowserErrors();
    } finally {
      held.releaseText('Synthetic source reply');
    }
  });
}, 120_000);

test('saves an explicit composer model route change in bypass without a permission prompt', async () => {
  await withChromiumFixture('composer-bypass-model-route', async ({
    page, integration, assertNoBrowserErrors,
  }) => {
    const { client, directAgents, fakeProviders, executionDirs } = integration;
    const projectPath = executionDirs.project;
    const alternateLabel = 'Synthetic Alternate OpenAI';
    const alternateModel = 'synthetic-alternate-echo';
    const alternateModelLabel = 'Synthetic Alternate Echo';
    const alternate = await client.post<ApiProviderCatalogEntry>(
      `/api/v1/api-providers?executorId=${encodeURIComponent(client.executorId)}`,
      {
        templateId: 'custom',
        label: alternateLabel,
        endpoint: {
          protocol: 'openai-compatible',
          baseUrl: `${fakeProviders.openAi.baseUrl.replace(/\/$/, '')}/v1`,
          apiKey: INTEGRATION_OPENAI_API_KEY,
          capabilities: { chatCompletions: true, responses: false },
          defaultModel: alternateModel,
          models: [{ value: alternateModel, label: alternateModelLabel }],
          supportsImages: false,
          modelDiscovery: 'openai-models',
        },
      },
    );
    const alternateEndpoint = alternate.endpoints[0];
    if (!alternateEndpoint) throw new Error('Synthetic alternate provider has no endpoint');
    const initial = directAgents.openAi.provider;
    expect(alternateEndpoint.id).not.toBe(initial.endpointId);

    const chatId = integration.newChatId();
    const started = await client.startChat({
      ...client.directStartRequest({
        chatId, content: 'Synthetic bypass model route seed', projectPath, agent: directAgents.openAi,
      }),
      permissionMode: 'bypassPermissions',
    });
    await client.waitForTurnTerminal(chatId, started.turnId);
    await client.waitForProcessing(chatId, false);
    await client.waitForStartupPreferences('beforeSettingsObserver');

    const modelBodies: ModelPatchRequest[] = [];
    page.on('request', (request) => {
      if (request.method() !== 'PATCH' || new URL(request.url()).pathname !== '/api/v1/chats/model') return;
      modelBodies.push(request.postDataJSON() as ModelPatchRequest);
    });

    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const composer = page.locator('[data-composer]');
    const modelTrigger = composer.locator('[data-slot="model-selector-trigger"]');
    const permissionButton = composer.getByRole('button', {
      name: 'Permission mode: Bypass Permissions', exact: true,
    });
    const reviewDialog = page.getByRole('dialog', { name: 'Review permissions', exact: true });
    await browserExpect(modelTrigger).toHaveAttribute('title', /Integration Fake OpenAI/, { timeout: 20_000 });
    await browserExpect(permissionButton).toBeVisible();

    await modelTrigger.click();
    const columns = page.locator('[data-slot="model-selector-columns"]');
    await browserExpect(columns).toBeVisible();
    await columns.getByRole('button', { name: alternateLabel, exact: true }).click();
    await browserExpect(columns.getByRole('button', { name: alternateLabel, exact: true }))
      .toHaveAttribute('aria-pressed', 'true');

    const publicationCursor = client.markEvents();
    const savedResponse = page.waitForResponse((response) =>
      response.request().method() === 'PATCH'
      && new URL(response.url()).pathname === '/api/v1/chats/model');
    await columns.getByRole('option', { name: alternateModelLabel, exact: true }).click();

    const response = await savedResponse;
    expect(response.status()).toBe(200);
    expect(await response.json()).toMatchObject({
      success: true, chatId, model: alternateModel,
      apiProviderId: alternate.id, modelEndpointId: alternateEndpoint.id,
    });
    await browserExpect(modelTrigger).toHaveAttribute('aria-expanded', 'false');
    await browserExpect(modelTrigger).toContainText(alternateModelLabel);
    await browserExpect(permissionButton).toBeVisible();
    await browserExpect(reviewDialog).toHaveCount(0);
    await client.waitForEvent(
      (event): event is ChatListRefreshRequestedMessage => event.type === 'chat-list-refresh-requested'
        && event.chatId === chatId && event.reason === 'execution-settings-updated',
      'committed composer model route change publication',
      { afterIndex: publicationCursor },
    );

    expect(modelBodies).toHaveLength(1);
    expect(modelBodies[0]).toMatchObject({
      chatId, model: alternateModel, apiProviderId: alternate.id,
      modelEndpointId: alternateEndpoint.id, modelProtocol: 'openai-compatible',
    });
    const saved = (await client.getChatSnapshot(chatId)).chat;
    expect(saved).toMatchObject({
      agentId: directAgents.openAi.agentId,
      projectPath,
      model: alternateModel,
      apiProviderId: alternate.id,
      modelEndpointId: alternateEndpoint.id,
      permissionMode: 'bypassPermissions',
    });
    assertNoBrowserErrors();
  });
}, 120_000);

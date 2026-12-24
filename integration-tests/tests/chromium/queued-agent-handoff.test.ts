import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { expect as browserExpect, type Locator, type Route } from 'playwright/test';
import type { ApiProviderCatalogEntry } from '../../../contract/api-providers.js';
import type {
  ExecutionSettingsPatchRequest,
  ModelPatchRequest,
  ModelPatchResponse,
  QueueEntryCreateCommandRequest,
} from '../../../contract/chat-command-contracts.js';
import type { ChatListRefreshRequestedMessage } from '../../../contract/ws-events.js';
import { withChromiumFixture, type ChromiumFixture } from '../../support/chromium-fixture.js';
import { withTimeout } from '../../support/deferred.js';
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

const ALTERNATE_LABEL = 'Synthetic Alternate OpenAI';
const ALTERNATE_MODEL = 'synthetic-alternate-echo';
const ALTERNATE_MODEL_LABEL = 'Synthetic Alternate Echo';
const INITIAL_MODEL_LABEL = 'Integration Echo';
const MODEL_PATCH_PATH = '/api/v1/chats/model';
const EXECUTION_SETTINGS_PATH = '/api/v1/chats/execution-settings';

interface ComposerModelRouteContext {
  fixture: ChromiumFixture;
  chatId: string;
  projectPath: string;
  alternate: ApiProviderCatalogEntry;
  alternateEndpoint: ApiProviderCatalogEntry['endpoints'][number];
  modelBodies: ModelPatchRequest[];
  composer: Locator;
  modelTrigger: Locator;
  permissionButton: Locator;
  reviewDialog: Locator;
  columns: Locator;
}

async function withComposerModelRoute(
  testName: string,
  permissionMode: 'default' | 'bypassPermissions',
  run: (context: ComposerModelRouteContext) => Promise<void>,
): Promise<void> {
  await withChromiumFixture(testName, async (fixture) => {
    const { page, integration } = fixture;
    const { client, directAgents, fakeProviders, executionDirs } = integration;
    const projectPath = executionDirs.project;
    const alternate = await client.post<ApiProviderCatalogEntry>(
      `/api/v1/api-providers?executorId=${encodeURIComponent(client.executorId)}`,
      {
        templateId: 'custom',
        label: ALTERNATE_LABEL,
        endpoint: {
          protocol: 'openai-compatible',
          baseUrl: `${fakeProviders.openAi.baseUrl.replace(/\/$/, '')}/v1`,
          apiKey: INTEGRATION_OPENAI_API_KEY,
          capabilities: { chatCompletions: true, responses: false },
          defaultModel: ALTERNATE_MODEL,
          models: [{ value: ALTERNATE_MODEL, label: ALTERNATE_MODEL_LABEL }],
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
        chatId, content: 'Synthetic model route seed', projectPath, agent: directAgents.openAi,
      }),
      permissionMode,
    });
    await client.waitForTurnTerminal(chatId, started.turnId);
    await client.waitForProcessing(chatId, false);
    await client.waitForStartupPreferences('beforeSettingsObserver');

    const modelBodies: ModelPatchRequest[] = [];
    page.on('request', (request) => {
      if (request.method() !== 'PATCH' || new URL(request.url()).pathname !== MODEL_PATCH_PATH) return;
      modelBodies.push(request.postDataJSON() as ModelPatchRequest);
    });

    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const composer = page.locator('[data-composer]');
    const modelTrigger = composer.locator('[data-slot="model-selector-trigger"]');
    const modeLabel = permissionMode === 'bypassPermissions' ? 'Bypass Permissions' : 'Default';
    const permissionButton = composer.getByRole('button', {
      name: `Permission mode: ${modeLabel}`, exact: true,
    });
    const reviewDialog = page.getByRole('dialog', { name: 'Review permissions', exact: true });
    await browserExpect(modelTrigger).toHaveAttribute('title', /Integration Fake OpenAI/, { timeout: 20_000 });
    await browserExpect(permissionButton).toBeVisible();

    await modelTrigger.click();
    const columns = page.locator('[data-slot="model-selector-columns"]');
    await browserExpect(columns).toBeVisible();
    await columns.getByRole('button', { name: ALTERNATE_LABEL, exact: true }).click();
    await browserExpect(columns.getByRole('button', { name: ALTERNATE_LABEL, exact: true }))
      .toHaveAttribute('aria-pressed', 'true');
    await browserExpect(columns.getByRole('option', { name: ALTERNATE_MODEL_LABEL, exact: true }))
      .toBeVisible();

    await run({
      fixture, chatId, projectPath, alternate, alternateEndpoint,
      modelBodies, composer, modelTrigger, permissionButton, reviewDialog, columns,
    });
  });
}

test('saves an explicit composer model route change in bypass without a permission prompt', async () => {
  await withComposerModelRoute('composer-bypass-model-route', 'bypassPermissions', async ({
    fixture, chatId, projectPath, alternate, alternateEndpoint,
    modelBodies, modelTrigger, permissionButton, reviewDialog, columns,
  }) => {
    const { page, integration } = fixture;
    const { client } = integration;
    const publicationCursor = client.markEvents();
    const savedResponse = page.waitForResponse((response) =>
      response.request().method() === 'PATCH'
      && new URL(response.url()).pathname === MODEL_PATCH_PATH);
    await columns.getByRole('option', { name: ALTERNATE_MODEL_LABEL, exact: true }).click();

    const response = await savedResponse;
    expect(response.status()).toBe(200);
    expect(await response.json()).toMatchObject({
      success: true, chatId, model: ALTERNATE_MODEL,
      apiProviderId: alternate.id, modelEndpointId: alternateEndpoint.id,
    });
    await browserExpect(modelTrigger).toHaveAttribute('aria-expanded', 'false');
    await browserExpect(modelTrigger).toContainText(ALTERNATE_MODEL_LABEL);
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
      chatId, model: ALTERNATE_MODEL, apiProviderId: alternate.id,
      modelEndpointId: alternateEndpoint.id, modelProtocol: 'openai-compatible',
    });
    const saved = (await client.getChatSnapshot(chatId)).chat;
    expect(saved).toMatchObject({
      agentId: integration.directAgents.openAi.agentId,
      projectPath,
      model: ALTERNATE_MODEL,
      apiProviderId: alternate.id,
      modelEndpointId: alternateEndpoint.id,
      permissionMode: 'bypassPermissions',
    });
    fixture.assertNoBrowserErrors();
  });
}, 120_000);

test('rejects a permission choice made while a lost model save reconciles and recovers on a fresh choice', async () => {
  await withComposerModelRoute('composer-lost-model-reply', 'default', async ({
    fixture, chatId, alternate, alternateEndpoint,
    modelBodies, composer, modelTrigger, permissionButton, reviewDialog, columns,
  }) => {
    const { page, integration } = fixture;
    const { client } = integration;
    const executionSettingsBodies: ExecutionSettingsPatchRequest[] = [];
    const editor = composer.locator('textarea');
    const draft = 'Synthetic draft behind uncertain settings';
    let submissions = 0;
    page.on('request', (request) => {
      const pathname = new URL(request.url()).pathname;
      if (request.method() === 'PATCH' && pathname === EXECUTION_SETTINGS_PATH) {
        executionSettingsBodies.push(request.postDataJSON() as ExecutionSettingsPatchRequest);
      } else if (request.method() === 'POST'
        && (pathname === '/api/v1/chats/run' || pathname === '/api/v1/chats/queue/entries')) {
        submissions += 1;
      }
    });

    const modelCommitted = Promise.withResolvers<{ status: number; body: ModelPatchResponse }>();
    const dropModelAck = async (route: Route) => {
      if (route.request().method() !== 'PATCH') return route.continue();
      try {
        const response = await route.fetch({ maxRetries: 0 });
        modelCommitted.resolve({ status: response.status(), body: await response.json() });
      } catch (error) {
        modelCommitted.reject(error);
      } finally {
        await route.abort('failed');
      }
    };
    await page.route((url) => url.pathname === MODEL_PATCH_PATH, dropModelAck);
    const chatListGate = await page.evaluateHandle(() => {
      const gate = Promise.withResolvers<void>();
      const heldSignal = Promise.withResolvers<void>();
      const originalFetch = window.fetch;
      const callFetch = originalFetch.bind(window);
      const wrapped = (input: Parameters<typeof fetch>[0], init?: Parameters<typeof fetch>[1]) => {
        const url = new URL(input instanceof Request ? input.url : String(input), location.href);
        const method = (init?.method ?? (input instanceof Request ? input.method : 'GET')).toUpperCase();
        if (method !== 'GET' || url.pathname !== '/api/v1/chats') return callFetch(input, init);
        heldSignal.resolve();
        return gate.promise.then(() => callFetch(input, init));
      };
      Object.assign(window, { fetch: wrapped });
      return {
        held: heldSignal.promise,
        release() {
          Object.assign(window, { fetch: originalFetch });
          gate.resolve();
        },
      };
    });

    try {
      await fixture.withExpectedConsoleErrors(['Failed to load resource: net::ERR_FAILED'], async () => {
        await columns.getByRole('option', { name: ALTERNATE_MODEL_LABEL, exact: true }).click();

        const committed = await withTimeout(
          modelCommitted.promise, 20_000, () => 'Model PATCH did not reach the controller');
        expect(committed.status).toBe(200);
        expect(committed.body).toMatchObject({
          success: true, chatId, model: ALTERNATE_MODEL,
          apiProviderId: alternate.id, modelEndpointId: alternateEndpoint.id,
        });

        await withTimeout(
          chatListGate.evaluate(handle => handle.held),
          20_000,
          () => 'Chat list refresh was not held',
        );
        await browserExpect(modelTrigger).toHaveAttribute('aria-expanded', 'false');
        await browserExpect(modelTrigger).toContainText(INITIAL_MODEL_LABEL);
        await browserExpect(page.locator('[data-slot="chat-event-card"]')
          .filter({ hasText: 'Failed to update model:' }).first()).toBeVisible();
        await browserExpect(permissionButton).toBeVisible();
        await browserExpect(reviewDialog).toHaveCount(0);

        await permissionButton.click();
        await page.getByRole('menuitemradio', { name: /^Bypass Permissions/ }).click();
        await browserExpect(composer.getByRole('button', {
          name: 'Permission mode: Bypass Permissions', exact: true,
        })).toBeVisible();

        await editor.fill(draft);
        await editor.press('Enter');
        await browserExpect(editor).toHaveValue('');
        expect(modelBodies).toHaveLength(1);
        expect(executionSettingsBodies).toHaveLength(0);
        expect(submissions).toBe(0);
      });
    } finally {
      try {
        await chatListGate.evaluate(handle => handle.release());
      } finally {
        await chatListGate.dispose();
      }
    }

    await browserExpect(editor).toHaveValue(draft);
    expect(executionSettingsBodies).toHaveLength(0);
    expect(submissions).toBe(0);
    expect(modelBodies).toHaveLength(1);
    await browserExpect(modelTrigger).toContainText(ALTERNATE_MODEL_LABEL);
    const defaultButton = composer.getByRole('button', {
      name: 'Permission mode: Default', exact: true,
    });
    await browserExpect(defaultButton).toBeVisible();
    await browserExpect(reviewDialog).toHaveCount(0);
    expect((await client.getChatSnapshot(chatId)).chat).toMatchObject({
      model: ALTERNATE_MODEL, permissionMode: 'default',
    });

    const freshModeSaved = page.waitForResponse((response) =>
      response.request().method() === 'PATCH'
      && new URL(response.url()).pathname === EXECUTION_SETTINGS_PATH);
    await defaultButton.click();
    await page.getByRole('menuitemradio', { name: /^Bypass Permissions/ }).click();
    expect((await freshModeSaved).status()).toBe(200);

    await browserExpect(composer.getByRole('button', {
      name: 'Permission mode: Bypass Permissions', exact: true,
    })).toBeVisible();
    await browserExpect(modelTrigger).toContainText(ALTERNATE_MODEL_LABEL);
    expect(executionSettingsBodies).toHaveLength(1);
    expect(executionSettingsBodies[0]).toMatchObject({
      chatId, permissionMode: 'bypassPermissions',
    });
    expect(modelBodies).toHaveLength(1);
    expect((await client.getChatSnapshot(chatId)).chat).toMatchObject({
      model: ALTERNATE_MODEL, permissionMode: 'bypassPermissions',
    });
    await browserExpect(editor).toHaveValue(draft);
    expect(submissions).toBe(0);
    fixture.assertNoBrowserErrors();
  });
}, 120_000);

import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { expect as browserExpect } from 'playwright/test';
import type { QueueEntryCreateCommandRequest } from '../../../contract/chat-command-contracts.js';
import { parsePermissionReview } from '../../../contract/permission-review.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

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

test('reviews remembered bypass before queuing a handoff and retains the draft on cancel', async () => {
  await withChromiumFixture('queued-handoff-review', async ({
    page, integration, withExpectedConsoleErrors, assertNoBrowserErrors,
  }) => {
    const { client, directAgents, fakeProviders, executionDirs } = integration;
    const target = directAgents.anthropic;
    const projectPath = executionDirs.project;
    const seedId = integration.newChatId();
    const seed = await client.startChat({
      ...client.directStartRequest({
        chatId: seedId, content: 'Synthetic remembered mode', projectPath, agent: target,
      }),
      permissionMode: 'bypassPermissions',
    });
    await client.waitForTurnTerminal(seedId, seed.turnId);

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
      const draft = 'Synthetic reviewed handoff';
      await editor.fill(draft);

      const dialog = page.getByRole('dialog', { name: 'Review permissions', exact: true });
      const queueResponse = () => page.waitForResponse(response =>
        new URL(response.url()).pathname === '/api/v1/chats/queue/entries'
        && response.request().method() === 'POST');
      const review = () => withExpectedConsoleErrors([
        /Failed to load resource: the server responded with a status of 409 .*/,
      ], async () => {
        const refused = queueResponse();
        await editor.press('Enter');
        const response = await refused;
        expect(response.status()).toBe(409);
        const body = await response.json();
        expect(body.errorCode).toBe('PERMISSION_REVIEW_REQUIRED');
        const decision = parsePermissionReview(body.permissionReview);
        if (!decision) throw new Error('Missing queued handoff permission review');
        const request = response.request().postDataJSON() as QueueEntryCreateCommandRequest;
        expect(request.permissionConfirmation).toBeUndefined();
        expect(decision.confirmation).toMatchObject({
          operation: 'queue', chatId, requestId: request.clientMessageId,
          source: { agentId: directAgents.openAi.agentId, permissionMode: 'default' },
          target: {
            agentId: target.agentId, permissionMode: 'bypassPermissions',
            apiProviderId: target.provider.providerId, modelEndpointId: target.provider.endpointId,
          },
        });
        await browserExpect(dialog).toBeVisible();
        await browserExpect(dialog).toContainText('Direct (Anthropic) can run tools without asking you first.');
        await browserExpect(dialog.getByText('Direct (Chat Completions) · Default', { exact: true })).toBeVisible();
        await browserExpect(dialog.getByText('Direct (Anthropic) · Bypass Permissions', { exact: true })).toBeVisible();
        await browserExpect(dialog).toContainText(target.provider.endpointId);
        await browserExpect(dialog.getByRole('button', { name: 'Use Default instead', exact: true })).toBeVisible();
        await browserExpect(dialog.getByRole('button', { name: 'Use Accept Edits instead', exact: true })).toBeVisible();
        expect((await client.getExecutionControl(chatId)).queue.entries).toHaveLength(0);
        return { request, confirmation: decision.confirmation };
      });

      await review();
      await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
      await browserExpect(dialog).toHaveCount(0);
      await browserExpect(editor).toHaveValue(draft);
      await browserExpect(pending).toBeVisible();
      expect((await client.getExecutionControl(chatId)).queue.entries).toHaveLength(0);

      const { request, confirmation } = await review();
      const queued = queueResponse();
      await dialog.getByRole('button', {
        name: 'Continue with Direct (Anthropic) using Bypass Permissions', exact: true,
      }).click();
      const accepted = await queued;
      expect(accepted.status()).toBe(202);
      expect(accepted.request().postDataJSON()).toEqual({ ...request, permissionConfirmation: confirmation });
      await browserExpect(dialog).toHaveCount(0);
      await browserExpect(pending).toHaveCount(0);
      await browserExpect(editor).toHaveValue('');
      const { queue } = await client.getExecutionControl(chatId);
      expect(queue.entries).toHaveLength(1);
      expect(queue.entries[0]).toMatchObject({
        content: draft, owner: { agentId: target.agentId, permissionMode: 'bypassPermissions' },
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

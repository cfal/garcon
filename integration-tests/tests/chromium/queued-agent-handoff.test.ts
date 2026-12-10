import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { expect as browserExpect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

test.skipIf(process.env.GARCON_TEST_CONTROLLER !== 'rust')('keeps a busy handoff with its chat and queues it from the composer', async () => {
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

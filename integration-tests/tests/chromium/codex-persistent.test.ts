import { test } from 'bun:test';
import { expect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { codexAssistantMessage } from '../../support/fake-codex-model.js';
import { liveCodexStartRequest } from '../../support/live-codex.js';
import { startScriptedCodexTestEnvironment } from '../../support/scripted-codex.js';

test('Persistent is saved per chat and only offered on GPT-6.3 Astra', async () => {
  const environment = await startScriptedCodexTestEnvironment();
  try {
    await withChromiumFixture('codex-persistent', async ({ page, integration, assertNoBrowserErrors }) => {
      const { client } = integration;
      const seed = async (model: string) => {
        const chatId = integration.newChatId();
        environment.model.scriptTurn([codexAssistantMessage('Ready.')]);
        const turn = await client.startChat({
          ...liveCodexStartRequest({ chatId, projectPath: integration.executionDirs.project, command: 'Check effort.' }),
          model,
          thinkingMode: 'none',
        });
        await client.waitForTurnTerminal(chatId, turn.turnId);
        await client.waitForProcessing(chatId, false);
        return chatId;
      };
      const astra = await seed('gpt-6.3-astra');
      const earlier = await seed('gpt-6.2-astra');
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto(`${integration.garcon.baseUrl}/chat/${astra}`);
      const trigger = page.locator('[data-composer]:visible button[data-slot="thinking-mode-trigger"]');
      const persistent = page.locator('[data-thinking-mode="persistent"]');
      await trigger.click();
      await persistent.click();
      await expect.poll(async () => (await client.listChats()).sessions.find(({ id }) => id === astra)?.thinkingMode)
        .toBe('persistent');
      await page.reload();
      await expect(trigger).toHaveAttribute('aria-label', 'Thinking effort: Persistent');
      await page.locator(`[data-sidebar-virtual-row="${earlier}"] button`).first().click();
      await expect(trigger).toHaveAttribute('aria-label', 'Thinking effort: Default');
      await trigger.click();
      await expect(page.locator('[data-thinking-mode="max"]')).toBeVisible();
      await expect(persistent).toHaveCount(0);
      environment.model.assertSettled();
      assertNoBrowserErrors();
    }, undefined, {
      serverEnvironment: { ...environment.serverEnvironment, OPENAI_API_KEY: 'garcon-scripted-catalog-key' },
      prepareWorkspace: (dirs) => environment.prepareWorkspace(dirs, { useFixtureModelCatalog: false }),
    });
  } finally {
    await environment.dispose();
  }
}, 120_000);

import { describe, expect, test } from 'bun:test';
import { withE2eFixture } from '../../support/e2e-fixture.js';
import { SpaDriver } from '../../support/spa-driver.js';

describe('Lightpanda chat links', () => {
  test('explains how to return an image outside the chat file root', async () => {
    await withE2eFixture('chat-blocked-image', async ({ page, integration }) => {
      const app = new SpaDriver(page, integration);
      const chatId = integration.newChatId();
      const started = await integration.client.startDirectChat({
        chatId, content: '![Example](sandbox:/mnt/data/example.png)',
        projectPath: integration.executionDirs.project, agent: integration.directAgents.openAi,
      });
      await integration.client.waitForTurnTerminal(chatId, started.turnId);
      await app.openChat(chatId);
      const selector = '[data-chat-message-type="assistant-message"] .markdown-image-error';
      await page.waitForFunction(selector =>
        document.querySelector(selector)?.textContent?.includes('outside the accessible folder'), {}, selector);
      const message = await page.$eval(selector, element => element.textContent);
      expect(message).toContain(integration.executionDirs.project);
      expect(message).toContain('Ask the agent to save a copy');
    });
  });

  test('opens a referenced chat in the current workspace window', async () => {
    await withE2eFixture('chat-links', async (fixture) => {
      const app = new SpaDriver(fixture.page, fixture.integration);
      const targetPrompt = 'ui-chat-link-target';
      await app.open();
      await fixture.waitForSpaWebSocket();
      await app.startOpenAiDirectChat(targetPrompt);
      await app.waitForText(`echo:${targetPrompt}`);

      const target = (await fixture.integration.client.listChats()).sessions.find(
        (chat) => chat.preview.firstMessage === targetPrompt,
      );
      if (!target) throw new Error('Target chat was not projected.');

      const sourcePrompt = `Continue in ${target.id}.`;
      await app.startOpenAiDirectChat(sourcePrompt);
      await app.waitForChatProcessing(false);
      const source = (await fixture.integration.client.listChats()).sessions.find(
        (chat) => chat.preview.firstMessage === sourcePrompt,
      );
      if (!source) throw new Error('Source chat was not projected.');

      const currentWindowId = await app.currentWorkspaceWindowId();
      const selector = `[data-chat-message-type="assistant-message"] a[data-chat-reference-id="${target.id}"]`;
      await fixture.page.waitForSelector(selector);
      const renderedLabel = await fixture.page.$eval(selector, (element) =>
        element.textContent?.replace(/\s+/g, ' ').trim(),
      );

      expect(renderedLabel).toContain(target.title);
      expect(renderedLabel).toContain(target.id);
      await fixture.page.$eval(selector, (element) => (element as HTMLElement).click());

      await app.waitForSelectedChat(target.id);
      expect(await app.currentWorkspaceWindowId()).toBe(currentWindowId);
      expect(await app.exactTextCount(targetPrompt)).toBe(1);
      fixture.assertNoBrowserErrors();
    });
  });
});

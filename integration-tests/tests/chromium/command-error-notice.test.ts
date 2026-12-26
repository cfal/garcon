import { test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

test('a failed command stays visible through new messages until the next send', async () => {
  await withChromiumFixture('command-error-notice', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { client, directAgents, dirs, fakeProviders } = integration;
    const chatId = integration.newChatId();
    const started = await client.startDirectChat({
      chatId, content: 'Synthetic first message', projectPath: dirs.project, agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, started.turnId);
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const feed = page.locator('[data-chat-scroll-viewport]');
    await browserExpect(feed.getByText('echo:Synthetic first message', { exact: true })).toBeVisible();
    const composer = page.getByPlaceholder('Reply...', { exact: true });
    const failure = feed.getByText('Enter the prompt to schedule after the duration.', { exact: true });
    const send = async (text: string) => {
      await composer.fill(text);
      await composer.press('Enter');
    };

    phase('failing a command while a turn is running');
    const held = fakeProviders.openAi.holdNext({ lastUserText: 'Synthetic held message' });
    try {
      await client.runDirectChat({ chatId, content: 'Synthetic held message', agent: directAgents.openAi });
      await held.received;
      await browserExpect(feed.getByText('Synthetic held message', { exact: true })).toBeVisible();
      await send('/in 1h');
      await browserExpect(failure).toBeVisible();
    } finally {
      held.releaseEcho();
    }
    await browserExpect(feed.getByText('echo:Synthetic held message', { exact: true })).toBeVisible();
    await browserExpect(failure).toBeVisible();

    phase('clearing the failure with a command that works');
    await send('/rename Synthetic renamed chat');
    await browserExpect(failure).toHaveCount(0);

    phase('clearing the failure with a message');
    await send('/in 1h');
    await browserExpect(failure).toBeVisible();
    await send('Synthetic next message');
    await browserExpect(feed.getByText('echo:Synthetic next message', { exact: true })).toBeVisible();
    await browserExpect(failure).toHaveCount(0);
    assertNoBrowserErrors();
  });
}, 120_000);

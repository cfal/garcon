import { expect, test } from 'bun:test';
import { ChatMessagesMessage, parseServerWsMessage } from '../../../contract/ws-events.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

test('shows both turns once in order when live rows arrive before initial history', async () => {
  await withChromiumFixture('conversation-socket-startup', async ({ integration, page }) => {
    const chatId = integration.newChatId();
    const agent = integration.directAgents.openAi;
    const initial = await integration.client.startDirectChat({
      chatId, content: 'startup', projectPath: integration.dirs.project, agent,
    });
    await integration.client.waitForTurnTerminal(chatId, initial.turnId);

    let intercepted = false;
    const held = Promise.withResolvers<string>();
    const release = Promise.withResolvers<void>();
    await page.route('**/api/v1/chats/combined-messages', async route => {
      const request = route.request();
      if (intercepted || request.method() !== 'POST' || request.postDataJSON().chatId !== chatId) {
        await route.continue();
        return;
      }
      intercepted = true;
      try {
        const response = await route.fetch();
        held.resolve(await response.text());
        await release.promise;
        await route.fulfill({ response });
      } catch (error) {
        held.reject(error);
        throw error;
      }
    });

    const connected = Promise.withResolvers<void>();
    const received = Promise.withResolvers<void>();
    const content = 'live-during-startup';
    page.on('websocket', socket => {
      if (new URL(socket.url()).pathname !== '/ws') return;
      socket.on('framereceived', ({ payload }) => {
        connected.resolve();
        if (typeof payload !== 'string') return;
        const frame = parseServerWsMessage(JSON.parse(payload));
        if (frame instanceof ChatMessagesMessage && frame.chatId === chatId
          && frame.messages.some(({ message }) => message.type === 'assistant-message'
            && message.content === `echo:${content}`)) {
          received.resolve();
        }
      });
    });

    try {
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
      const [history] = await Promise.all([held.promise, connected.promise]);
      expect(history).toContain('echo:startup');
      expect(history).not.toContain(content);
      const live = await integration.client.runDirectChat({ chatId, content, agent });
      await Promise.all([received.promise, integration.client.waitForTurnTerminal(chatId, live.turnId)]);
    } finally {
      release.resolve();
    }

    const expected = ['startup', 'echo:startup', content, `echo:${content}`];
    const feed = page.locator('[data-chat-scroll-viewport][aria-busy="false"]');
    for (const text of expected) await feed.getByText(text, { exact: true }).first().waitFor();
    const rows = await feed.locator('[data-chat-message-type]').evaluateAll(
      (elements, texts) => elements.map(element => ({
        top: element.getBoundingClientRect().top,
        text: element.textContent?.trim() ?? '',
      })).filter(row => texts.includes(row.text)).sort((a, b) => a.top - b.top).map(row => row.text),
      expected,
    );
    expect(rows).toEqual(expected);
  });
}, 120_000);

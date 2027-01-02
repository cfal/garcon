import { expect } from 'playwright/test';
import { reviewChapter } from '../../acceptance/clip.js';
import { journey } from '../../acceptance/journey.js';
import { openChat, start, transcript } from '../../acceptance/chat.js';

journey('reconnect', async (fixture, show) => {
  const { page, context, integration: { client, fakeProviders } } = fixture;
  let sockets = 0;
  let offline = false;
  await context.routeWebSocket('**/ws?*', socket => {
    const index = ++sockets;
    const server = socket.connectToServer();
    socket.onMessage(message => {
      if (index !== 1 || !offline) server.send(message);
    });
    server.onMessage(message => {
      if (index !== 1 || !offline) socket.send(message);
    });
  });
  const prompt = 'When does the ferry leave?';
  const answer = 'The last ferry leaves at sunset.';
  const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
  try {
    const { chatId, turnId } = await start(fixture, prompt);
    await held.received;
    const composer = await openChat(fixture, chatId);
    await expect.poll(() => sockets).toBe(1);
    await show(async () => {
      const draft = 'Can we take our bikes?';
      await composer.fill(draft);
      offline = true;
      held.releaseText(answer);
      await client.waitForTurnTerminal(chatId, turnId);
      await expect(page.getByText(answer, { exact: true })).toHaveCount(0);
      await reviewChapter(page, 'Connection lost', 'The reply arrived while offline.');
      await page.evaluate(() => window.dispatchEvent(new Event('online')));
      await expect.poll(() => sockets).toBe(2);
      await transcript(fixture, chatId, [prompt], [answer]);
      await expect(composer).toHaveValue(draft);
      await expect(composer).toBeFocused();
      await reviewChapter(page, 'Reload', 'Check that the reply appears once.');
      await page.reload();
      await expect.poll(() => sockets).toBe(3);
      await transcript(fixture, chatId, [prompt], [answer]);
    });
  } finally {
    held.releaseEcho();
  }
});

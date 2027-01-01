import { ChatMessagesMessage, parseServerWsMessage } from '../../../contract/ws-events.js';
import { expect } from 'playwright/test';
import { showRecordingActions } from '../../support/chromium-fixture.js';
import { journey } from '../../acceptance/journey.js';
import { openChat, seed } from '../../acceptance/chat.js';

journey('chat-switching', async (fixture, show) => {
  const { page, integration: { client, fakeProviders } } = fixture;
  const prompt = 'Plan the garden.';
  const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
  const plan = 'Plan the kitchen.';
  const kitchenReply = fakeProviders.openAi.holdNext({ lastUserText: plan });
  try {
    const a = await seed(fixture, prompt);
    await held.received;
    const b = await seed(fixture, plan);
    await kitchenReply.received;
    kitchenReply.releaseText(['Lighting', 'Flooring', 'Storage', 'Paint', 'Fixtures', 'Appliances', 'Windows', 'Shelving']
      .map(area => `## ${area}\n\nCompare materials and prices. Measure the available space before ordering.`)
      .join('\n\n'));
    await client.waitForTurnTerminal(b.chatId, b.turnId);
    const update = 'Start with the sunny border.';
    let delivered = false;
    page.on('websocket', socket => socket.on('framereceived', ({ payload }) => {
      const event = parseServerWsMessage(JSON.parse(payload.toString()));
      if (event instanceof ChatMessagesMessage && event.chatId === a.chatId
        && event.messages.some(({ message }) => message.type === 'assistant-message' && message.content === update)) {
        delivered = true;
      }
    }));
    const composer = await openChat(fixture, a.chatId);
    const anchor = page.locator('[data-conversation-panel-composer-anchor="true"]');
    const dock = anchor.locator('[data-conversation-panel-status-dock]');
    const editor = await composer.elementHandle();
    const top = (await composer.boundingBox())!.y;
    const dockTop = await dock.evaluate(element => element.getBoundingClientRect().y);
    const select = (id: string) => page.locator(`[data-sidebar-virtual-row="${id}"] button`)
      .first().describe(id === a.chatId ? 'Garden' : 'Kitchen').click();
    const check = async (id: string, draft: string) => {
      await expect(anchor).toHaveAttribute('data-conversation-panel-chat-id', id);
      await expect(composer).toHaveValue(draft);
      expect(await composer.evaluate((element, original) => element === original, editor)).toBe(true);
      expect((await composer.boundingBox())!.y).toBe(top);
      expect(await dock.evaluate(element => element.getBoundingClientRect().y)).toBe(dockTop);
      expect(await page.evaluate(() => window.scrollY)).toBe(0);
    };
    await show(async () => {
      const flowers = 'Plant lavender along the path.';
      const kitchen = 'Add a shelf by the sink.';
      await composer.fill(flowers);
      await select(b.chatId);
      await check(b.chatId, '');
      await composer.fill(kitchen);
      const viewport = page.locator('[data-chat-scroll-viewport]:visible');
      const offset = () => viewport.evaluate(element => element.scrollHeight - element.clientHeight - element.scrollTop);
      await expect.poll(offset).toBeLessThanOrEqual(1);
      await viewport.describe('Kitchen plan').hover();
      await page.mouse.wheel(0, -250);
      await expect.poll(offset).toBeGreaterThan(100);
      const readingTop = await viewport.evaluate(element => element.scrollTop);
      held.releaseText(update);
      await client.waitForTurnTerminal(a.chatId, a.turnId);
      await expect.poll(() => delivered).toBe(true);
      await check(b.chatId, kitchen);
      await expect(composer).toBeFocused();
      expect(await viewport.evaluate(element => element.scrollTop)).toBe(readingTop);
      await select(a.chatId);
      await check(a.chatId, flowers);
      await expect(page.locator('[data-chat-row-id]').getByText(update)).toBeInViewport();
      await select(b.chatId);
      await check(b.chatId, kitchen);
      await expect.poll(() => viewport.evaluate(element => element.scrollTop)).toBe(readingTop);
      await select(a.chatId);
      await check(a.chatId, flowers);
      await page.screencast.hideActions();
      await select(b.chatId);
      await select(a.chatId);
      await check(a.chatId, flowers);
      await showRecordingActions(fixture);
      await select(b.chatId);
      await check(b.chatId, kitchen);
    });
  } finally {
    kitchenReply.releaseEcho();
    held.releaseEcho();
  }
});

import { describe, expect, test } from 'bun:test';
import type { ChatReadUpdatedV1Message } from '../../../contract/ws-events.js';
import { withE2eFixture } from '../../support/e2e-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { SpaDriver } from '../../support/spa-driver.js';

describe('Lightpanda multi-chat isolation', () => {
  test('moves down and back up the sidebar from the focused composer', async () => {
    await withE2eFixture('chat-shortcuts', async (fixture) => {
      const { client, directAgents, executionDirs } = fixture.integration;
      const below = fixture.integration.newChatId();
      const above = fixture.integration.newChatId();
      for (const chatId of [below, above]) {
        const started = await client.startDirectChat({
          chatId, content: 'Synthetic shortcut fixture', projectPath: executionDirs.project,
          agent: directAgents.openAi,
        });
        await client.waitForTurnTerminal(chatId, started.turnId);
      }
      const app = new SpaDriver(fixture.page, fixture.integration);
      await app.openChat(above);
      await fixture.waitForSpaWebSocket();
      await app.waitForSidebarChatIds('normal', [above, below]);
      const composer = 'textarea[placeholder="Reply..."]:enabled';
      await fixture.page.waitForSelector(composer);
      await fixture.page.focus(composer);
      for (const [key, target] of [['N', below], ['P', above]] as const) {
        const consumed = await fixture.page.$eval(composer, (input, key) => {
          const event = new KeyboardEvent('keydown', {
            key, ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
          });
          input.dispatchEvent(event);
          return event.defaultPrevented;
        }, key);
        expect(consumed).toBe(true);
        await app.waitForSelectedChat(target);
        await fixture.page.waitForFunction(
          selector => document.activeElement?.matches(selector), {}, composer,
        );
      }
      fixture.assertNoBrowserErrors();
    });
  });

  test('keeps concurrent direct chats isolated while switching in the sidebar', async () => {
    await withE2eFixture('multi-chat', async (fixture) => {
      await fixture.page.evaluateOnNewDocument(seedLocalSettings, {
        sidebarChatItemLayout: 'detailed',
      });
      const app = new SpaDriver(fixture.page, fixture.integration);
      const first = fixture.integration.fakeProviders.openAi.holdNext({ lastUserText: 'ui-multi-a' });
      const second = fixture.integration.fakeProviders.openAi.holdNext({ lastUserText: 'ui-multi-b' });
      await app.open();
      await fixture.waitForSpaWebSocket();
      await app.startOpenAiDirectChat('ui-multi-a');
      await first.received;
      const initialReadCursor = fixture.integration.client.markEvents();
      await app.startOpenAiDirectChat('ui-multi-b');
      await second.received;

      const chats = (await fixture.integration.client.listChats()).sessions;
      expect(chats).toHaveLength(2);
      const chatA = chats.find((chat) => chat.preview.firstMessage === 'ui-multi-a');
      const chatB = chats.find((chat) => chat.preview.firstMessage === 'ui-multi-b');
      if (!chatA || !chatB) throw new Error('Concurrent chats were not projected in the sidebar list.');
      await fixture.integration.client.waitForEvent(
        (event): event is ChatReadUpdatedV1Message =>
          event.type === 'chat-read-updated-v1' && event.chatId === chatB.id,
        'initial selected-chat read receipt',
        { afterIndex: initialReadCursor },
      );
      await app.clickSidebarChatContaining('ui-multi-a');
      await app.waitForSelectedChat(chatA.id);
      await app.waitForExactTextCount('ui-multi-a', 1);
      expect(await app.exactTextCount('ui-multi-b')).toBe(0);
      first.releaseEcho();
      await app.waitForText('echo:ui-multi-a');

      second.releaseEcho();
      await app.waitForSidebarPreview('ui-multi-b', 'echo:ui-multi-b');
      await app.waitForSidebarUnread('ui-multi-b', true);
      await app.waitForSidebarUnread('ui-multi-a', false);
      expect(await app.exactTextCount('echo:ui-multi-b')).toBe(0);

      const readCursor = fixture.integration.client.markEvents();
      await app.clickSidebarChatContaining('ui-multi-b');
      await app.waitForSelectedChat(chatB.id);
      await app.waitForSidebarUnread('ui-multi-b', false);
      await app.waitForExactTextCount('ui-multi-b', 1);
      await app.waitForText('echo:ui-multi-b');
      const read = await fixture.integration.client.waitForEvent(
        (event): event is ChatReadUpdatedV1Message =>
          event.type === 'chat-read-updated-v1' && event.chatId === chatB.id,
        'background chat read receipt',
        { afterIndex: readCursor },
      );
      const confirmed = (await fixture.integration.client.listChats()).sessions
        .find((chat) => chat.id === chatB.id);
      expect(confirmed?.activity.lastReadAt).toBe(read.lastReadAt);
      expect(confirmed?.isUnread).toBe(false);

      const beforeReloadConnections = await fixture.spaWebSocketConnectionCount();
      await fixture.page.reload({ waitUntil: [] });
      await fixture.waitForSpaWebSocket({ afterConnectionCount: beforeReloadConnections });
      await app.waitForSelectedChat(chatB.id);
      await app.waitForSidebarUnread('ui-multi-b', false);
      await app.waitForExactTextCount('ui-multi-b', 1);
      await app.waitForExactTextCount('echo:ui-multi-b', 1);

      expect(fixture.integration.fakeProviders.openAi.requests().filter((request) =>
        request.lastUserText === 'ui-multi-a')).toHaveLength(1);
      expect(fixture.integration.fakeProviders.openAi.requests().filter((request) =>
        request.lastUserText === 'ui-multi-b')).toHaveLength(1);
      fixture.assertNoBrowserErrors();
    });
  });
});

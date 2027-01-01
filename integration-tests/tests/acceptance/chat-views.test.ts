import { expect } from 'playwright/test';
import { journey, reviewPause } from '../../acceptance/journey.js';
import { openChat, seed } from '../../acceptance/chat.js';
import { clickWorkspaceWindowAddAction, collapseCanonicalFilesWindow } from '../../support/chromium-workspace.js';
import type { ChatBoardCatalog, ChatBoardMutationResponse, CreateChatBoardResponse } from '../../../contract/chat-boards.js';
import type { ChatTagsMutationResponse } from '../../../contract/chat-tag-mutations.js';

journey('chat-views', async (fixture, show) => {
  const target = await seed(fixture, 'Review the release plan.');
  const { client } = fixture.integration;
  await client.waitForTurnTerminal(target.chatId, target.turnId);
  await client.patch<ChatTagsMutationResponse>('/api/v1/chats/tags/delta', { chatId: target.chatId, addTags: ['review'] });
  const path = '/api/v1/chat-boards';
  const catalog = await client.get<ChatBoardCatalog>(path);
  const name = 'Delivery';
  const review = crypto.randomUUID();
  const created = await client.post<CreateChatBoardResponse>(path, { expectedRevision: catalog.revision, name });
  await client.put<ChatBoardMutationResponse>(path, {
    expectedRevision: created.catalog.revision,
    board: { id: created.boardId, name, columns: [
      { id: review, name: 'Review', match: 'all', tags: ['review'] },
      { id: crypto.randomUUID(), name: 'Done', match: 'all', tags: ['done'] },
    ] },
  });
  const { page } = fixture;
  const { chatId, turnId } = await seed(fixture, 'Review the project notes.');
  await client.waitForTurnTerminal(chatId, turnId);
  await openChat(fixture, chatId);
  await collapseCanonicalFilesWindow(page);
  await show(async () => {
    await clickWorkspaceWindowAddAction(page, 'Open Chat Board');
    const column = page.locator('[data-chat-board-column-id="' + review + '"]');
    await expect(column).toContainText('Review');
    const card = column.locator('[data-chat-board-chat-id="' + target.chatId + '"]');
    await expect(card).toContainText('Review the release plan.');
    await reviewPause(2400);
    await card.locator('[data-chat-board-focus-target="open"]').describe('Open review chat').click();
    await page.waitForURL('**/chat/' + target.chatId);
    await expect(page.locator('[data-chat-row-id]').getByText('Review the release plan.', { exact: true })).toBeInViewport();
  });
});

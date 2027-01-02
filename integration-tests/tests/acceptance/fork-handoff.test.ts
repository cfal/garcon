import { expect } from 'playwright/test';
import type { ForkChatResponse } from '../../../contract/chat-command-contracts.js';
import { reviewChapter } from '../../acceptance/clip.js';
import { journey } from '../../acceptance/journey.js';
import { transcript } from '../../acceptance/chat.js';
import { answer, nativeHistory, openNativeChat, prompt } from '../../acceptance/native-chat.js';

const reply = 'Follow the blue markers.';

journey('fork-handoff', async (fixture, show) => {
  const { page, integration: { client } } = fixture;
  const { chatId, composer, original } = await openNativeChat(fixture);
  const selected = page.locator('[data-conversation-panel-composer-anchor="true"]');
  await show(async () => {
    await composer.fill('/fork ');
    const [response] = await Promise.all([
      page.waitForResponse('**/api/v1/chats/fork'),
      page.getByRole('button', { name: 'Send message', exact: true }).describe('Fork').click(),
    ]);
    const fork = await response.json() as ForkChatResponse;
    const child = fork.chat.id;
    expect(child).not.toBe(chatId);
    await expect(selected).toHaveAttribute('data-conversation-panel-chat-id', child);
    await transcript(fixture, child, [prompt], [answer], selected);
    const question = 'Which markers should I follow?';
    const afterIndex = client.markEvents();
    const followUp = composer.describe('Fork reply');
    await followUp.fill(question);
    await followUp.press('Enter');
    await client.waitForTurnTerminal(child, undefined, { afterIndex });
    await transcript(fixture, child, [prompt, question], [answer, reply], selected);
    await reviewChapter(page, 'Original chat', 'Only the fork has the follow-up.');
    await page.locator(`[data-sidebar-virtual-row="${chatId}"] button`).first().describe('Original chat').click();
    await expect(selected).toHaveAttribute('data-conversation-panel-chat-id', chatId);
    expect((await client.getMessages(chatId)).messages).toEqual(original.messages);
    await transcript(fixture, chatId, [prompt], [answer], selected);
    await expect(selected.locator('[data-chat-row-id]').getByText(reply)).toHaveCount(0);
  });
}, run => nativeHistory(run, [reply]));

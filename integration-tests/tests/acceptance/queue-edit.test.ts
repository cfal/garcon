import { expect } from 'bun:test';
import { expect as visible } from 'playwright/test';
import { journey } from '../../acceptance/journey.js';
import { openChat, start, transcript } from '../../acceptance/chat.js';

journey('queue-edit', async (fixture, show) => {
  const { page, integration: { client, fakeProviders } } = fixture;
  const initial = 'Review the release notes.';
  const held = fakeProviders.openAi.holdNext({ lastUserText: initial });
  try {
    const { chatId, turnId } = await start(fixture, initial);
    await held.received;
    const composer = await openChat(fixture, chatId);
    const tray = page.locator('[data-queue-status-summary]');
    const previews = tray.locator('[data-queue-preview]');
    const edited = 'Summarize the new keyboard shortcuts.';
    const removed = 'Translate the notes.';
    await show(async () => {
      for (const text of ['Summarize the changes.', removed]) {
        await composer.fill(text);
        await page.getByRole('button', { name: 'Queue message', exact: true }).describe('Queue').click();
        await visible(previews.filter({ hasText: text })).toBeVisible();
      }
      await tray.getByRole('button', { name: 'Edit queued message' }).first().describe('Edit message').click();
      const editor = page.getByRole('dialog');
      await editor.locator('textarea').describe('Message').fill(edited);
      await editor.getByRole('button', { name: 'Save edit' }).describe('Save edit').click();
      await visible(previews).toHaveText([edited, removed]);
      await tray.getByRole('button', { name: 'Queue actions' }).last().describe('Queue actions').click();
      await page.getByRole('menuitem', { name: 'Remove from queue' }).describe('Remove').click();
      await visible(previews).toHaveText([edited]);
      const reply = fakeProviders.openAi.holdNext({ lastUserText: edited });
      try {
        held.releaseText('The notes are ready for review.');
        if (!turnId) throw new Error('Missing initial turn identity');
        await client.waitForTurnTerminal(chatId, turnId);
        await reply.received;
        const afterIndex = client.markEvents();
        reply.releaseText('Press Enter to send and Shift+Enter for a new line.');
        await client.waitForTurnTerminal(chatId, undefined, { afterIndex });
        await visible(tray).toBeHidden();
        expect((await client.getExecutionControl(chatId)).queue.entries).toEqual([]);
        await transcript(fixture, chatId, [initial, edited], [
          'The notes are ready for review.', 'Press Enter to send and Shift+Enter for a new line.',
        ]);
      } finally {
        reply.releaseEcho();
      }
    });
  } finally {
    held.releaseEcho();
  }
});

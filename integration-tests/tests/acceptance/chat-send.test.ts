import { expect } from 'bun:test';
import { expect as visible } from 'playwright/test';
import { journey } from '../../acceptance/journey.js';
import { openChat, start, transcript } from '../../acceptance/chat.js';

journey('chat-send', async (fixture, show) => {
  const { page, integration: { client, fakeProviders } } = fixture;
  const prompts = ['Plan a day at the coast.'];
  const replies = ['Start with a walk along the shore.'];
  const first = fakeProviders.openAi.holdNext({ lastUserText: prompts[0] });
  const started = start(fixture, prompts[0]);
  try {
    await Promise.all([started, first.received]);
    first.releaseText(replies[0]);
  } finally {
    first.releaseEcho();
  }
  const { chatId, turnId } = await started;
  await client.waitForTurnTerminal(chatId, turnId);
  const composer = await openChat(fixture, chatId);
  const send = page.getByRole('button', { name: 'Send message', exact: true }).describe('Send');
  await show(async () => {
    for (const [method, prompt, reply] of [
      ['button', 'Where should we have lunch?', 'Try the picnic tables by the lighthouse.'],
      ['enter', 'What if it rains?', 'Visit the maritime museum across the street.'],
    ]) {
      const afterIndex = client.markEvents();
      const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
      try {
        await composer.fill(prompt);
        if (method === 'button') await send.click();
        else await composer.press('Enter');
        await held.received;
        held.releaseText(reply);
        await client.waitForTurnTerminal(chatId, undefined, { afterIndex });
        await visible(composer).toHaveValue('');
        prompts.push(prompt);
        replies.push(reply);
        await transcript(fixture, chatId, prompts, replies);
        expect(fakeProviders.openAi.requests().map(request => request.lastUserText)).toEqual(prompts);
      } finally {
        held.releaseEcho();
      }
    }
  });
});

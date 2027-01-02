import { expect } from 'playwright/test';
import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import { holdReply, openChat, start } from '../../acceptance/chat.js';
import { reviewChapter } from '../../acceptance/clip.js';
import { journey } from '../../acceptance/journey.js';
import { resultFromModelInput, setExecutorScriptRules } from '../../support/garcon-script.js';

journey('scripts', async (fixture, show) => {
  const { page, integration } = fixture;
  const { client } = integration;
  await setExecutorScriptRules(integration, { run_child_chats: 'allow', reply_parent: 'allow' });
  const setup = 'The new sign-in page is ready.';
  using ready = holdReply(fixture, setup);
  const { chatId, turnId } = await start(fixture, setup);
  await ready.received;
  ready.releaseText('What would you like me to check?');
  await client.waitForTurnTerminal(chatId, turnId);
  const composer = await openChat(fixture, chatId);
  const prompt = 'Review the sign-in form. Ask a helper to check keyboard access.';
  const task = 'Check the tab order on the sign-in form.';
  const name = 'Keyboard review';
  const answer = 'The email and password fields both have visible labels.';
  const finding = 'Tab skips the password reset link.';
  const acknowledgement = 'I’ll flag the missing keyboard stop in the review.';
  const rows = page.locator('[data-chat-row-id]');
  const card = rows.locator('[data-inter-agent-message-direction="received"]');
  await show(async () => {
    using review = holdReply(fixture, prompt);
    using helper = holdReply(fixture, text => text.endsWith(task));
    using parent = holdReply(fixture, text => text.startsWith('<garcon-script-result'));
    await composer.fill(prompt);
    await composer.press('Enter');
    await review.received;
    const beforeReview = client.markEvents();
    review.releaseText(`I’ll check the labels while a helper checks keyboard access.
<garcon-script>
return start_child_chat("${task}", title="${name}", preambles=["task:report"], script_permissions={"reply_parent":"allow"})
</garcon-script>`);
    await client.waitForTurnTerminal(chatId, undefined, { afterIndex: beforeReview });
    const launched = resultFromModelInput((await parent.received).lastUserText);
    const childId = (launched.value as { chat_id: string }).chat_id;
    expect((await helper.received).lastUserText).toContain('Report to the parent chat once');
    using delivery = holdReply(fixture, text => text.startsWith(`<garcon-message from="${childId}"`));
    helper.releaseText(`<garcon-script>\nreply_parent("${finding}")\nreturn\n</garcon-script>`);
    await expect.poll(async () => (await client.getMessages(childId)).messages.some(({ message }) =>
      message.type === 'tool-result' && parseGarconScriptResultContent(message.content)?.status === 'ok',
    )).toBe(true);
    await expect(card).toHaveCount(0);
    await reviewChapter(page, 'The helper has finished', 'The report waits while the main chat is busy.');
    const beforeAnswer = client.markEvents();
    parent.releaseText(answer);
    await client.waitForTurnTerminal(chatId, undefined, { afterIndex: beforeAnswer });
    expect((await delivery.received).lastUserText).toContain(finding);
    const afterIndex = client.markEvents();
    delivery.releaseText(acknowledgement);
    await client.waitForTurnTerminal(chatId, undefined, { afterIndex });
    await client.waitForProcessing(chatId, false, { afterIndex });
    await expect(card).toHaveCount(1);
    await expect(card).toContainText(name);
    await expect(card).toContainText(finding);
    await expect(card).toBeInViewport();
    const reply = rows.getByText(acknowledgement, { exact: true });
    await expect(reply).toBeInViewport();
    await expect(rows.getByText(answer, { exact: true }).or(card).or(reply)).toContainText([answer, finding, acknowledgement]);
    await expect(page.getByRole('button', { name: 'Stop', exact: true })).toBeHidden();
  });
});

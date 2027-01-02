import { expect } from 'playwright/test';
import { parseGarconScriptResultContent } from '../../../contract/chat-types.js';
import { holdReply, openChat, start } from '../../acceptance/chat.js';
import { reviewChapter, reviewPause } from '../../acceptance/clip.js';
import { journey } from '../../acceptance/journey.js';
import { resultFromModelInput, setExecutorScriptRules } from '../../support/garcon-script.js';

journey('scripts', async (fixture, show) => {
  const { page, integration } = fixture;
  const { client } = integration;
  await setExecutorScriptRules(integration, { run_child_chats: 'allow', reply_parent: 'allow', write_tickets: 'allow', snippets: 'allow' });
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

    const groups = page.locator('[data-chat-tool-group]');
    await groups.first().describe('Inspect the script').click();
    const started = rows.getByRole('listitem').filter({ hasText: 'Started chat' });
    await expect(started).toHaveText('Started chat ' + name);
    const link = started.getByRole('link', { name });
    await expect(link).toHaveAttribute('href', new RegExp(childId + '$'));
    await link.describe('Open the helper chat').click();
    await expect(rows.getByText(task, { exact: true })).toBeInViewport();
    await reviewPause(1500);
    await page.locator(`[data-sidebar-virtual-row="${chatId}"] button`).first().describe('Return to the review').click();
    await expect(card).toBeInViewport();

    await reviewChapter(page, 'A script stops early', 'Check what was saved before the error.');
    const followUp = 'File a ticket for the reset link and load the accessibility checklist.';
    using follow = holdReply(fixture, followUp);
    using failure = holdReply(fixture, text => text.startsWith('<garcon-script-result'));
    await composer.fill(followUp);
    await composer.press('Enter');
    await follow.received;
    const beforeFollow = client.markEvents();
    follow.releaseText(`<garcon-script>
tickets.create("Make the password reset link reachable by keyboard")
return get_snippet("accessibility-checklist")
</garcon-script>`);
    await client.waitForTurnTerminal(chatId, undefined, { afterIndex: beforeFollow });
    const result = resultFromModelInput((await failure.received).lastUserText);
    expect(result).toMatchObject({ status: 'error', error: { code: 'SNIPPET_REFUSED' } });
    const outcome = 'I filed the ticket, but couldn’t find the checklist.';
    const afterFailure = client.markEvents();
    failure.releaseText(outcome);
    await client.waitForTurnTerminal(chatId, undefined, { afterIndex: afterFailure });
    await client.waitForProcessing(chatId, false, { afterIndex: afterFailure });
    await expect(rows.getByText(outcome, { exact: true })).toBeInViewport();
    await expect(page.getByRole('button', { name: 'Stop', exact: true })).toBeHidden();
    await groups.filter({ hasText: 'Script failed' }).describe('Inspect the failed script').click();
    const failed = rows.locator('[data-garcon-script-result="error"]');
    const errorMessage = 'No snippet is called "accessibility-checklist".';
    await expect(failed.getByText(errorMessage, { exact: true })).toBeInViewport();
    await expect(failed.getByText('Created ticket', { exact: false })).toBeInViewport();
    await expect(failed.getByRole('link', { name: 'G-1' })).toBeInViewport();
  });
});

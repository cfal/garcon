import { test } from 'bun:test';
import { expect } from 'playwright/test';
import { isRecord } from '../../../contract/json.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { directScriptRunner, prepareScriptWorkspace } from '../../support/garcon-script.js';

test('a failed script keeps its completed actions and links after reload', async () => {
  await withChromiumFixture('script-effects', async ({ page, integration }) => {
    const chatId = integration.newChatId();
    const run = directScriptRunner(integration, chatId, 'effects');
    const source = [
      'audit = start_chat("Review the release", title="Release audit")',
      'send_message(audit["chat_id"], "Check the login page")',
      'tickets.create("Check release notes")',
      'create_schedule(after="60m", body="Morning triage")',
      'create_text_snippet("Release checklist", "Review the release diff")',
      `create_saved_workflow(r"""async def run(wf, inputs):
    return await wf.list_chats()
workflow(name="Release checks", run=run)""")`,
      'get_snippet("missing_review")',
    ].join('\n');
    await page.setViewportSize({ width: 1440, height: 900 });
    const url = `${integration.garcon.baseUrl}/chat/${chatId}`;
    await run('return 1');
    await page.goto(url);
    const feed = page.locator('[data-chat-feed-content]');
    await expect(feed.getByText('Synthetic effects 1')).toBeVisible();
    const result = await run(source);
    expect(result).toMatchObject({ status: 'error', error: { code: 'SNIPPET_REFUSED' } });
    const message = isRecord(result.error) && result.error.message;
    if (typeof message !== 'string' || !message) throw new Error('Missing script error message');

    const group = feed.locator('[data-chat-tool-group]').filter({ hasText: 'Script failed' });
    const row = feed.locator('[data-garcon-script-result="error"]');
    const checkActions = async () => {
      await expect(group).toBeVisible();
      if (await group.getAttribute('aria-expanded') !== 'true') await group.click();
      await expect(row).toContainText(message);
      await expect(row.locator('[data-script-result-status]')).toHaveCount(0);
      await expect(row.getByRole('list').filter({ hasText: 'Started chat' }).getByRole('listitem')).toHaveText([
        'Started chat Release audit',
        /(?:Sent a message to|Queued a message for) Release audit/,
        'Created ticket G-1',
        'Created schedule Morning triage',
        'Created snippet Release checklist',
        'Created workflow Release checks',
      ]);
    };
    await checkActions();
    await page.reload();
    await checkActions();

    const scheduleLink = row.getByRole('button', { name: 'Morning triage' });
    await expect(scheduleLink).toHaveAttribute('title', /.+/);
    await scheduleLink.click();
    const schedules = page.getByRole('dialog', { name: 'Scheduled Prompts', exact: true });
    const edit = page.getByRole('button', { name: 'Edit Morning triage', exact: true });
    await expect(schedules.getByRole('article').filter({ has: edit })).toHaveClass(/bg-accent/);
    await schedules.getByRole('button', { name: 'Close', exact: true }).click();

    await expect(scheduleLink).toBeFocused();
    const snippetLink = row.getByRole('button', { name: 'Release checklist' });
    await expect(snippetLink).toHaveAttribute('title', /.+/);
    await snippetLink.click();
    const snippet = page.getByRole('dialog', { name: 'Edit text or script snippet' });
    await expect(snippet.locator('.cm-content')).toHaveText('Review the release diff');
    await snippet.getByRole('button', { name: 'Back to snippets' }).click();
    await page.getByRole('dialog', { name: 'Snippets', exact: true })
      .getByRole('button', { name: 'Close', exact: true }).click();

    await expect(snippetLink).toBeFocused();
    const workflowLink = row.getByRole('button', { name: 'Release checks' });
    await workflowLink.click();
    await page.getByRole('dialog', { name: 'Workflows', exact: true }).getByRole('button', { name: 'Close', exact: true }).click();

    await expect(workflowLink).toBeFocused();
    await workflowLink.click();
    const library = page.getByRole('dialog', { name: 'Workflows', exact: true });
    await library.getByRole('button', { name: 'View runs', exact: true }).click();
    await expect(library).toHaveCount(0);
    await expect(page.locator('[data-slot="active-search-banner"] button').first())
      .toHaveAttribute('aria-label', /^Search chats: workflow:id:.+/);
    await expect(workflowLink).toBeVisible();
    await expect(workflowLink).not.toBeFocused();
    await page.goto(url);
    await checkActions();
    const links = row.getByRole('link', { name: 'Release audit' });
    await expect(links).toHaveCount(2);
    await expect(links.last()).toHaveAttribute('href', (await links.first().getAttribute('href'))!);
    await links.first().click();
    await expect(feed.getByText('Review the release', { exact: true })).toBeVisible();
    await expect(feed.getByText('Check the login page', { exact: true })).toBeVisible();
    await page.goto(url);
    await checkActions();
    const ticketLink = row.getByRole('link', { name: 'G-1' });
    await ticketLink.click();
    const ticket = page.getByRole('region', { name: 'Ticket details' });
    const heading = ticket.getByRole('heading', { name: 'Check release notes' });
    await expect(heading).toBeVisible();
    await page.getByRole('tab', { name: 'Synthetic effects 1', exact: true }).click();
    await checkActions();
    await ticketLink.click();
    await expect(heading).toBeVisible();
  }, undefined, { prepareControllerWorkspace: prepareScriptWorkspace({
    run_chats: 'allow', schedules: 'allow', snippets: 'allow', workflows: 'allow',
  }) });
}, 90_000);

import { test } from 'bun:test';
import { expect } from 'playwright/test';
import type { PreamblesSnapshot } from '../../../contract/preambles.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { directScriptRunner, prepareScriptWorkspace } from '../../support/garcon-script.js';

test('snippet approvals show the complete text, usage and hidden changes before saving', async () => {
  await withChromiumFixture('snippet-approval', async ({ page, integration }) => {
    const { client } = integration;
    const { revision } = await client.get<PreamblesSnapshot>('/api/v1/preambles');
    const script = `preamble(name="Review helper", groups={
    "default": {"guidance": "Review the changes."},
    "member": {"guidance": "Check tests."},
})`;
    await client.post('/api/v1/preambles', {
      expectedRevision: revision,
      preamble: {
        title: 'Review helper', snippetShortName: 'helper', enabled: true,
        content: '', script, scope: { type: 'global' },
      },
    });
    const chatId = integration.newChatId();
    const run = directScriptRunner(integration, chatId, 'review');
    await run('return list_preambles(limit=1)');
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const feed = page.locator('[data-chat-feed-content]');
    const allow = feed.getByRole('button', { name: 'Allow once', exact: true });
    const deny = feed.getByRole('button', { name: 'Deny', exact: true });
    const diff = feed.getByRole('group', { name: 'Proposed changes' });
    const text = 'Summarize  {{arguments}}\n  Keep spacing.\n';
    const catalog = () => client.get<PreamblesSnapshot>('/api/v1/preambles');
    const before = await catalog();
    const created = await run(`return create_text_snippet("Summary", ${JSON.stringify(text)}, alias="summary", default_arguments="the changes")`, async () => {
      await expect(feed.getByText('Create text snippet “Summary” (/s summary)?')).toBeVisible();
      await expect(feed.getByText('Default arguments · the changes')).toBeVisible();
      await expect(feed.getByText(/Automatic is off/)).toBeVisible();
      await expect(feed.getByRole('button', { name: 'Allow for this session' })).toHaveCount(0);
      const details = feed.locator('details').filter({ hasText: 'Keep spacing.' });
      await expect(details.locator('pre')).toBeHidden();
      await details.locator('summary').click();
      await expect(details.locator('pre')).toBeVisible();
      expect(await details.locator('pre').textContent()).toBe(text);
      expect(await catalog()).toEqual(before);
      await allow.click();
    });
    expect(created.status).toBe('ok');
    const saved = await catalog();
    expect(saved.revision).toBe(before.revision + 1);
    expect(saved.preambles.find(entry => entry.snippetShortName === 'summary')).toMatchObject({
      title: 'Summary', content: text, defaultArguments: 'the changes', enabled: false,
    });
    const update = (alias: string, content: string) => run(
      `return update_snippet("${alias}", ${JSON.stringify(content)}, expected_revision=get_snippet("${alias}")["revision"])`,
      async () => {
        await expect(diff.locator('.cm-editor')).toHaveCount(alias === 'helper' ? 2 : 1);
        if (alias === 'helper') {
          await expect(feed.getByText('Update script snippet “Review helper” (/s helper)?')).toBeVisible();
          await expect(feed.getByText(/Used by 1 chat\./)).toBeVisible();
          await expect(feed.getByText('Automatic for new chats in all projects.')).toBeVisible();
          await expect(feed.getByText('Removes group “member”.')).toBeVisible();
          await expect(diff).toContainText('Check tests.');
          await expect(diff).toContainText('Review the patch.');
        } else {
          await expect(feed.getByText('Update text snippet “Summary” (/s summary)?')).toBeVisible();
          await expect(diff).toContainText('\\u202E');
          await expect(diff).not.toContainText('\u202E');
        }
        await expect(allow).toBeEnabled();
        await deny.click();
      },
    );
    const changed = 'preamble(name="Review helper", groups={"default": {"guidance": "Review the patch."}})';
    expect(await update('helper', changed)).toMatchObject({ status: 'error', error: { code: 'USER_DENIED' } });
    await page.setViewportSize({ width: 390, height: 844 });
    expect(await update('summary', 'Summarize \u202E{{arguments}}')).toMatchObject({ status: 'error', error: { code: 'USER_DENIED' } });
    expect(await catalog()).toEqual(saved);
  }, undefined, { prepareControllerWorkspace: prepareScriptWorkspace({ snippets: 'ask' }) });
}, 90_000);

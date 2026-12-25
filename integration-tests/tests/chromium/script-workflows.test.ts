import { test } from 'bun:test';
import { expect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { directScriptRunner, prepareScriptWorkspace } from '../../support/garcon-script.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

test('a workflow approval starts a nested run and returns its report to the chat', async () => {
  await withChromiumFixture('workflow-script-card', async ({ page, integration, assertNoBrowserErrors }) => {
    const chatId = integration.newChatId();
    const run = directScriptRunner(integration, chatId, 'review');
    await run('return list_child_workflows()');
    await page.setViewportSize({ width: 1680, height: 980 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const feed = page.locator('[data-chat-feed-content]');
    const start = `return start_child_workflow(source=r"""async def run(wf, inputs):
    review = await wf.start_chat_blocking("Review the release notes")
    await wf.run_shell_blocking("printf release", data={"text":review["text"]})
    await wf.run_shell_blocking("pwd")
    await wf.ask("Finish?", choices=[{"id":"yes"}])
    return "Review complete"
workflow(name="Release review", run=run)""")`;
    const decide = (name: string) => async () => {
      await expect(feed.getByText('Script approval required', { exact: true })).toBeVisible();
      if (name === 'Allow once') await page.reload();
      for (const step of ['Review the release notes', 'printf release', 'pwd']) {
        await expect(feed.getByText(step, { exact: true })).toBeVisible();
      }
      await feed.getByRole('button', { name, exact: true }).click();
    };
    expect(await run(start, decide('Deny'))).toMatchObject({
      status: 'error', error: { message: 'The plan was not approved.' },
    });
    expect(await run('return list_child_workflows()')).toMatchObject({ value: { total: 0 } });
    const result = await run(start, decide('Allow once'));
    expect(result.status).toBe('ok');
    const id = (result.value as { run_id: string }).run_id;
    const view = await waitForRunDetail(integration, id, d => d.run.status === 'awaiting-decision');
    expect(await run('return list_child_workflows()')).toMatchObject({ value: { total: 1 } });
    const row = page.locator(`[data-sidebar-workflow-key="run:${id}"]`);
    await expect(row).toHaveAttribute('data-sidebar-row-depth', '1');
    await expect(row).toContainText('Release review');
    await integration.client.post('/api/v1/workflows/runs/decide', {
      runId: id, operationId: view.pending[0].operationId, choice: 'yes', fields: {}, requestId: crypto.randomUUID(),
    });
    const report = feed.locator('[data-inter-agent-message-direction]');
    await expect(report).toContainText('Review complete');
    await expect(report.getByRole('link')).toHaveAttribute('href', new RegExp(id));
    assertNoBrowserErrors();
  }, undefined, { prepareControllerWorkspace: prepareScriptWorkspace({ run_child_chats: 'ask' }) });
}, 90_000);

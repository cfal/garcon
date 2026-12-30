import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { test } from 'bun:test';
import { expect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { directScriptRunner, prepareScriptWorkspace } from '../../support/garcon-script.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { dismissWorkflowSetup, openWorkflowLibrary } from '../../support/workflow-browser.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

test('a workflow approval starts a nested run and returns its report to the chat', async () => {
  await withChromiumFixture('workflow-script-card', async ({ page, integration, assertNoBrowserErrors }) => {
    const chatId = integration.newChatId();
    const run = directScriptRunner(integration, chatId, 'review');
    await run('return list_child_workflows()');
    await page.addInitScript(seedLocalSettings, { collapseDelegatedChatsByDefault: false });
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
    const question = view.pending[0].operationId;
    expect(await run(`return answer_child_workflow("${id}", "${question}", choice="yes")`, async () => {
      await expect(feed.getByText('Question: Finish?', { exact: true })).toBeVisible();
      await expect(feed.getByText(/Answer: .*"choice":"yes"/)).toBeVisible();
      await feed.getByRole('button', { name: 'Allow once', exact: true }).click();
    })).toMatchObject({ value: { run_id: id } });
    const report = feed.locator('[data-inter-agent-message-direction]');
    await expect(report).toContainText('Workflow report');
    await expect(report).toContainText('Review complete');
    await expect(report.getByRole('link')).toHaveAttribute('href', new RegExp(id));
    await report.getByRole('link').click();
    await page.locator(`[data-workflow-node="${question}"]`).click();
    await expect(page.locator('[data-workflow-answered-by]')).toContainText(`chat:${chatId}`);
    assertNoBrowserErrors();
  }, undefined, { prepareControllerWorkspace: prepareScriptWorkspace({ run_child_chats: 'ask', answer_requests: 'ask' }) });
}, 90_000);

test('a saved workflow changes only after approval of its diff', async () => {
  await withChromiumFixture('workflow-update-card', async ({ page, integration, assertNoBrowserErrors }) => {
    const chatId = integration.newChatId();
    const run = directScriptRunner(integration, chatId, 'update');
    const source = `async def run(wf, inputs):
    return await wf.list_chats()
workflow(name="Review", run=run)`;
    const changed = source.replace('list_chats()', 'tickets.list()');
    await integration.client.post('/api/v1/workflows/definitions/publish', {
      requestId: crypto.randomUUID(), definitionId: 'review', name: 'Review',
      bundle: { entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS, files: { 'main.py': source } },
    });
    const get = 'return get_saved_workflow("review")';
    await run(get);
    await integration.client.updateSessionName(chatId, 'Plan the release');
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const feed = page.locator('[data-chat-feed-content]');
    const update = `return update_saved_workflow("review", r"""${changed}""", expected_revision=1)`;
    const decide = (name: string) => async () => {
      await expect(feed.getByText("Update workflow 'Review'?", { exact: true })).toBeVisible();
      await expect(feed.getByText(/Version 1 · .* · Saved in the browser/)).toBeVisible();
      await expect(feed.getByText('People can run it later with their own permissions.')).toBeVisible();
      const diff = feed.getByRole('group', { name: 'Source changes' });
      await expect(diff.locator('.cm-editor')).toHaveCount(name === 'Deny' ? 2 : 1);
      await expect.poll(() => diff.evaluate(node => {
        const background = getComputedStyle(node).backgroundColor;
        const gutter = node.querySelector('.cm-gutters');
        return !!background && !!gutter && getComputedStyle(gutter).backgroundColor === background;
      })).toBe(true);
      await expect(diff).toContainText('wf.list_chats()');
      await expect(diff).toContainText('wf.tickets.list()');
      await expect.poll(() => diff.locator('.cm-scroller').evaluateAll(panes =>
        panes.every(pane => pane.scrollWidth <= pane.clientWidth))).toBe(true);
      await feed.getByRole('button', { name, exact: true }).click();
    };
    expect(await run(update, decide('Deny'))).toMatchObject({ status: 'error', error: { code: 'USER_DENIED', message: 'The change was not approved.' } });
    expect(await run(get)).toMatchObject({ value: { revision: 1, source } });
    await page.setViewportSize({ width: 390, height: 900 });
    expect(await run(update, decide('Allow once'))).toMatchObject({ value: { revision: 2 } });
    expect(await run(get)).toMatchObject({ value: { revision: 2, source: changed } });
    await page.setViewportSize({ width: 1680, height: 980 });
    await page.goto(integration.garcon.baseUrl);
    await dismissWorkflowSetup(page);
    const library = await openWorkflowLibrary(page);
    await library.getByRole('button', { name: 'Run', exact: true }).click();
    const launch = page.getByRole('dialog', { name: 'Run Review', exact: true });
    await expect(launch.getByRole('link', { name: 'Plan the release' })).toHaveAttribute('href', new RegExp(chatId));
    await launch.getByText('Workflow source', { exact: true }).click();
    await expect(launch.locator('pre')).toContainText('wf.tickets.list()');
    await expect(launch.locator('[data-workflow-operations]')).toContainText('List and read tickets');
    assertNoBrowserErrors();
  }, undefined, { prepareControllerWorkspace: prepareScriptWorkspace({ workflows: 'ask' }) });
}, 90_000);

for (const command of [false, true]) test(`retry approval shows the failed step and its ${command ? 'command' : 'prompt'}`, async () => {
  await withChromiumFixture('workflow-retry-card', async ({ page, integration, assertNoBrowserErrors }) => {
    const chatId = integration.newChatId();
    const run = directScriptRunner(integration, chatId, 'retry');
    await run('return list_child_workflows()');
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const feed = page.locator('[data-chat-feed-content]');
    const prompt = command ? 'printf failure; exit 7' : 'Review the build';
    if (!command) integration.fakeProviders.openAi.failNextStream({ matchesLastUserText: text => text.includes(prompt) && !text.startsWith('<garcon-') }, 'Build failed');
    const start = `return start_child_workflow(source=r"""async def run(wf, inputs):
    return await wf.${command ? 'run_shell_blocking' : 'start_chat_blocking'}("${prompt}", name="check", data={"target":"build"})
workflow(name="Command", run=run)""")`;
    const started = await run(start, async () => {
      await feed.getByRole('button', { name: 'Allow once', exact: true }).click();
    });
    const { run_id } = started.value as { run_id: string };
    const detail = await waitForRunDetail(integration, run_id, d => d.trace[0]?.status === 'failed');
    await expect(feed.locator('[data-inter-agent-message-direction]')).toContainText('Workflow needs attention');
    const step = detail.trace[0].id;
    expect(await run(`return retry_child_workflow("${run_id}", "${step}", 1)`, async () => {
      await expect(feed.getByText(`Step ${step}`, { exact: true })).toBeVisible();
      await expect(feed.getByText(`${command ? 'Command' : 'Prompt'}: ${prompt}`, { exact: true })).toBeVisible();
      if (command) {
        await expect(feed.getByText('GARCON_WORKFLOW_INPUT_JSON: {"target":"build"}', { exact: true })).toBeVisible();
        await expect(feed.getByText(`Executor: ${integration.client.executorId}`, { exact: true })).toBeVisible();
        await expect(feed.getByText(`Folder: ${integration.executionDirs.project}`, { exact: true })).toBeVisible();
      }
      await feed.getByRole('button', { name: 'Deny', exact: true }).click();
    })).toMatchObject({ status: 'error', error: { code: 'USER_DENIED' } });
    assertNoBrowserErrors();
  }, undefined, { prepareControllerWorkspace: prepareScriptWorkspace({ run_child_chats: 'ask' }) });
}, 90000);

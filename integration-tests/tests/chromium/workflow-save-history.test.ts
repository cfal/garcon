import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { test } from 'bun:test';
import { expect, type Locator, type Page } from 'playwright/test';
import type {
  WorkflowBundle, WorkflowBundleResponse, WorkflowDefinition, WorkflowDefinitionResponse,
  WorkflowLaunchSource, WorkflowPreviewResponse, WorkflowPublishRequest,
  WorkflowRunResponse, WorkflowRunsResponse, WorkflowStartRequest,
} from '../../../contract/workflow-types.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import type { IntegrationFixture } from '../../support/integration-fixture.js';
import { dismissNewChatLanding } from '../../support/new-chat-project.js';
import {
  configureLaunch, refreshLaunchPreview, saveAndRun, dismissWorkflowSetup, expectServedWebBuild, openWorkflowLibrary, runSurface, sourceContent,
} from '../../support/workflow-browser.js';
import { waitForRunDetail } from '../../support/workflow-runs.js';

const BASE = '/api/v1/workflows';
const NAME = 'Synthetic revision selector';

function revisionBundle(input: string, marker: string): WorkflowBundle {
  return {
    entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS,
    files: {
      'main.py': `prefix = bundled_text("result.txt")
async def run(wf, inputs):
    return prefix + inputs["${input}"]
workflow(name="${NAME}", inputs={ "${input}": "text" }, run=run)
`,
      'result.txt': `${marker}\r\n`,
    },
  };
}

function shortDigest(digest: string): string {
  return digest.length > 19 ? `${digest.slice(0, 19)}...` : digest;
}

async function openSavedDetails(page: Page, definitionId: string): Promise<Locator> {
  const library = await openWorkflowLibrary(page);
  await library.locator(`[data-workflow-library-definition="${definitionId}"]`).click();
  const details = page.locator('[data-workflow-definition-details]');
  await expect(details).toBeVisible();
  return details;
}

async function launchFromDialog(
  page: Page,
  dialog: Locator,
  executorId: string,
  source: WorkflowLaunchSource,
  inputs: Record<string, string>,
): Promise<{ preview: WorkflowPreviewResponse; run: WorkflowRunResponse['run'] }> {
  await configureLaunch(dialog, { projectPath: '' });
  const context = dialog.locator('[data-workflow-launch-context]');
  if (executorId === 'local') await expect(context).toContainText('· Local');
  else await expect(context).not.toContainText('· Local');
  await expect(dialog.locator('[data-workflow-launch-folder]')).toHaveCount(0);
  const start = dialog.locator('[data-workflow-start]');
  const { request: previewRequest, preview } = await refreshLaunchPreview(dialog);
  expect(previewRequest.target).toMatchObject({ executorId: 'local', projectPath: '', agentId: '' });
  expect(previewRequest.source).toEqual(source);
  expect(previewRequest.inputs).toEqual(inputs);
  await expect(start).toHaveText(preview.requiresBypassConfirmation ? 'Run with bypass' : /^(Run|Start earlier save)$/);
  await expect(start).toBeEnabled();

  const [startResponse] = await Promise.all([
    page.waitForResponse(response =>
      new URL(response.url()).pathname === `${BASE}/runs` && response.request().method() === 'POST'),
    start.click(),
  ]);
  const startRequest: WorkflowStartRequest = startResponse.request().postDataJSON();
  expect(startRequest.previewDigest).toBe(preview.previewDigest);
  expect(startRequest.target).toEqual(previewRequest.target);
  expect(startRequest.source).toEqual(source);
  expect(startRequest.inputs).toEqual(inputs);
  expect(startResponse.ok()).toBe(true);
  await expect(dialog).toHaveCount(0);
  const { run }: WorkflowRunResponse = await startResponse.json();
  return { preview, run };
}

async function expectPinnedRun(
  page: Page,
  fixture: IntegrationFixture,
  runId: string,
  bundleDigest: string,
  bundle: WorkflowBundle,
  result: string,
): Promise<void> {
  const detail = await waitForRunDetail(fixture, runId, ({ run }) => run.status !== 'running');
  expect(detail).toMatchObject({ result, run: { status: 'completed', bundleDigest } });
  expect(await fixture.client.get<WorkflowBundleResponse>(`${BASE}/bundles?digest=${bundleDigest}`))
    .toEqual({ bundleDigest, bundle });
  const surface = runSurface(page, `workflow-run:${runId}`);
  await expect(surface.locator('[data-workflow-run-status]')).toHaveAttribute('data-workflow-run-status', 'completed');
  await expect(surface.getByRole('heading', { level: 2, name: detail.run.name, exact: true })).toBeVisible();
  await expect(surface.getByText('Draft test', { exact: true })).toHaveCount(0);
  await surface.getByRole('tab', { name: 'Pinned source', exact: true }).click();
  const lines = bundle.files[bundle.entry].split('\n');
  await expect(sourceContent(surface).locator('.cm-line')).toHaveText(lines);
}

test('the Workflows Library shows save history, compares saves, and intentionally starts an earlier save without changing head', async () => {
  await withChromiumFixture('workflow-save-history', async ({ page, integration }, phase) => {
    const { client } = integration;
    const definitionId = crypto.randomUUID();
    const firstBundle = revisionBundle('first_value', 'published revision one');
    const secondBundle = revisionBundle('second_value', 'published revision two');
    const publish = (bundle: WorkflowBundle, expectedRevision?: number) =>
      client.post<WorkflowDefinition>(`${BASE}/definitions/publish`, {
        requestId: crypto.randomUUID(), definitionId, expectedRevision, name: NAME, bundle,
      } satisfies WorkflowPublishRequest);
    const definition = () => client.get<WorkflowDefinitionResponse>(`${BASE}/definitions/detail?id=${definitionId}`);
    const runs = () => client.get<WorkflowRunsResponse>(`${BASE}/runs`);
    const first = await publish(firstBundle);
    const second = await publish(secondBundle, first.revision);
    expect(first.revision).toBe(1);
    expect(second.revision).toBe(2);
    expect(second.bundleDigest).not.toBe(first.bundleDigest);
    const before = await definition();
    expect(before.definition).toEqual(second);
    expect(before.revisions).toEqual(expect.arrayContaining([first, second]));
    expect((await runs()).runs).toHaveLength(0);

    phase('opening the saved workflow details from the Workflows Library');
    await expectServedWebBuild(integration.garcon.baseUrl);
    await page.setViewportSize({ width: 1800, height: 1000 });
    await page.goto(integration.garcon.baseUrl);
    await dismissWorkflowSetup(page);
    await dismissNewChatLanding(page);
    const library = await openWorkflowLibrary(page);
    await expect(library.getByRole('button', { name: 'New', exact: true })).toBeVisible();
    await expect(library.getByRole('button', { name: 'Import', exact: true })).toBeVisible();
    await expect(library.getByRole('button', { name: /publish/i })).toHaveCount(0);
    await expect(page.locator('[data-workflow-definitions]')).toHaveCount(0);
    await expect(page.getByRole('dialog', { name: 'Published workflows', exact: true })).toHaveCount(0);
    await library.locator(`[data-workflow-library-definition="${definitionId}"]`).click();
    const details = page.locator('[data-workflow-definition-details]');
    await expect(details).toBeVisible();

    phase('verifying the latest save head and collapsed detailed history');
    const latestRadio = details.locator(`[data-workflow-latest-save="${second.revision}"]`);
    await expect(latestRadio).toBeChecked();
    const latestLabel = latestRadio.locator('..');
    await expect(latestLabel).toContainText('Latest save');
    await expect(latestLabel).toContainText(NAME);
    await expect(latestLabel).toContainText(shortDigest(second.bundleDigest));
    expect(await latestLabel.locator('code').getAttribute('title')).toBe(second.bundleDigest);
    await expect(details.locator('[data-workflow-revision-status]')).toHaveText(`${NAME} is ready.`);
    await expect(details.getByRole('button', { name: 'Run latest save', exact: true })).toBeEnabled();
    await expect(details).not.toContainText(/\bRevision\s+\d+/);
    await expect(details).not.toContainText(/\bPublish(?:ed)?\b/);
    await expect(details.locator('[data-workflow-start-published]')).toHaveCount(0);
    const historyToggle = details.getByRole('button', { name: 'History', exact: true });
    await expect(historyToggle).toHaveAttribute('aria-expanded', 'false');
    await expect(details.locator('[data-workflow-history]')).toHaveCount(0);
    await historyToggle.click();
    await expect(historyToggle).toHaveAttribute('aria-expanded', 'true');
    const history = details.locator('[data-workflow-history]');
    await expect(history).toBeVisible();
    await expect(history.locator(`[data-workflow-revision="${second.revision}"]`)).toHaveCount(0);
    const olderRadio = history.locator(`[data-workflow-revision="${first.revision}"]`);
    await expect(olderRadio).toHaveCount(1);
    const olderLabel = olderRadio.locator('..');
    await expect(olderLabel).toContainText(NAME);
    await expect(olderLabel).toContainText('1 save earlier');
    await expect(olderLabel).toContainText(shortDigest(first.bundleDigest));
    await expect(olderLabel.locator('code')).toContainText(first.bundleDigest);
    expect(await olderLabel.locator('code').getAttribute('title')).toBe(first.bundleDigest);
    await expect(olderLabel).not.toContainText(/\b\d{4}-\d{2}-\d{2}T/);

    phase('selecting the earlier save and comparing it with the latest save');
    await olderRadio.check();
    const earlierNotice = details.locator('[data-workflow-selected-earlier]');
    await expect(earlierNotice).toBeVisible();
    await expect(earlierNotice).toContainText('Selected earlier save');
    await expect(earlierNotice).toContainText(NAME);
    await expect(earlierNotice).toContainText('1 save earlier');
    await expect(earlierNotice).toContainText('You are viewing an earlier save.');
    const runEarlier = details.getByRole('button', { name: 'Run this earlier save', exact: true });
    await expect(runEarlier).toBeEnabled();
    await expect(details.locator('[data-workflow-revision-status]')).toHaveText(`${NAME} is ready.`);
    await expect(details.locator('[data-workflow-start-saved]')).toHaveText('Run this earlier save');
    await expect(details.getByRole('button', { name: 'Edit latest save', exact: true })).toHaveCount(0);
    await expect(details.getByRole('button', { name: 'Edit as copy', exact: true })).toBeEnabled();
    await details.locator('[data-workflow-compare-latest]').click();
    const compare = details.locator('[data-workflow-compare-result]');
    await expect(compare.locator('[aria-label="Previous"]')).toContainText('inputs["first_value"]');
    await expect(compare.locator('[aria-label="Current"]')).toContainText('inputs["second_value"]');
    await compare.locator('select').selectOption('result.txt');
    await expect(compare.locator('[aria-label="Previous"]')).toContainText('published revision one');
    await expect(compare.locator('[aria-label="Current"]')).toContainText('published revision two');
    await expect(details.locator('[data-workflow-compare-select]'))
      .toHaveValue(`${definitionId}:${second.revision}:${second.bundleDigest}`);
    await expect(olderRadio).toBeChecked();
    await expect(details.locator('[data-workflow-start-saved]')).toHaveText('Run this earlier save');

    phase('intentionally starting the selected earlier save with explicit approval');
    await details.locator('[data-workflow-start-saved]').click();
    await expect(details).toHaveCount(0);
    const launch = page.getByRole('dialog', { name: `Run an earlier save of ${NAME}`, exact: true });
    await expect(launch).toBeVisible();
    const context = launch.locator('[data-workflow-launch-context]');
    await expect(context).toHaveAttribute('data-workflow-launch-context', 'earlier');
    await expect(context).toContainText('earlier save');
    await expect(context).toContainText('latest save is not changed');
    await expect(context).toContainText('Revision 1');
    await expect(launch.getByRole('button', { name: /publish/i })).toHaveCount(0);
    await launch.getByRole('textbox', { name: /^first_value\b/ }).fill('from the browser');
    await expect(launch.getByRole('textbox', { name: /^second_value\b/ })).toHaveCount(0);
    await expect(page.locator('[data-workflow-editor-surface]')).toHaveCount(0);
    const published = await launchFromDialog(page, launch, client.executorId,
      { published: { definitionId, revision: 1 } }, { first_value: 'from the browser' });
    expect(published.preview.bundleDigest).toBe(first.bundleDigest);
    expect(published.run).toMatchObject({ bundleDigest: first.bundleDigest, published: { definitionId, revision: 1 } });
    await expectPinnedRun(page, integration, published.run.runId, first.bundleDigest, firstBundle,
      'published revision one\r\nfrom the browser');
    expect(await definition()).toEqual(before);

    phase('opening and editing a separate draft from the earlier save');
    const reopened = await openSavedDetails(page, definitionId);
    await expect(reopened.locator(`[data-workflow-latest-save="${second.revision}"]`)).toBeChecked();
    await expect(reopened.getByRole('button', { name: 'Run latest save', exact: true })).toBeEnabled();
    await reopened.getByRole('button', { name: 'History', exact: true }).click();
    const reopenedOlder = reopened.locator('[data-workflow-history]')
      .locator(`[data-workflow-revision="${first.revision}"]`);
    await reopenedOlder.check();
    const editCopy = reopened.getByRole('button', { name: 'Edit as copy', exact: true });
    await expect(editCopy).toBeEnabled();
    await editCopy.click();
    await expect(reopened).toHaveCount(0);
    const draft = page.locator('[data-workflow-editor-surface]');
    const source = sourceContent(draft);
    await expect(source).toContainText('inputs["first_value"]');
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    await expect(draft.locator('[data-workflow-save]')).toBeEnabled();
    await expect(draft.getByRole('button', { name: 'Publish', exact: true })).toHaveCount(0);
    await draft.locator('[data-workflow-save]').click();
    const saveDialog = page.getByRole('dialog', { name: 'Save workflow', exact: true });
    await expect(saveDialog).toBeVisible();
    await expect(saveDialog.locator('[data-workflow-save-scope]')).toContainText('First save creates');
    await expect(saveDialog.locator('[data-workflow-save-submit]')).toHaveText('Save');
    await expect(saveDialog.getByRole('button', { name: /publish/i })).toHaveCount(0);
    await saveDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(saveDialog).toHaveCount(0);
    const draftBundle: WorkflowBundle = {
      entry: firstBundle.entry, semanticsVersion: WORKFLOW_SEMANTICS,
      files: {
        ...firstBundle.files,
        'main.py': `async def run(wf, inputs):
    return "edited draft"
workflow(name="${NAME}", run=run)`,
      },
    };
    await source.click();
    await page.keyboard.press('ControlOrMeta+A');
    await page.keyboard.insertText(draftBundle.files[draftBundle.entry]);
    await expect(source).toContainText('edited draft');
    await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');
    const [reply] = await Promise.all([
      page.waitForResponse(response => new URL(response.url()).pathname === BASE + '/definitions/publish'),
      saveAndRun(draft, 'Independent copy'),
    ]);
    expect(reply.ok()).toBe(true);
    const copy: WorkflowDefinition = await reply.json();
    expect(copy.definitionId).not.toBe(definitionId);
    expect(copy.revision).toBe(1);
    const tested = await launchFromDialog(page, page.getByRole('dialog', { name: 'Run Independent copy', exact: true }),
      client.executorId, { published: { definitionId: copy.definitionId, revision: 1 } }, {});
    expect(tested.run.runId).not.toBe(published.run.runId);
    expect(tested.preview.bundleDigest).not.toBe(first.bundleDigest);
    expect(tested.preview.bundleDigest).not.toBe(second.bundleDigest);
    await expectPinnedRun(page, integration, tested.run.runId, tested.preview.bundleDigest, draftBundle, 'edited draft');

    expect(await definition()).toEqual(before);
    expect(await client.get<WorkflowBundleResponse>(`${BASE}/bundles?digest=${second.bundleDigest}`))
      .toEqual({ bundleDigest: second.bundleDigest, bundle: secondBundle });
    phase('restoring the earlier source into an unsaved draft without moving the head');
    const restore = await openSavedDetails(page, definitionId);
    await restore.getByRole('button', { name: 'History', exact: true }).click();
    await restore.locator(`[data-workflow-revision="${first.revision}"]`).check();
    await restore.locator('[data-workflow-restore-save]').click();
    await page.locator('[data-workflow-restore-confirm-button]').click();
    await expect(sourceContent(draft)).toContainText('first_value');
    await expect(draft.locator('[data-workflow-save]')).toBeEnabled();
    expect(await definition()).toEqual(before);
    const listed = (await runs()).runs;
    expect(listed).toHaveLength(2);
    expect(listed).toEqual(expect.arrayContaining([
      expect.objectContaining({ runId: published.run.runId, published: { definitionId, revision: 1 } }),
      expect.objectContaining({ runId: tested.run.runId, published: { definitionId: copy.definitionId, revision: 1 } }),
    ]));
  });
}, 180_000);

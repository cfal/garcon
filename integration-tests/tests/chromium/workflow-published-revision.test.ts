import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { test } from 'bun:test';
import { expect, type Locator, type Page } from 'playwright/test';
import type {
  WorkflowBundle, WorkflowBundleResponse, WorkflowDefinition, WorkflowDefinitionResponse,
  WorkflowLaunchSource, WorkflowPreviewRequest, WorkflowPreviewResponse, WorkflowPublishRequest,
  WorkflowRunResponse, WorkflowRunsResponse, WorkflowStartRequest,
} from '../../../contract/workflow-types.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import type { IntegrationFixture } from '../../support/integration-fixture.js';
import { dismissWorkflowSetup, expectServedWebBuild, runSurface, sourceContent } from '../../support/workflow-browser.js';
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

async function openRevisionOne(page: Page, definitionId: string): Promise<Locator> {
  await page.locator('[data-workflow-sidebar]').getByRole('button', { name: /published workflow/i }).click();
  await expect(page.locator('[data-workflow-definitions]'), 'published picker exposes revision history').toBeVisible();
  const picker = page.getByRole('dialog', { name: 'Published workflows', exact: true });
  const definition = picker.locator(`[data-workflow-definition="${definitionId}"]`);
  await expect(definition).toContainText('Latest 2');
  await definition.click();
  await expect(picker.locator('[data-workflow-revision="2"]')).toBeVisible();
  await picker.locator('[data-workflow-revision="1"]').check();
  await expect(picker.locator('[data-workflow-revision-status]')).toHaveText(`Revision 1 of ${NAME} is ready.`);
  await expect(picker.locator('[data-workflow-start-published]')).toBeEnabled();
  return picker;
}

async function launchFromDialog(
  page: Page,
  dialog: Locator,
  project: string,
  source: WorkflowLaunchSource,
  inputs: Record<string, string>,
): Promise<{ preview: WorkflowPreviewResponse; run: WorkflowRunResponse['run'] }> {
  await dialog.getByLabel('Folder', { exact: true }).fill(project);
  await dialog.getByRole('combobox', { name: /^Agent\b/ }).selectOption('shell');
  const [previewResponse] = await Promise.all([
    page.waitForResponse(response =>
      new URL(response.url()).pathname === `${BASE}/preview` && response.request().method() === 'POST'),
    dialog.locator('[data-workflow-preview]').click(),
  ]);
  const previewRequest: WorkflowPreviewRequest = previewResponse.request().postDataJSON();
  expect(previewRequest.source).toEqual(source);
  expect(previewRequest.inputs).toEqual(inputs);
  expect(previewResponse.ok()).toBe(true);
  const preview: WorkflowPreviewResponse = await previewResponse.json();
  await expect(dialog.locator('[data-workflow-preview-summary]')).toBeVisible();

  const [startResponse] = await Promise.all([
    page.waitForResponse(response =>
      new URL(response.url()).pathname === `${BASE}/runs` && response.request().method() === 'POST'),
    dialog.locator('[data-workflow-start]').click(),
  ]);
  const startRequest: WorkflowStartRequest = startResponse.request().postDataJSON();
  expect(startRequest.previewDigest).toBe(preview.previewDigest);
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
  isDraftTest: boolean,
): Promise<void> {
  const detail = await waitForRunDetail(fixture, runId, ({ run }) => run.status !== 'running');
  expect(detail).toMatchObject({ result, run: { status: 'completed', isDraftTest, bundleDigest } });
  expect(await fixture.client.get<WorkflowBundleResponse>(`${BASE}/bundles?digest=${bundleDigest}`))
    .toEqual({ bundleDigest, bundle });
  const surface = runSurface(page, `workflow-run:${runId}`);
  await expect(surface.locator('[data-workflow-run-status]')).toHaveAttribute('data-workflow-run-status', 'completed');
  await expect(surface.getByText('Live run', { exact: true })).toBeVisible();
  await expect(surface.getByText('Draft test', { exact: true })).toHaveCount(isDraftTest ? 1 : 0);
  await surface.getByRole('tab', { name: 'Pinned source', exact: true }).click();
  const lines = bundle.files[bundle.entry].split('\n');
  await expect(sourceContent(surface).locator('.cm-line')).toHaveText(lines);
}

test('the published picker launches revision 1 without replacing head or testing a draft', async () => {
  await withChromiumFixture('workflow-published-revision', async ({ page, integration }, phase) => {
    const { client, executionDirs } = integration;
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

    phase('opening revision 1 from the served web build');
    await expectServedWebBuild(integration.garcon.baseUrl);
    await page.setViewportSize({ width: 1800, height: 1000 });
    await page.goto(integration.garcon.baseUrl);
    await dismissWorkflowSetup(page);
    const picker = await openRevisionOne(page, definitionId);
    await picker.locator('[data-workflow-start-published]').click();
    const launch = page.getByRole('dialog', { name: `Start ${NAME} revision 1`, exact: true });
    const launchInputs = launch.locator('[data-workflow-launch-inputs]');
    await launchInputs.getByLabel('first_value (text)', { exact: true }).fill('from the browser');
    await expect(launchInputs.getByLabel('second_value (text)', { exact: true })).toHaveCount(0);
    await expect(page.locator('[data-workflow-editor-surface]')).toHaveCount(0);

    phase('previewing and starting the published revision');
    const published = await launchFromDialog(page, launch, executionDirs.project,
      { published: { definitionId, revision: 1 } }, { first_value: 'from the browser' });
    expect(published.preview.bundleDigest).toBe(first.bundleDigest);
    expect(published.run).toMatchObject({ bundleDigest: first.bundleDigest, isDraftTest: false });
    await expectPinnedRun(page, integration, published.run.runId, first.bundleDigest, firstBundle,
      'published revision one\r\nfrom the browser', false);

    phase('opening and editing a separate draft from revision 1');
    await (await openRevisionOne(page, definitionId)).locator('[data-workflow-open-draft]').click();
    const draft = page.locator('[data-workflow-editor-surface]');
    const source = sourceContent(draft);
    await expect(source).toContainText('inputs["first_value"]');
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
    await draft.locator('[data-workflow-test-draft]').click();
    const tested = await launchFromDialog(page, page.getByRole('dialog', { name: 'Test draft as a live run', exact: true }),
      executionDirs.project, { draft: { bundle: draftBundle } }, {});
    expect(tested.run.runId).not.toBe(published.run.runId);
    expect(tested.preview.bundleDigest).not.toBe(first.bundleDigest);
    expect(tested.preview.bundleDigest).not.toBe(second.bundleDigest);
    await expectPinnedRun(page, integration, tested.run.runId, tested.preview.bundleDigest, draftBundle, 'edited draft', true);

    expect(await definition()).toEqual(before);
    expect(await client.get<WorkflowBundleResponse>(`${BASE}/bundles?digest=${second.bundleDigest}`))
      .toEqual({ bundleDigest: second.bundleDigest, bundle: secondBundle });
    const listed = (await runs()).runs;
    expect(listed).toHaveLength(2);
    expect(listed).toEqual(expect.arrayContaining([
      expect.objectContaining({ runId: published.run.runId, isDraftTest: false }),
      expect.objectContaining({ runId: tested.run.runId, isDraftTest: true }),
    ]));
  }, undefined, { serverEnvironment: { GARCON_WORKFLOW_LIVE: '1' } });
}, 180_000);

import { WORKFLOW_SEMANTICS } from '../../../contract/workflow-types.js';
import { expect as bunExpect, test } from 'bun:test';
import { chmod, copyFile, mkdir, readFile, symlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { expect } from 'playwright/test';
import type { PullRequestBrowserList, PullRequestConnectionResponse } from '../../../contract/pull-request-browser.js';
import type {
  PullRequestTriggerConfig,
  PullRequestTriggerPreviewResponse,
  PullRequestTriggerResponse,
} from '../../../contract/pull-request-trigger.js';
import type { WorkflowDefinition, WorkflowRunsResponse } from '../../../contract/workflow-types.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { FAKE_GH_CLI, initializeFixtureRepository } from '../../support/git-fixture.js';
import { dismissWorkflowSetup, openWorkflowLibrary } from '../../support/workflow-browser.js';

const browser = '/api/v1/pull-requests';
const triggers = browser + '/triggers';
const workflows = '/api/v1/workflows';
const head = 'a'.repeat(40);

function triggerSource(name: string, output: string): string {
  return `async def run(wf, inputs):
    return ${JSON.stringify(output)}
workflow(name=${JSON.stringify(name)}, inputs={ "sha": "text" }, run=run)
`;
}

test('an earlier paused trigger is reviewed and reapproved on the latest save from the Library', async () => {
  await withChromiumFixture('workflow-trigger-review', async ({ page, integration, assertNoBrowserErrors }) => {
    const { client, executionDirs } = integration;
    const projectPath = executionDirs.project;
    const { connection } = await client.post<PullRequestConnectionResponse>(`${browser}/connections`, {
      executorId: client.executorId, projectPath,
    });
    const query = `?connectionId=${encodeURIComponent(connection.id)}`;
    const status = () => client.get<PullRequestTriggerResponse>(`${triggers}${query}`);
    const list = () => client.get<PullRequestBrowserList>(`${browser}/list${query}`);
    const runs = () => client.get<WorkflowRunsResponse>(`${workflows}/runs?origin=pullRequest`);
    await expect.poll(async () => (await list()).connection.scan.status).toBe('ok');

    const definitionId = crypto.randomUUID();
    const name = 'Synthetic trigger review';
    const publish = (output: string, expectedRevision?: number) =>
      client.post<WorkflowDefinition>(`${workflows}/definitions/publish`, {
        requestId: crypto.randomUUID(), definitionId, name,
        ...(expectedRevision === undefined ? {} : { expectedRevision }),
        bundle: {
          entry: 'main.py', semanticsVersion: WORKFLOW_SEMANTICS,
          files: { 'main.py': triggerSource(name, output) },
        },
      });
    const first = await publish('synthetic earlier save');
    bunExpect(first).toMatchObject({ definitionId, revision: 1 });
    const config: PullRequestTriggerConfig = {
      connectionId: connection.id,
      definitionId,
      revision: first.revision,
      target: { executorId: client.executorId, projectPath, agentId: 'shell' },
      budget: { maxLaunches: 1 },
      fixedInputs: {},
      eventInputs: { sha: 'observedHead' },
      filters: { skipDrafts: true, trustedAuthorsOnly: true, onlyWhenReviewRequested: false },
      debounceMinutes: 0,
      dailyLimit: 2,
      maxFirings: 2,
    };
    const initialPreview = await client.post<PullRequestTriggerPreviewResponse>(`${triggers}/preview`, config);
    const { trigger: enrolled } = await client.post<PullRequestTriggerResponse>(`${triggers}/enable`, {
      config, configDigest: initialPreview.configDigest,
    });
    if (!enrolled) throw new Error('Missing approved trigger');
    await expect.poll(async () => (await status()).trigger?.baselineEstablished).toBe(true);
    const second = await publish('synthetic latest save', first.revision);
    bunExpect(second).toMatchObject({ definitionId, revision: 2 });

    await page.setViewportSize({ width: 2200, height: 1000 });
    await page.goto(integration.garcon.baseUrl);
    await dismissWorkflowSetup(page);
    const library = await openWorkflowLibrary(page);
    await library.locator(`[data-workflow-library-definition="${definitionId}"]`).click();
    const details = page.locator('[data-workflow-definition-details]');
    await expect(details).toBeVisible();
    await expect(details.locator('[data-workflow-revision-status]')).toContainText(`${name} is ready.`);
    await details.locator('[data-workflow-configure-pr]').click();
    const setup = page.locator('[data-workflow-pr-trigger]');
    await expect(setup).toBeVisible();
    const triggerStatus = setup.locator('[data-workflow-pr-trigger-status]');
    await expect(triggerStatus).toContainText('Enabled, waiting for changes');
    const saveReview = setup.locator('[data-workflow-pr-save-review]');
    await expect(saveReview).toContainText('Uses earlier save');
    const reviewStart = setup.locator('[data-workflow-pr-review-start]');
    await expect(reviewStart).toBeDisabled();
    await expect(setup.getByText('Pause the current trigger before approving a replacement.')).toBeVisible();
    await setup.getByRole('button', { name: 'Pause trigger', exact: true }).click();
    await expect(triggerStatus).toContainText('Paused');
    await expect(reviewStart).toBeEnabled();
    await reviewStart.click();

    const review = setup.locator('[data-workflow-pr-review]');
    await expect(review).toHaveAttribute('data-workflow-pr-review-phase', 'ready');
    await expect(review).toContainText('Review the source, inputs, target, limits and posting consequences before previewing the updated trigger.');
    await expect(review).toContainText('A replacement starts a fresh firing allowance.');
    await expect(review).toContainText('No input mapping changes.');
    const diff = review.locator('[data-workflow-source-diff]');
    await expect(diff.locator('[aria-label="Previous"]')).toContainText('synthetic earlier save');
    await expect(diff.locator('[aria-label="Current"]')).toContainText('synthetic latest save');
    const previewButton = setup.locator('[data-workflow-pr-trigger-preview]');
    const enable = setup.locator('[data-workflow-pr-trigger-enable]');
    await expect(enable).toBeDisabled();
    await expect(previewButton).toBeEnabled();
    bunExpect((await runs()).runs).toEqual([]);
    bunExpect((await client.listChats()).sessions).toEqual([]);
    bunExpect(await Bun.file(join(projectPath, 'gh-comments.json')).exists()).toBe(false);

    await previewButton.click();
    const matches = setup.locator('[data-workflow-pr-trigger-matches]');
    await expect(matches).toContainText('#7');
    await expect(matches).toContainText('Draft pull request');
    const consent = setup.getByRole('checkbox', { name: /^Approve future eligible heads/ });
    await expect(consent).not.toBeChecked();
    await expect(enable).toBeDisabled();
    await expect(setup.locator('[data-workflow-pr-post-option]')).not.toBeChecked();
    await expect(setup.locator('[data-workflow-pr-post-consent]')).toHaveCount(0);
    bunExpect((await runs()).runs).toEqual([]);
    bunExpect((await client.listChats()).sessions).toEqual([]);
    bunExpect(await Bun.file(join(projectPath, 'gh-comments.json')).exists()).toBe(false);
    await consent.check();
    await expect(enable).toBeEnabled();
    await enable.click();
    await expect(triggerStatus).toContainText('2 firings left');
    await expect(triggerStatus).not.toContainText('Paused');
    await expect(review).toHaveCount(0);
    await expect.poll(async () => (await status()).trigger?.baselineEstablished).toBe(true);
    bunExpect((await status()).trigger).toMatchObject({
      id: enrolled.id, enabled: true, generation: enrolled.generation + 1,
      config: { ...config, revision: second.revision },
    });
    bunExpect((await runs()).runs).toEqual([]);
    bunExpect((await client.listChats()).sessions).toEqual([]);
    bunExpect(await Bun.file(join(projectPath, 'gh-comments.json')).exists()).toBe(false);
    const calls = (await readFile(join(projectPath, 'gh-calls.jsonl'), 'utf8'))
      .trim().split('\n').map(line => JSON.parse(line) as string[]);
    bunExpect(calls.filter(args => args.includes('POST'))).toEqual([]);
    assertNoBrowserErrors();
  }, undefined, {
    executionBackend: 'local',
    resolveServerEnvironment: dirs => ({ GARCON_WORKFLOW_LIVE: '1', GARCON_WORKFLOW_AUTOMATIC: '1', PATH: join(dirs.root, 'gh-bin') }),
    prepareWorkspace: async dirs => {
      const bin = join(dirs.root, 'gh-bin');
      const git = Bun.which('git');
      if (!git) throw new Error('Missing Git for the repository fixture.');
      await mkdir(bin);
      await copyFile(FAKE_GH_CLI, join(bin, 'gh'));
      await chmod(join(bin, 'gh'), 0o755);
      await symlink(process.execPath, join(bin, 'bun'));
      await symlink(git, join(bin, 'git'));
      await initializeFixtureRepository(dirs.project);
      await writeFile(join(dirs.project, 'gh-fixture.json'), JSON.stringify({
        label: 'synthetic-reviewer',
        pulls: [{ number: 7, title: 'Synthetic pull request', headRefOid: head, isDraft: true }],
      }));
    },
  });
}, 120_000);

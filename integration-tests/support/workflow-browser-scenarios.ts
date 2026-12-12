import type { Page } from 'playwright';
import { expect } from 'playwright/test';
import type { IntegrationFixture } from './integration-fixture.js';
import {
  LIVE_RUN_SOURCE_MARKER,
  editorSurface,
  expectSourceNotPainted,
  mockWorkflowAuthoring,
  mockWorkflowRun,
  openLiveRun,
  openNewWorkflow,
  openWorkspace,
  runSurface,
  selectTab,
  sourceContent,
  sourcePoint,
  tabFor,
  typeIntoSource,
  windowIdOf,
} from './workflow-browser.js';

async function waitForStoredText(page: Page, text: string): Promise<void> {
  await expect.poll(() => page.evaluate((needle) => Object.keys(localStorage)
    .some((key) => (localStorage.getItem(key) ?? '').includes(needle)), text),
  { message: `"${text}" is stored in the browser` }).toBe(true);
}

async function moveActiveTab(page: Page, windowId: string, action: string): Promise<void> {
  await page.locator(`[data-workspace-window-menu-trigger="${windowId}"]`).click();
  await page.locator(`[data-workspace-window-menu="${windowId}"] [data-workspace-window-tab-action="${action}"]`).click();
}

async function toggleFullscreen(page: Page, windowId: string, label: 'Fullscreen' | 'Exit fullscreen'): Promise<void> {
  const control = page.locator(`[data-workspace-window-fullscreen="${windowId}"]`);
  await control.click();
  await expect(control).toHaveAttribute('aria-label', label === 'Fullscreen' ? 'Exit fullscreen' : 'Fullscreen');
}

export async function reloadRestoresVisibleSources(page: Page, integration: IntegrationFixture): Promise<void> {
  await mockWorkflowAuthoring(page);
  await mockWorkflowRun(page);
  const chatSurface = await openWorkspace(page, integration, 1600);
  const draftId = await openNewWorkflow(page);
  const draft = editorSurface(page, draftId);
  const chatWindow = await windowIdOf(page, draftId);
  await moveActiveTab(page, chatWindow, 'move-new-right');
  await expect.poll(() => windowIdOf(page, draftId)).not.toBe(chatWindow);
  const workflowWindow = await windowIdOf(page, draftId);
  await expect(sourceContent(draft)).toBeVisible();
  await typeIntoSource(page, draft, '\n-- synthetic reload marker');
  await waitForStoredText(page, 'synthetic reload marker');
  await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');

  const runId = await openLiveRun(page);
  expect(await windowIdOf(page, runId)).toBe(workflowWindow);
  const run = runSurface(page, runId);
  await run.getByRole('tablist', { name: 'Workflow views' }).getByRole('tab', { name: 'Pinned source', exact: true }).click();
  await expect(sourceContent(run)).toContainText(LIVE_RUN_SOURCE_MARKER);

  await page.reload();
  await expect(tabFor(page, chatSurface)).toHaveAttribute('aria-selected', 'true');
  expect(await windowIdOf(page, runId)).toBe(workflowWindow);
  await expect(tabFor(page, runId)).toHaveAttribute('aria-selected', 'true');
  await expect(sourceContent(run)).toBeVisible();
  await expect(sourceContent(run)).toContainText(LIVE_RUN_SOURCE_MARKER);
  await expect(run.getByRole('tab', { name: 'Pinned source', exact: true })).toHaveAttribute('aria-selected', 'true');

  await selectTab(page, draftId);
  await expect(sourceContent(draft)).toBeVisible();
  await expect(sourceContent(draft)).toContainText('synthetic reload marker');
  await typeIntoSource(page, draft, '\n-- typed after the first reload');
  await waitForStoredText(page, 'typed after the first reload');
  await expect(draft.locator('[data-workflow-validation-status]')).toHaveText('No problems');

  await page.reload();
  expect(await windowIdOf(page, draftId)).toBe(workflowWindow);
  await expect(tabFor(page, draftId)).toHaveAttribute('aria-selected', 'true');
  await expect(sourceContent(draft)).toBeVisible();
  await expect(sourceContent(draft)).toContainText('typed after the first reload');
  await typeIntoSource(page, draft, '\n-- typed after the second reload');
  await selectTab(page, runId);
  await expect(sourceContent(run)).toContainText(LIVE_RUN_SOURCE_MARKER);
}

export async function fullscreenDetachesAndRestoresSource(page: Page, integration: IntegrationFixture): Promise<void> {
  await mockWorkflowAuthoring(page);
  const chatSurface = await openWorkspace(page, integration, 1600);
  const draftId = await openNewWorkflow(page);
  const draft = editorSurface(page, draftId);
  const chatWindow = await windowIdOf(page, draftId);
  await moveActiveTab(page, chatWindow, 'move-new-right');
  await expect.poll(() => windowIdOf(page, draftId)).not.toBe(chatWindow);
  const draftWindow = await windowIdOf(page, draftId);
  await expect(tabFor(page, chatSurface)).toHaveAttribute('aria-selected', 'true');
  await expect(sourceContent(draft)).toBeVisible();
  await typeIntoSource(page, draft, '\n-- before another pane is fullscreen');
  const point = await sourcePoint(draft);

  await toggleFullscreen(page, chatWindow, 'Fullscreen');
  await expectSourceNotPainted(page, draftId, point);
  await page.keyboard.type('stray');
  await toggleFullscreen(page, chatWindow, 'Exit fullscreen');
  await expect(sourceContent(draft)).toBeVisible();
  await expect(sourceContent(draft)).toContainText('before another pane is fullscreen');
  await expect(sourceContent(draft)).not.toContainText('stray');
  await typeIntoSource(page, draft, '\n-- after the other pane exits fullscreen');

  await toggleFullscreen(page, draftWindow, 'Fullscreen');
  await expect(sourceContent(draft)).toBeVisible();
  await typeIntoSource(page, draft, '\n-- inside its own fullscreen');
  await toggleFullscreen(page, draftWindow, 'Exit fullscreen');
  await expect(sourceContent(draft)).toBeVisible();

  const coverId = await openNewWorkflow(page);
  expect(await windowIdOf(page, coverId)).toBe(draftWindow);
  await expectSourceNotPainted(page, draftId, point);
  await selectTab(page, draftId);
  for (const marker of ['before another pane is fullscreen', 'after the other pane exits fullscreen', 'inside its own fullscreen']) {
    await expect(sourceContent(draft)).toContainText(marker);
  }
  await typeIntoSource(page, draft, '\n-- after returning to the tab');
}

import { expect, test } from 'bun:test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import {
  adaptTitlebarControlsWhileStylesheetLoads,
  CHAT_AGENT_TAGS_RESIZE,
  FILE_BREADCRUMBS_RESIZE,
  resizeChatBoardWhileTitlebarTriggerIsWithheld,
  resizeFilesWindowWhileTitlebarTriggerIsWithheld,
  SURFACE_ACTIONS_RESIZE,
} from '../../support/workspace-titlebar-scenarios.js';

test('adapts window title-bar controls without a ResizeObserver loop while a stylesheet loads', async () => {
  await withChromiumFixture('titlebar-held-stylesheet', async ({ page, integration, assertNoBrowserErrors }) => {
    const windowErrors = await adaptTitlebarControlsWhileStylesheetLoads(page, integration);
    expect(windowErrors).toEqual([]);
    assertNoBrowserErrors();
  });
}, 120_000);

test('measures file breadcrumbs outside the ResizeObserver delivery while a stylesheet loads', async () => {
  await withChromiumFixture('file-breadcrumbs-held-stylesheet', async ({ page, integration, assertNoBrowserErrors }) => {
    const windowErrors = await resizeFilesWindowWhileTitlebarTriggerIsWithheld(page, integration, FILE_BREADCRUMBS_RESIZE);
    expect(windowErrors).toEqual([]);
    assertNoBrowserErrors();
  });
}, 120_000);

test('measures surface actions outside the ResizeObserver delivery while a stylesheet loads', async () => {
  await withChromiumFixture('surface-actions-held-stylesheet', async ({ page, integration, assertNoBrowserErrors }) => {
    const windowErrors = await resizeFilesWindowWhileTitlebarTriggerIsWithheld(page, integration, SURFACE_ACTIONS_RESIZE);
    expect(windowErrors).toEqual([]);
    assertNoBrowserErrors();
  });
}, 120_000);

test('measures chat agent tags outside the ResizeObserver delivery while a stylesheet loads', async () => {
  await withChromiumFixture('chat-agent-tags-held-stylesheet', async ({ page, integration, assertNoBrowserErrors }) => {
    const windowErrors = await resizeChatBoardWhileTitlebarTriggerIsWithheld(page, integration, CHAT_AGENT_TAGS_RESIZE);
    expect(windowErrors).toEqual([]);
    assertNoBrowserErrors();
  });
}, 120_000);

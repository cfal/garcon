import { expect, test } from 'bun:test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { adaptTitlebarControlsWhileStylesheetLoads } from '../../support/workspace-titlebar-scenarios.js';

test('adapts window title-bar controls without a ResizeObserver loop while a stylesheet loads', async () => {
  await withChromiumFixture('titlebar-held-stylesheet', async ({ page, integration, assertNoBrowserErrors }) => {
    const windowErrors = await adaptTitlebarControlsWhileStylesheetLoads(page, integration);
    expect(windowErrors).toEqual([]);
    assertNoBrowserErrors();
  });
}, 120_000);

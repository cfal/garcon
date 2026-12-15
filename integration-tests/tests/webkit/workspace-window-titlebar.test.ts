import { expect, test } from 'bun:test';
import { webkit, type Page } from 'playwright';
import { authenticateChromiumContext } from '../../support/chromium-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { withIntegrationFixture, type IntegrationFixture } from '../../support/integration-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { requireCurrentWebBuild } from '../../support/web-build-gate.js';
import {
  adaptTitlebarControlsWhileStylesheetLoads,
  CHAT_AGENT_TAGS_RESIZE,
  FILE_BREADCRUMBS_RESIZE,
  resizeChatBoardWhileTitlebarTriggerIsWithheld,
  resizeFilesWindowWhileTitlebarTriggerIsWithheld,
  SURFACE_ACTIONS_RESIZE,
} from '../../support/workspace-titlebar-scenarios.js';

async function expectNoWebKitErrors(
  fixtureName: string,
  scenario: (page: Page, integration: IntegrationFixture) => Promise<readonly string[]>,
): Promise<void> {
  await requireCurrentWebBuild();
  await withIntegrationFixture(fixtureName, async integration => {
    const browser = await webkit.launch({ headless: true, timeout: 20_000 });
    try {
      const context = await browser.newContext({ viewport: { width: 1400, height: 900 }, serviceWorkers: 'block' });
      await authenticateChromiumContext(context, integration);
      await context.addInitScript(seedLocalSettings, { allowDirectChats: true, composerInputMode: 'source' });
      const pageErrors: string[] = [];
      context.on('weberror', event => pageErrors.push(event.error().message));
      const page = await context.newPage();
      page.setDefaultTimeout(15_000);
      const windowErrors = await scenario(page, integration);
      expect({ pageErrors, windowErrors }).toEqual({ pageErrors: [], windowErrors: [] });
    } finally {
      await withTimeout(browser.close(), 10_000, () => 'WebKit browser did not close.').catch(() => undefined);
    }
  });
}

test('WebKit adapts window title-bar controls without a ResizeObserver loop while a stylesheet loads', async () => {
  await expectNoWebKitErrors('webkit-titlebar-held-stylesheet', adaptTitlebarControlsWhileStylesheetLoads);
}, 120_000);

test('WebKit measures file breadcrumbs outside the ResizeObserver delivery while a stylesheet loads', async () => {
  await expectNoWebKitErrors(
    'webkit-file-breadcrumbs-held-stylesheet',
    (page, integration) => resizeFilesWindowWhileTitlebarTriggerIsWithheld(page, integration, FILE_BREADCRUMBS_RESIZE),
  );
}, 120_000);

test('WebKit measures surface actions outside the ResizeObserver delivery while a stylesheet loads', async () => {
  await expectNoWebKitErrors(
    'webkit-surface-actions-held-stylesheet',
    (page, integration) => resizeFilesWindowWhileTitlebarTriggerIsWithheld(page, integration, SURFACE_ACTIONS_RESIZE),
  );
}, 120_000);

test('WebKit measures chat agent tags outside the ResizeObserver delivery while a stylesheet loads', async () => {
  await expectNoWebKitErrors(
    'webkit-chat-agent-tags-held-stylesheet',
    (page, integration) => resizeChatBoardWhileTitlebarTriggerIsWithheld(page, integration, CHAT_AGENT_TAGS_RESIZE),
  );
}, 120_000);

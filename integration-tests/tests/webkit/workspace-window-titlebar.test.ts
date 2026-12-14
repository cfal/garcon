import { expect, test } from 'bun:test';
import { webkit } from 'playwright';
import { authenticateChromiumContext } from '../../support/chromium-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';
import { requireCurrentWebBuild } from '../../support/web-build-gate.js';
import { adaptTitlebarControlsWhileStylesheetLoads } from '../../support/workspace-titlebar-scenarios.js';

test('WebKit adapts window title-bar controls without a ResizeObserver loop while a stylesheet loads', async () => {
  await requireCurrentWebBuild();
  await withIntegrationFixture('webkit-titlebar-held-stylesheet', async integration => {
    const browser = await webkit.launch({ headless: true, timeout: 20_000 });
    try {
      const context = await browser.newContext({ viewport: { width: 1400, height: 900 }, serviceWorkers: 'block' });
      await authenticateChromiumContext(context, integration);
      await context.addInitScript(seedLocalSettings, { allowDirectChats: true, composerInputMode: 'source' });
      const pageErrors: string[] = [];
      context.on('weberror', event => pageErrors.push(event.error().message));
      const page = await context.newPage();
      page.setDefaultTimeout(15_000);
      const windowErrors = await adaptTitlebarControlsWhileStylesheetLoads(page, integration);
      expect({ pageErrors, windowErrors }).toEqual({ pageErrors: [], windowErrors: [] });
    } finally {
      await withTimeout(browser.close(), 10_000, () => 'WebKit browser did not close.').catch(() => undefined);
    }
  });
}, 120_000);

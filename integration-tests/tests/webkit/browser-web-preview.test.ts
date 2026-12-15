import { test } from 'bun:test';
import { expect, webkit } from 'playwright/test';
import type { BrowserTabResponse } from '../../../contract/browser.js';
import { browserEnvironment, browserEvent, browserExecutablePath } from '../../support/browser-fixture.js';
import { authenticateChromiumContext } from '../../support/chromium-fixture.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { requireCurrentWebBuild } from '../../support/web-build-gate.js';

test.skipIf(!browserExecutablePath)('mobile WebKit paints a preview and forwards touch input', async () => {
  await requireCurrentWebBuild();
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    fetch: () => new Response('<!doctype html><title>Touch target</title><body style="margin:0;height:100vh;background:red" onclick="document.body.style.background=\'lime\'">',
      { headers: { 'Content-Type': 'text/html' } }),
  });
  try {
    await withIntegrationFixture('webkit-browser-preview', async integration => {
      const { client } = integration;
      await client.post<BrowserTabResponse>('/api/v1/browser/tabs', {
        executorId: client.executorId, url: `http://127.0.0.1:${server.port}/`,
      });
      await client.waitForEvent(browserEvent('browser-tab-updated', event => event.tab.title === 'Touch target'), 'touch target ready');
      const browser = await webkit.launch();
      try {
        const context = await browser.newContext({
          viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true, serviceWorkers: 'block',
        });
        await authenticateChromiumContext(context, integration);
        await context.addInitScript(() => {
          const key = 'pref_local_settings';
          const stored = JSON.parse(globalThis.localStorage.getItem(key) ?? '{}');
          globalThis.localStorage.setItem(key, JSON.stringify({ ...stored, mobileNavigationExtras: ['browser'] }));
        });
        const page = await context.newPage();
        await page.goto(`${integration.garcon.baseUrl}/`);
        await page.getByRole('button', { name: 'Browser tab actions', exact: true }).first().tap();
        await page.getByRole('menuitem', { name: /Touch target/ }).tap();
        const canvas = page.locator('canvas:visible').first();
        const color = () => canvas.evaluate((node: HTMLCanvasElement) => {
          if (node.height <= node.width) return 'awaiting portrait frame';
          const [red, green] = node.getContext('2d')!.getImageData(8, 8, 1, 1).data;
          return red > 200 ? 'red' : green > 200 ? 'green' : 'other';
        });
        await expect.poll(color, { timeout: 15_000 }).toBe('red');
        await canvas.tap();
        await expect.poll(color, { timeout: 15_000 }).toBe('green');
      } finally {
        await browser.close();
      }
    }, { serverEnvironment: browserEnvironment() });
  } finally {
    server.stop(true);
  }
}, 120_000);

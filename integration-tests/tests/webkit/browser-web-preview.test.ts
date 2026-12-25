import { test } from 'bun:test';
import { expect, webkit } from 'playwright/test';
import type { BrowserTabResponse } from '../../../contract/browser.js';
import { browserEnvironment, browserEvent, browserExecutablePath } from '../../support/browser-fixture.js';
import {
  SELECT_CLOSED_ALPHA, SELECT_COMMITTED_BETA, SELECT_COMMITTED_COLOR, nearColor, pixelAt, regionCenterInElement, selectRegions,
  serveSelectFixture, waitForCanvas, type ImageRegion,
} from '../../support/browser-select.js';
import { authenticateChromiumContext } from '../../support/chromium-fixture.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { dismissNewChatLanding } from '../../support/new-chat-project.js';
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
        await dismissNewChatLanding(page);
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

test.skipIf(!browserExecutablePath)('mobile WebKit taps a native select option painted in the preview', async () => {
  await requireCurrentWebBuild();
  const server = serveSelectFixture();
  try {
    await withIntegrationFixture('webkit-browser-select', async integration => {
      const { client } = integration;
      const executorId = client.executorId;
      const afterOpen = client.markEvents();
      const { runtimeId, tab } = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', {
        executorId, url: `http://127.0.0.1:${server.port}/`,
      });
      const titled = (title: string, afterIndex: number) => client.waitForEvent(browserEvent('browser-tab-updated', event =>
        event.executorId === executorId && event.runtimeId === runtimeId && event.tab.tabId === tab.tabId && event.tab.title === title),
      title, { afterIndex });
      await titled(SELECT_CLOSED_ALPHA, afterOpen);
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
        await dismissNewChatLanding(page);
        await page.getByRole('button', { name: 'Browser tab actions', exact: true }).first().tap();
        await page.getByRole('menuitem', { name: /Select closed/ }).tap();
        const canvas = page.locator('canvas:visible').first();
        const tap = async (region: ImageRegion) => {
          const box = await canvas.boundingBox();
          if (!box) throw new Error('The preview canvas has no layout box');
          const { x, y } = regionCenterInElement(region, box);
          await page.touchscreen.tap(x, y);
        };
        const closed = await waitForCanvas(canvas, image => {
          const { control, beta } = selectRegions(image);
          return image.height > image.width && control && !beta ? control : null;
        }, 'the closed select in a portrait frame');
        await tap(closed);
        const beta = await waitForCanvas(canvas, image => selectRegions(image).beta, 'the Beta option row');
        const afterIndex = client.markEvents();
        await tap(beta);
        await titled(SELECT_COMMITTED_BETA, afterIndex);
        await waitForCanvas(canvas, image => {
          const regions = selectRegions(image);
          return regions.control && !regions.beta && nearColor(pixelAt(image, 4, 4), SELECT_COMMITTED_COLOR, 40) ? true : null;
        }, 'a dismissed picker over the committed page');
      } finally {
        await browser.close();
      }
    }, { serverEnvironment: browserEnvironment() });
  } finally {
    server.stop(true);
  }
}, 120_000);

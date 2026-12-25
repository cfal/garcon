import { expect, test } from 'bun:test';
import { chromium, expect as visible, type WebSocket as ObservedSocket } from 'playwright/test';
import type { BrowserTabResponse } from '../../../contract/browser.js';
import { browserEnvironment, browserEvent, browserExecutablePath } from '../../support/browser-fixture.js';
import {
  SELECT_CLOSED_ALPHA, SELECT_COMMITTED_BETA, SELECT_COMMITTED_COLOR, SELECT_PAGE_COLOR, nearColor, pixelAt,
  openBetaCenter, regionCenterInElement, selectRegions, serveSelectFixture, waitForCanvas, type ImageRegion, type PixelImage,
} from '../../support/browser-select.js';
import { withTimeout } from '../../support/deferred.js';
import { tcpLinkProxy } from '../../support/tcp-link-proxy.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { dismissNewChatLanding } from '../../support/new-chat-project.js';

const detail = `<!doctype html><title>Detail</title><body style="margin:0;overflow:hidden">
<canvas width="1920" height="1200" style="width:100vw;height:100vh"></canvas><script>
const ctx = document.querySelector('canvas').getContext('2d');
const image = ctx.createImageData(1920,1200);
const pixels = new Uint32Array(image.data.buffer);
let seed = 123;
for (let i=0; i<pixels.length; i++) {
  seed = (Math.imul(seed,1664525)+1013904223) >>> 0;
  pixels[i] = seed | 0xff000000;
}
ctx.putImageData(image,0,0);
ctx.fillStyle='red'; ctx.fillRect(0,0,100,100);
</script>`;

test.skipIf(!browserExecutablePath)('browser viewer repaints static page on automatic preview replacement and clears on logout', async () => {
  const browser = await chromium.launch({ executablePath: browserExecutablePath });
  const server = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch: request => new Response(
    new URL(request.url).pathname === '/' ? detail : '<!doctype html><title>Static</title><body style="background:lime">',
    { headers: { 'Content-Type': 'text/html' } },
  ) });
  let proxy: Awaited<ReturnType<typeof tcpLinkProxy>> | undefined;
  try {
    await withChromiumFixture('browser-web-preview', async ({ page, integration }) => {
      const { client } = integration;
      const executorId = client.executorId;
      const url = `http://127.0.0.1:${server.port}/`;
      const { runtimeId, tab } = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', {
        executorId, url, viewport: { width: 1920, height: 1200, deviceScaleFactor: 1 },
      });
      await client.waitForEvent(browserEvent('browser-tab-updated', event => event.tab.title === 'Detail'), 'detail title');
      proxy = await tcpLinkProxy(new URL(client.baseUrl));
      await page.addInitScript(port => {
        let child: WebSocket | undefined;
        window.WebSocket = class extends WebSocket {
          constructor(url: string | URL, protocols?: string | string[]) {
            const target = new URL(url);
            const preview = target.pathname === '/tools/preview/ws/browser-preview';
            if (preview) target.port = port;
            super(target, protocols);
            if (preview) child = this;
            else if (target.pathname === '/tools/preview/ws') {
              this.addEventListener('message', event => {
                if (JSON.parse(event.data).type === 'browser-preview-retired') {
                  Reflect.set(window, 'openAtRetirement', child?.readyState === WebSocket.OPEN);
                }
              });
            }
          }
        };
      }, new URL(proxy.url).port);
      const primary: ObservedSocket[] = [];
      const children: ObservedSocket[] = [];
      const watches: string[] = [];
      const released: string[] = [];
      let primaryFrames = 0;
      let binaryFrames = 0;
      page.on('websocket', socket => {
        const path = new URL(socket.url()).pathname;
        if (path === '/tools/preview/ws') {
          primary.push(socket);
          socket.on('framesent', ({ payload }) => {
            const message = JSON.parse(payload.toString());
            if (message.type === 'browser-watch') watches.push(message.watchId);
            if (message.type === 'browser-unwatch') released.push(message.watchId);
          });
          socket.on('framereceived', ({ payload }) => {
            if (typeof payload !== 'string' || JSON.parse(payload).type === 'browser-frame') primaryFrames++;
          });
        }
        if (path === '/tools/preview/ws/browser-preview') {
          children.push(socket);
          socket.on('framereceived', ({ payload }) => {
            if (Buffer.isBuffer(payload)) binaryFrames++;
          });
        }
      });
      await page.goto(`${integration.garcon.baseUrl}/`);
      await dismissNewChatLanding(page);
      await page.getByRole('button', { name: 'Browser tab actions', exact: true }).first().click();
      await page.getByRole('menuitem', { name: /Detail/ }).click();
      const canvas = page.locator('canvas:visible').first();
      const color = () => canvas.evaluate((node: HTMLCanvasElement) => {
        const [red, green] = node.getContext('2d')!.getImageData(8, 8, 1, 1).data;
        return red > 200 && green < 50 ? 'red' : green > 200 && red < 50 ? 'green' : 'other';
      });
      await visible.poll(color, { timeout: 15_000 }).toBe('red');
      await client.post('/api/v1/browser/tabs/navigate', {
        executorId, runtimeId, tabId: tab.tabId, navigation: { kind: 'url', url: `${url}static` },
      });
      await visible.poll(color).toBe('green');
      const replacement = proxy.holdConnections();
      const original = proxy.capture(1);
      original.disconnectLeg('listener');
      await withTimeout(replacement, 5000, () => 'No automatic replacement for split viewer child');
      expect(await page.evaluate(() => Reflect.get(window, 'openAtRetirement'))).toBe(true);
      await canvas.evaluate((node: HTMLCanvasElement) => {
        node.getContext('2d')!.clearRect(0, 0, node.width, node.height);
      });
      expect(await color()).toBe('other');
      proxy.releaseConnections();
      await visible.poll(color, { timeout: 15_000 }).toBe('green');
      expect(primary).toHaveLength(1);
      expect(children).toHaveLength(2);
      original.disconnect();
      const visibility = (hidden: boolean) => page.evaluate(hidden => {
        Object.defineProperties(document, {
          hidden: { configurable: true, value: hidden },
          visibilityState: { configurable: true, value: hidden ? 'hidden' : 'visible' },
        });
        document.dispatchEvent(new Event('visibilitychange'));
      }, hidden);
      const previous = watches.at(-1);
      expect(previous).toBeDefined();
      await visibility(true);
      await visible.poll(() => released.includes(previous!)).toBe(true);
      await visible.poll(() => children[1]!.isClosed()).toBe(true);
      await canvas.evaluate((node: HTMLCanvasElement) => node.getContext('2d')!.clearRect(0, 0, node.width, node.height));
      await visibility(false);
      await visible.poll(color, { timeout: 15_000 }).toBe('green');
      expect(watches.at(-1)).not.toBe(previous);
      expect(primary).toHaveLength(1);
      expect(children).toHaveLength(3);
      expect(primaryFrames).toBe(0);
      expect(binaryFrames).toBeGreaterThanOrEqual(4);
      const beforeLogout = [...primary, ...children];
      expect(primary[0]!.isClosed()).toBe(false);
      expect(children.at(-1)!.isClosed()).toBe(false);
      await page.getByRole('button', { name: 'More actions', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
      const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
      await settings.getByRole('tab', { name: 'Authentication', exact: true }).click();
      await settings.getByRole('button', { name: 'Log out', exact: true }).click();
      await page.getByRole('dialog', { name: 'Log out of this browser?', exact: true }).getByRole('button', { name: 'Log out', exact: true }).click();
      await visible(page.getByRole('button', { name: 'Sign in', exact: true })).toBeVisible();
      await visible(page.locator('canvas')).toHaveCount(0);
      await visible.poll(() => beforeLogout.every(socket => socket.isClosed())).toBe(true);
    }, undefined, { serverEnvironment: { ...browserEnvironment(), GARCON_BASE_PATH: '/tools/preview' } }, browser);
  } finally {
    await proxy?.close();
    server.stop(true);
    await browser.close();
  }
}, 120_000);

test.skipIf(!browserExecutablePath)('browser viewer paints native select options and commits a mouse selection', async () => {
  const browser = await chromium.launch({ executablePath: browserExecutablePath });
  const server = serveSelectFixture();
  try {
    await withChromiumFixture('browser-select-preview', async ({ page, integration }) => {
      const { client } = integration;
      const executorId = client.executorId;
      const afterOpen = client.markEvents();
      const { runtimeId, tab } = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', {
        executorId, url: `http://127.0.0.1:${server.port}/`, viewport: { width: 800, height: 600, deviceScaleFactor: 2 },
      });
      const titledWhen = (description: string, afterIndex: number, matches: (title: string) => boolean) =>
        client.waitForEvent(browserEvent('browser-tab-updated', event =>
          event.executorId === executorId && event.runtimeId === runtimeId && event.tab.tabId === tab.tabId && matches(event.tab.title)),
        description, { afterIndex });
      const titled = (title: string, afterIndex: number) => titledWhen(title, afterIndex, candidate => candidate === title);
      await titled(SELECT_CLOSED_ALPHA, afterOpen);
      const beforeViewer = client.markEvents();
      await page.goto(`${integration.garcon.baseUrl}/`);
      await dismissNewChatLanding(page);
      await page.getByRole('button', { name: 'Browser tab actions', exact: true }).first().click();
      await page.getByRole('menuitem', { name: /Select closed/ }).click();
      const resized = await client.waitForEvent(browserEvent('browser-tab-updated', event =>
        event.executorId === executorId && event.runtimeId === runtimeId && event.tab.tabId === tab.tabId
        && event.tab.viewport.deviceScaleFactor !== tab.viewport.deviceScaleFactor),
      'the viewer viewport', { afterIndex: beforeViewer });
      const { width, height, deviceScaleFactor } = resized.tab.viewport;
      const expected = { width: Math.round(width * deviceScaleFactor), height: Math.round(height * deviceScaleFactor) };
      const canvas = page.locator('canvas:visible').first();
      const viewerSized = (image: PixelImage) =>
        Math.abs(image.width - expected.width) <= 1 && Math.abs(image.height - expected.height) <= 1;
      const findClosed = (committed: boolean) => (image: PixelImage) => {
        const { control, beta } = selectRegions(image);
        const background = committed ? SELECT_COMMITTED_COLOR : SELECT_PAGE_COLOR;
        return viewerSized(image) && control && !beta && nearColor(pixelAt(image, 4, 4), background, 40) ? control : null;
      };
      const findOpen = (image: PixelImage) => {
        const { control, beta } = selectRegions(image);
        return viewerSized(image) && control && beta ? { control, beta } : null;
      };
      const press = async <T>(description: string, read: (image: PixelImage) => T | null, region: (found: T) => ImageRegion) => {
        for (let attempt = 0; attempt < 10; attempt += 1) {
          const found = await waitForCanvas(canvas, read, description);
          const target = region(found);
          const box = await canvas.boundingBox();
          const size = await canvas.evaluate((node: HTMLCanvasElement) => [node.width, node.height]);
          if (!box || size[0] !== target.imageWidth || size[1] !== target.imageHeight) continue;
          const { x, y } = regionCenterInElement(target, box);
          await page.mouse.click(x, y);
          return found;
        }
        throw new Error(`The preview canvas kept resizing before ${description} could be pressed`);
      };
      const painted = () => waitForCanvas(canvas, findOpen, 'the Beta option row');
      const dismissed = () => waitForCanvas(canvas, findClosed(true), 'a dismissed picker over the committed page');

      await press('the closed select', findClosed(false), control => control);
      const opened = await painted();
      expect(opened.beta.right - opened.beta.left).toBeGreaterThan(opened.control.right - opened.control.left - 24);
      let afterIndex = client.markEvents();
      await press('the Beta option row', findOpen, ({ beta }) => beta);
      await titled(SELECT_COMMITTED_BETA, afterIndex);
      await dismissed();

      afterIndex = client.markEvents();
      await page.keyboard.press('Space');
      await titledWhen('keyboard-opened picker', afterIndex, title => openBetaCenter(title) !== null);
      await painted();
      afterIndex = client.markEvents();
      await page.keyboard.press('Escape');
      await dismissed();
      await titled(SELECT_COMMITTED_BETA, afterIndex);
    }, undefined, { serverEnvironment: browserEnvironment() }, browser);
  } finally {
    server.stop(true);
    await browser.close();
  }
}, 120_000);

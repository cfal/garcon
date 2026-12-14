import { expect, test } from 'bun:test';
import { chromium, expect as visible, type WebSocket as ObservedSocket } from 'playwright/test';
import type { BrowserTabResponse } from '../../../contract/browser.js';
import { browserEnvironment, browserEvent, browserExecutablePath } from '../../support/browser-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { tcpLinkProxy } from '../../support/tcp-link-proxy.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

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

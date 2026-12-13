import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { BrowserList, BrowserTabResponse } from '../../../contract/browser.js';
import { BrowserBulk } from '../../support/browser-bulk.js';
import { browserEnvironment, browserEvent, browserExecutablePath } from '../../support/browser-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { executionBackend } from '../../support/execution-backend.js';
import { GarconTestClient } from '../../support/garcon-client.js';
import { GarconProcess } from '../../support/garcon-process.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { throwingRejectionOf } from '../../support/promise-assertions.js';
import { tcpLinkProxy } from '../../support/tcp-link-proxy.js';

const backend = executionBackend();
const page = `<!doctype html><title>Moving</title><body style="margin:0;overflow:hidden">
<canvas width="800" height="600"></canvas><script>
const ctx = document.querySelector('canvas').getContext('2d');
const image = ctx.createImageData(800,600);
const pixels = new Uint32Array(image.data.buffer);
let seed = 17, animation;
function paint() {
  for (let i=0; i<pixels.length; i++) {
    seed = (Math.imul(seed,1664525)+1013904223) >>> 0;
    pixels[i] = seed | 0xff000000;
  }
  ctx.putImageData(image,0,0);
  animation = requestAnimationFrame(paint);
}
paint();
addEventListener('mousedown', () => {
  for (let i=0; i<2000; i++) document.title = 'Update ' + i;
  document.title = 'Storm complete';
});
addEventListener('mouseup', () => {
  cancelAnimationFrame(animation);
  ctx.fillStyle = 'lime';
  ctx.fillRect(0,0,800,600);
  document.title = 'Static';
});
</script>`;

test.skipIf(!browserExecutablePath)(`primary stays responsive during sustained web preview fan-out (${backend})`, async () => {
  const server = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch: () => new Response(page, { headers: { 'Content-Type': 'text/html' } }) });
  try {
    await withIntegrationFixture(`web-fanout-${backend}`, async fixture => {
      const { client } = fixture;
      const executorId = client.executorId;
      const opened = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', { executorId, url: `http://127.0.0.1:${server.port}/` });
      const target = { executorId, runtimeId: opened.runtimeId, tabId: opened.tab.tabId };
      const viewers = await Promise.all(Array.from({ length: 16 }, async (_, index) => {
        const observer = await fixture.connectObserver(`viewer-${index}`);
        const bulk = await BrowserBulk.connect(observer);
        const watchId = crypto.randomUUID();
        observer.sendBrowser({ type: 'browser-watch', ...target, watchId });
        const first = await bulk.next(watchId);
        return { bulk, watchId, first };
      }));

      // Start all consumers with credit withheld so the probe overlaps actual fan-out.
      const until = performance.now() + 1500;
      const consume = viewers.map(async ({ bulk, watchId, first }) => {
        let previous = first;
        let largeFrames = 0;
        while (performance.now() < until) {
          bulk.ack(previous);
          const frame = await bulk.next(watchId);
          expect(frame.seq).toBeGreaterThan(previous.seq);
          if (frame.dataBase64.length > 32_768) largeFrames++;
          previous = frame;
        }
        expect(largeFrames).toBeGreaterThanOrEqual(5);
      });
      const probe = async () => {
        let worstMs = 0;
        while (performance.now() < until) {
          const start = performance.now();
          await client.ping({ trace: 'omit' });
          worstMs = Math.max(worstMs, performance.now() - start);
          await Bun.sleep(25);
        }
        expect(worstMs).toBeLessThan(500);
      };
      await Promise.all([...consume, probe()]);
    }, { executionBackend: backend, serverEnvironment: browserEnvironment() });
  } finally {
    server.stop(true);
  }
}, 120_000);

test.skipIf(!browserExecutablePath)(`held web bulk isolates primary and recovers static frames (${backend})`, async () => {
  const server = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch: () => new Response(page, { headers: { 'Content-Type': 'text/html' } }) });
  try {
    await withIntegrationFixture(`web-bulk-${backend}`, async fixture => {
      const { client } = fixture;
      const executorId = client.executorId;
      const opened = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', { executorId, url: `http://127.0.0.1:${server.port}/` });
      const tabId = opened.tab.tabId;
      const target = { executorId, runtimeId: opened.runtimeId, tabId };
      const proxy = await tcpLinkProxy(new URL(client.baseUrl));
      try {
        const ticket = await client.bulkTicket();
        const slow = await BrowserBulk.connect(client, { ticket, port: new URL(proxy.url).port });
        const leg = proxy.capture(1);
        const observer = await fixture.connectObserver('fast');
        const fast = await BrowserBulk.connect(observer);
        const watchId = crypto.randomUUID();
        const fastId = crypto.randomUUID();
        client.sendBrowser({ type: 'browser-watch', ...target, watchId });
        const first = await slow.next(watchId);
        observer.sendBrowser({ type: 'browser-watch', ...target, watchId: fastId });
        const advance = async () => {
          const frame = await fast.next(fastId);
          fast.ack(frame);
          return frame;
        };
        await advance();
        expect((await advance()).seq).toBeGreaterThan(first.seq);
        expect(slow.received).toBe(1);
        leg.hold('fromTarget');
        slow.ack(first);
        await withTimeout(leg.waitForBytes('fromTarget', leg.received.fromTarget + 32_768), 5000, () => 'No held frame bytes');

        const chatId = fixture.newChatId();
        const agent = fixture.directAgents.openAi;
        const held = fixture.fakeProviders.openAi.holdNext({ model: agent.provider.model });
        const turn = await client.startDirectChat({ chatId, projectPath: fixture.executionDirs.project, content: 'Synthetic held turn', agent });
        await held.received;
        const mouse = async (action: 'down' | 'up', title: string) => {
          const afterIndex = client.markEvents();
          client.sendBrowser({ type: 'browser-input', ...target, event: {
            kind: 'mouse', action, x: 10, y: 10, button: 'left', buttons: action === 'down' ? 1 : 0, clickCount: 1, modifiers: 0,
          } });
          await client.waitForEvent(browserEvent('browser-tab-updated', event => event.tab.tabId === tabId && event.tab.title === title), title, { afterIndex });
        };
        const resize = async (width: number) => {
          const viewport = { width, height: 480, deviceScaleFactor: 1 };
          const resizeId = crypto.randomUUID();
          client.sendBrowser({ type: 'browser-resize', ...target, viewport, resizeId });
          const result = await client.waitForEvent(browserEvent('browser-resize-result', event => event.resizeId === resizeId), 'resize');
          expect(result).toMatchObject({ ...target, ok: true });
          const list = await client.get<BrowserList>(`/api/v1/browser/tabs?executorId=${executorId}`);
          expect(list.tabs[0]?.viewport).toEqual(viewport);
        };
        await mouse('down', 'Storm complete');
        await client.ping();
        await resize(640);
        const moving = await advance();
        expect((await advance()).seq).toBeGreaterThan(moving.seq);
        const aborted = held.expectAbort();
        await client.stopChat({ chatId, clientRequestId: crypto.randomUUID() });
        await aborted;
        await client.waitForTurnTerminal(chatId, turn.turnId);
        await mouse('up', 'Static');
        let marker = await advance();
        while (marker.viewportWidth !== 640 || marker.dataBase64.length > 20_000) marker = await advance();
        expect(marker.seq).toBeGreaterThan(moving.seq);
        expect(slow.received).toBe(1);
        leg.disconnectLeg('listener');
        await client.waitForEvent(event => event.type === 'bulk-retired', 'controller retired split child', { timeoutMs: 5000 });
        expect(slow.closed.settled).toBe(false);
        await client.ping();
        const replacement = await BrowserBulk.connect(client);
        const retained = await replacement.next(watchId);
        expect(retained.seq).toBeGreaterThanOrEqual(marker.seq);
        expect(retained.dataBase64 === marker.dataBase64).toBe(true);
        expect(await throwingRejectionOf(BrowserBulk.connect(client, { ticket }))).toThrow('Bulk handshake rejected');
        replacement.ack(first);
        await resize(720);
        while ((await advance()).viewportWidth !== 720) continue;
        expect(replacement.received).toBe(1);
        replacement.ack(retained);
        const resized = await replacement.next(watchId);
        expect(resized.seq).toBeGreaterThan(retained.seq);
        client.sendBrowser({ type: 'browser-unwatch', executorId, tabId, watchId });
        const fresh = crypto.randomUUID();
        client.sendBrowser({ type: 'browser-watch', ...target, watchId: fresh });
        client.sendBrowser({ type: 'browser-unwatch', executorId, tabId, watchId });
        await client.ping();
        replacement.ack(resized);
        replacement.ack(await replacement.next(fresh));
        await observer.disconnect();
        await withTimeout(fast.closed.promise, 5000, () => 'Orphaned child');
        const parent = await fixture.connectObserver('replacement');
        const child = await BrowserBulk.connect(parent);
        const parentWatch = crypto.randomUUID();
        parent.sendBrowser({ type: 'browser-watch', ...target, watchId: parentWatch });
        child.ack(await child.next(parentWatch));
        await client.delete('/api/v1/browser/tabs', target);
        await parent.waitForEvent(browserEvent('browser-tab-closed', event => event.tabId === tabId), 'tab close');
        await client.ping();
        await fixture.restartGarcon();
        const list = await fixture.client.get<BrowserList>(`/api/v1/browser/tabs?executorId=${executorId}`);
        expect(list.runtimeId).not.toBe(target.runtimeId);
        expect(list.tabs).toEqual([]);
        fixture.client.sendBrowser({ type: 'browser-watch', ...target, watchId: crypto.randomUUID() });
        const stale = await fixture.client.waitForEvent(browserEvent('browser-error', event => event.tabId === tabId), 'old runtime');
        expect(stale.code).toBe('BROWSER_RUNTIME_CHANGED');
      } finally {
        await proxy.close();
      }
    }, { executionBackend: backend, serverEnvironment: { ...browserEnvironment(), GARCON_BASE_PATH: '/tools/preview' } });
  } finally {
    server.stop(true);
  }
}, 120_000);

if (backend === 'local') {
  test('auth-disabled Local still requires the current single-use bulk ticket', async () => {
    const root = await mkdtemp(join(tmpdir(), 'web-pair-'));
    const dirs = {
      configDir: join(root, 'config'), workspaceDir: join(root, 'workspace'),
      projectDir: join(root, 'project'), homeDir: join(root, 'home'),
    };
    try {
      await Promise.all(Object.values(dirs).map(dir => mkdir(dir)));
      const server = await GarconProcess.start({
        ...dirs, repoRoot: join(import.meta.dir, '../../..'), authentication: 'existing',
        environment: { GARCON_DISABLE_AUTH: 'true' },
      });
      try {
        const client = await GarconTestClient.connect(server.baseUrl);
        try {
          const stale = await client.bulkTicket();
          const ticket = await client.bulkTicket();
          expect(await throwingRejectionOf(BrowserBulk.connect(client, { ticket: stale }))).toThrow('Bulk handshake rejected');
          const child = await BrowserBulk.connect(client, { ticket });
          expect(await throwingRejectionOf(BrowserBulk.connect(client, { ticket }))).toThrow('Bulk handshake rejected');
          await client.ping();
          expect(child.closed.settled).toBe(false);
          child.close();
        } finally {
          await client.close();
        }
      } finally {
        await server.stop();
      }
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });
}

import { expect, test } from 'bun:test';
import type { BrowserCloseResponse, BrowserTabResponse } from '../../../contract/browser.js';
import { exerciseStartup, startupCases } from '../../support/browser-startup.js';
import { BrowserPreview } from '../../support/browser-preview.js';
import { browserEnvironment, browserEvent, browserExecutablePath } from '../../support/browser-fixture.js';
import { controllerToWorkerDirection, withBulkFixture } from '../../support/executor-bulk-fixture.js';
import { remoteLaneBackends } from '../../support/execution-backend.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const ANIMATED = `<!doctype html><html><head><title>Animated</title></head><body style="margin:0">
<canvas id="noise" width="480" height="360"></canvas>
<script>
const context = document.getElementById('noise').getContext('2d');
const image = context.createImageData(480, 360);
function draw() {
  for (let index = 0; index < image.data.length; index += 4) {
    const value = Math.random() * 255;
    image.data[index] = value;
    image.data[index + 1] = 255 - value;
    image.data[index + 2] = (value * 7) % 255;
    image.data[index + 3] = 255;
  }
  context.putImageData(image, 0, 0);
  requestAnimationFrame(draw);
}
draw();
</script></body></html>`;

const STILL = '<!doctype html><html><head><title>Still</title></head><body>Still</body></html>';

function serveFixture() {
  return Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch: request => new Response(new URL(request.url).pathname === '/still' ? STILL : ANIMATED, {
      headers: { 'content-type': 'text/html' },
    }),
  });
}

async function receiveFrames(
  child: BrowserPreview,
  watchId: string,
  target: { executorId: string; tabId: string },
  count: number,
  afterSeq: number,
  timeoutMs = 10_000,
) {
  let lastSeq = afterSeq;
  let bytes = 0;
  for (let received = 0; received < count; received++) {
    const frame = await child.next(watchId, timeoutMs);
    expect(frame.tabId).toBe(target.tabId);
    expect(frame.executorId).toBe(target.executorId);
    expect(frame.seq).toBeGreaterThan(lastSeq);
    lastSeq = frame.seq;
    bytes += frame.jpeg.byteLength;
    child.ack(frame);
  }
  return { lastSeq, bytes };
}

for (const backend of remoteLaneBackends()) {
  test.skipIf(!browserExecutablePath)(`browser automation refreshes policy after bulk acquisition (${backend})`, async () => {
    const server = serveFixture();
    try {
      await withBulkFixture('browser-policy', backend, async ({ client }, proxy, primary, bulk) => {
        const executorId = client.executorId;
        const opened = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', {
          executorId, url: `http://127.0.0.1:${server.port}/`,
        });
        const target = { executorId, tabId: opened.tab.tabId };
        await client.post('/api/v1/browser/tabs/control', { ...target, action: 'release' });
        const reconnect = proxy.holdConnections();
        bulk.disconnect();
        await reconnect;
        const pending = rejectionOf(client.post('/api/v1/browser/tabs/automate', { ...target, action: 'snapshot' }));
        await Bun.sleep(150);
        await client.put('/api/v1/browser/policy', {
          policy: { defaults: { access: 'deny', downloads: 'deny', uploads: 'deny' }, sites: [] },
        });
        proxy.releaseConnections();
        expect(await pending).toMatchObject({ status: 403, body: { errorCode: 'BROWSER_SITE_DENIED' } });
        expect(primary.connected).toBe(true);
        await client.delete('/api/v1/browser/tabs', target);
      }, { serverEnvironment: browserEnvironment() });
    } finally {
      server.stop(true);
    }
  }, 60_000);

  test.skipIf(!browserExecutablePath)(`first browser watch survives a bulk timeout (${backend})`, async () => {
    const server = serveFixture();
    try {
      await withBulkFixture('browser-watch-timeout', backend, async ({ client }, proxy, primary, bulk) => {
        const executorId = client.executorId;
        const opened = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', {
          executorId, url: `http://127.0.0.1:${server.port}/`,
        });
        const target = { executorId, tabId: opened.tab.tabId };
        const reconnect = proxy.holdConnections();
        bulk.disconnect();
        await reconnect;
        const afterIndex = client.markEvents();
        const child = await BrowserPreview.connect(client);
        const watchId = crypto.randomUUID();
        client.sendBrowser({ type: 'browser-watch', watchId, ...target, runtimeId: opened.runtimeId });
        const error = await client.waitForEvent(browserEvent('browser-error', message => message.tabId === target.tabId),
          'watch timeout', { afterIndex, timeoutMs: 50_000 });
        expect(error.message).toContain('did not reconnect in time');
        proxy.releaseConnections();
        await receiveFrames(child, watchId, target, 1, 0, 30_000);
        expect(primary.connected).toBe(true);
        await client.delete<BrowserCloseResponse>('/api/v1/browser/tabs', target);
      }, { serverEnvironment: browserEnvironment() });
    } finally {
      server.stop(true);
    }
  }, 120_000);

  test.skipIf(!browserExecutablePath)(`browser frames stream on bulk, leave primary to turns and resume on a replaced bulk session (${backend})`, async () => {
    const server = serveFixture();
    const origin = `http://127.0.0.1:${server.port}`;
    try {
      await withBulkFixture('browser-bulk', backend, async (fixture, _proxy, primary, bulk) => {
        const { client, directAgents } = fixture;
        const executorId = client.executorId;
        const fromWorker = controllerToWorkerDirection(backend) === 'toTarget' ? 'fromTarget' : 'toTarget';
        const opened = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', { executorId, url: `${origin}/` });
        const target = { executorId, tabId: opened.tab.tabId };
        const child = await BrowserPreview.connect(client);
        const watchId = crypto.randomUUID();
        client.sendBrowser({ type: 'browser-watch', watchId, ...target, runtimeId: opened.runtimeId });
        let { lastSeq } = await receiveFrames(child, watchId, target, 1, 0);

        const primaryBefore = primary.received[fromWorker];
        const bulkBefore = bulk.received[fromWorker];
        const streamed = await receiveFrames(child, watchId, target, 20, lastSeq);
        lastSeq = streamed.lastSeq;
        const primaryBytes = primary.received[fromWorker] - primaryBefore;
        const bulkBytes = bulk.received[fromWorker] - bulkBefore;
        expect(streamed.bytes).toBeGreaterThan(256 * 1024);
        expect(bulkBytes).toBeGreaterThan(streamed.bytes * 0.8);
        expect(primaryBytes).toBeLessThan(streamed.bytes / 10);

        bulk.hold();
        const chatId = fixture.newChatId();
        const turn = await client.startDirectChat({
          chatId, projectPath: fixture.executionDirs.project, content: 'Synthetic turn while frames are held', agent: directAgents.openAi,
        });
        expect(await client.waitForTurnTerminal(chatId, turn.turnId)).toMatchObject({ outcome: 'finished' });
        const cursor = client.markEvents();
        await client.post<BrowserTabResponse>('/api/v1/browser/tabs/navigate', {
          ...target, runtimeId: opened.runtimeId, navigation: { kind: 'url', url: `${origin}/still` },
        });
        await client.waitForEvent(browserEvent('browser-tab-updated', message =>
          message.tab.tabId === target.tabId && message.tab.title === 'Still'), 'navigation while bulk is held', { afterIndex: cursor });
        await client.post<BrowserTabResponse>('/api/v1/browser/tabs/navigate', {
          ...target, runtimeId: opened.runtimeId, navigation: { kind: 'url', url: `${origin}/` },
        });
        expect(primary.connected).toBe(true);
        bulk.restore();
        lastSeq = (await receiveFrames(child, watchId, target, 3, lastSeq)).lastSeq;

        const stale = await fixture.connectObserver('stale-viewer');
        const afterIndex = stale.markEvents();
        stale.sendBrowser({ type: 'browser-watch', watchId: crypto.randomUUID(), ...target, runtimeId: 'stale-runtime' });
        const error = await stale.waitForEvent(browserEvent('browser-error', message => message.tabId === target.tabId),
          'reject stale viewer', { afterIndex });
        expect(error.code).toBe('BROWSER_RUNTIME_CHANGED');
        bulk.disconnect();
        await receiveFrames(child, watchId, target, 3, lastSeq, 30_000);
        expect(primary.connected).toBe(true);

        await client.post('/api/v1/browser/tabs/control', { ...target, action: 'release' });
        const beforeDownload = client.markEvents();
        await client.post('/api/v1/browser/tabs/automate', {
          ...target, action: 'evaluate',
          expression: "const link=document.createElement('a');link.download='data.txt';link.href='data:text/plain,'+'x'.repeat(17*1024*1024);link.click();true",
        });
        const denied = await client.waitForEvent(browserEvent('browser-tab-updated', message =>
          message.tab.tabId === target.tabId && message.tab.downloads.some(record => record.state === 'denied')),
        'bounded download notification', { afterIndex: beforeDownload });
        expect(denied.tab.downloads[0]?.url).toMatch(/^data:text\/plain,\[\d+ bytes\]$/);
        expect(primary.connected).toBe(true);
        const closed = await client.delete<BrowserCloseResponse>('/api/v1/browser/tabs', target);
        expect(closed).toMatchObject({ tabId: target.tabId, closed: true });
      }, { serverEnvironment: browserEnvironment() });
    } finally {
      server.stop(true);
    }
  }, 120_000);
}

for (const backend of remoteLaneBackends()) {
  for (const scenario of startupCases) {
    test.skipIf(!browserExecutablePath || process.platform !== 'linux')(`browser startup ${scenario} (${backend})`,
      () => exerciseStartup(backend, scenario), 75_000);
  }
}

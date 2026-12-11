import { expect, test } from 'bun:test';
import type { BrowserCloseResponse, BrowserTabResponse } from '../../../contract/browser.js';
import { browserEnvironment, browserEvent, browserExecutablePath } from '../../support/browser-fixture.js';
import { controllerToWorkerDirection, withBulkFixture } from '../../support/executor-bulk-fixture.js';
import { remoteBackendsForTrace } from '../../support/execution-backend.js';
import type { GarconTestClient } from '../../support/garcon-client.js';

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
  client: GarconTestClient,
  target: { executorId: string; tabId: string },
  count: number,
  afterSeq: number,
  timeoutMs = 10_000,
) {
  let lastSeq = afterSeq;
  let bytes = 0;
  for (let received = 0; received < count; received++) {
    const frame = await client.waitForEvent(browserEvent('browser-frame', message =>
      message.executorId === target.executorId && message.tabId === target.tabId && message.seq > lastSeq),
    `browser frame after ${lastSeq}`, { afterIndex: 0, timeoutMs });
    lastSeq = frame.seq;
    bytes += frame.dataBase64.length;
    client.sendBrowser({ type: 'browser-frame-ack', ...target, seq: frame.seq });
  }
  return { lastSeq, bytes };
}

for (const backend of remoteBackendsForTrace()) {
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
        client.sendBrowser({ type: 'browser-watch', ...target, runtimeId: opened.runtimeId });
        let { lastSeq } = await receiveFrames(client, target, 1, 0);

        const primaryBefore = primary.received[fromWorker];
        const bulkBefore = bulk.received[fromWorker];
        const streamed = await receiveFrames(client, target, 20, lastSeq);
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
        lastSeq = (await receiveFrames(client, target, 3, lastSeq)).lastSeq;

        bulk.disconnect();
        await receiveFrames(client, target, 3, lastSeq, 30_000);
        expect(primary.connected).toBe(true);

        const closed = await client.delete<BrowserCloseResponse>('/api/v1/browser/tabs', target);
        expect(closed).toMatchObject({ tabId: target.tabId, closed: true });
      }, { serverEnvironment: browserEnvironment() });
    } finally {
      server.stop(true);
    }
  }, 120_000);
}

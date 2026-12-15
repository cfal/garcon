import { expect, test } from 'bun:test';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { ReadTextResponse } from '../../../contract/file-contracts.js';
import type { TerminalCreateResponse, TerminalListResponse, TerminalStreamServerMessage } from '../../../contract/terminal.js';
import type { BrowserList, BrowserTabResponse } from '../../../contract/browser.js';
import { BrowserPreview } from '../../support/browser-preview.js';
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

test.skipIf(!browserExecutablePath)(`two busy watches share one preview while files, terminal and chat progress (${backend})`, async () => {
  const server = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch: () => new Response(page, { headers: { 'Content-Type': 'text/html' } }) });
  try {
    await withIntegrationFixture(`web-multi-preview-${backend}`, async fixture => {
      const { client } = fixture;
      const executorId = client.executorId;
      const project = fixture.executionDirs.project;
      const content = 'synthetic payload\n'.repeat(32_768);
      await writeFile(join(project, 'payload.txt'), content);
      const route = `/api/v1/files/text?${new URLSearchParams({ executorId, projectPath: project, path: 'payload.txt' })}`;
      const inventory = await client.get<TerminalListResponse>(`/api/v1/terminals?executorId=${executorId}`);
      const { terminal } = await client.post<TerminalCreateResponse>('/api/v1/terminals', {
        executorId, expectedTerminalRuntimeId: inventory.terminalRuntimeId, requestId: 'synthetic-preview-terminal', requestedInitialWorkingDirectory: project,
      });
      const attachmentId = crypto.randomUUID();
      client.sendTerminal({ type: 'terminal-attach', terminalId: terminal.terminalId, attachmentId,
        attachmentEpoch: inventory.attachmentEpoch, clientId: 'synthetic-browser', afterSequence: 0, intent: 'restore' });
      await client.waitForEvent((event): event is Extract<TerminalStreamServerMessage, { type: 'terminal-attached' }> =>
        event.type === 'terminal-attached' && event.attachmentId === attachmentId, 'primary terminal attached');
      const watches = [];
      for (const path of ['one', 'two']) {
        const { runtimeId, tab } = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', {
          executorId, url: `http://127.0.0.1:${server.port}/${path}`,
        });
        watches.push({ executorId, runtimeId, tabId: tab.tabId, watchId: crypto.randomUUID() });
      }
      const preview = await BrowserPreview.connect(client);
      for (const watch of watches) client.sendBrowser({ type: 'browser-watch', ...watch });
      const [held, active] = await Promise.all(watches.map(watch => preview.next(watch.watchId)));
      preview.ack(active!);
      const newer = await preview.next(active!.watchId);
      expect(newer.seq).toBeGreaterThan(active!.seq);
      expect(preview.received).toBe(3);
      preview.ack(held!);
      preview.ack(newer);

      const exercisePrimary = async () => {
        const afterIndex = client.markEvents();
        client.sendTerminal({ type: 'terminal-input', terminalId: terminal.terminalId, attachmentId,
          data: "stty -echo; printf '\\033[32mprimary-progress\\033[0m\\n'\r" });
        await client.waitForEvent((event): event is Extract<TerminalStreamServerMessage, { type: 'terminal-output' }> =>
          event.type === 'terminal-output' && event.attachmentId === attachmentId && event.data.includes('\u001b[32mprimary-progress'),
        'terminal output during preview streaming', { afterIndex });
        const chatId = fixture.newChatId();
        const turn = await client.startDirectChat({
          chatId, projectPath: project, content: 'Synthetic concurrent turn', agent: fixture.directAgents.openAi,
        });
        expect(await client.waitForTurnTerminal(chatId, turn.turnId)).toMatchObject({ outcome: 'finished' });
      };
      let complete = false;
      const work = Promise.all([exercisePrimary(), client.get<ReadTextResponse>(route), client.get<ReadTextResponse>(route)])
        .then(([, first, second]) => {
          expect(first.content === content && second.content === content).toBe(true);
        }).finally(() => { complete = true; });
      await Promise.all([work, ...watches.map(async watch => {
        let seq = 0;
        let large = 0;
        const deadline = performance.now() + 30_000;
        while (!complete || large < 5) {
          if (performance.now() > deadline) throw new Error('Concurrent preview progress timed out');
          const frame = await preview.next(watch.watchId);
          expect(frame.tabId).toBe(watch.tabId);
          expect(frame.seq).toBeGreaterThan(seq);
          seq = frame.seq;
          if (frame.jpeg.byteLength > 32_768) large++;
          preview.ack(frame);
        }
      })]);
      await client.ping();
      expect(preview.closed.settled).toBe(false);
      await client.delete('/api/v1/terminals', { terminalId: terminal.terminalId, requestId: 'synthetic-preview-close' });
    }, { executionBackend: backend, serverEnvironment: browserEnvironment() });
  } finally {
    server.stop(true);
  }
}, 120_000);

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
        const preview = await BrowserPreview.connect(observer);
        const watchId = crypto.randomUUID();
        observer.sendBrowser({ type: 'browser-watch', ...target, watchId });
        const first = await preview.next(watchId);
        return { preview, watchId, first, observer };
      }));

      const until = performance.now() + 1500;
      const consume = viewers.map(async ({ preview, watchId, first }) => {
        let previous = first;
        let largeFrames = 0;
        while (performance.now() < until) {
          preview.ack(previous);
          const frame = await preview.next(watchId);
          expect(frame.seq).toBeGreaterThan(previous.seq);
          if (frame.jpeg.byteLength > 32_768) largeFrames++;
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
      await Promise.all(viewers.map(({ observer }) => observer.ping()));
    }, { executionBackend: backend, serverEnvironment: browserEnvironment() });
  } finally {
    server.stop(true);
  }
}, 120_000);

test.skipIf(!browserExecutablePath)(`held web preview isolates primary and recovers static frames (${backend})`, async () => {
  const server = Bun.serve({ hostname: '127.0.0.1', port: 0, fetch: () => new Response(page, { headers: { 'Content-Type': 'text/html' } }) });
  try {
    await withIntegrationFixture(`web-preview-${backend}`, async fixture => {
      const { client } = fixture;
      const executorId = client.executorId;
      const opened = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', { executorId, url: `http://127.0.0.1:${server.port}/` });
      const tabId = opened.tab.tabId;
      const target = { executorId, runtimeId: opened.runtimeId, tabId };
      const proxy = await tcpLinkProxy(new URL(client.baseUrl));
      try {
        const ticket = await client.previewTicket();
        const slow = await BrowserPreview.connect(client, { ticket, port: new URL(proxy.url).port });
        const leg = proxy.capture(1);
        const observer = await fixture.connectObserver('fast');
        const fast = await BrowserPreview.connect(observer);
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
        let resizedMoving = await advance();
        while (resizedMoving.viewportWidth !== 640 || resizedMoving.viewportHeight !== 480) resizedMoving = await advance();
        expect(resizedMoving.jpeg.byteLength).toBeGreaterThan(32_768);
        expect(resizedMoving.seq).toBeGreaterThan(moving.seq);
        await mouse('up', 'Static');
        let marker = await advance();
        while (marker.viewportWidth !== 640 || marker.viewportHeight !== 480 || marker.jpeg.byteLength > 20_000) marker = await advance();
        expect(marker.seq).toBeGreaterThan(resizedMoving.seq);
        expect(slow.received).toBe(1);
        leg.disconnectLeg('listener');
        await client.waitForEvent(event => event.type === 'browser-preview-retired', 'controller retired split child', { timeoutMs: 5000 });
        expect(slow.closed.settled).toBe(false);
        await client.ping();
        const replacement = await BrowserPreview.connect(client);
        const retained = await replacement.next(watchId);
        expect(retained.seq).toBeGreaterThanOrEqual(marker.seq);
        expect(Buffer.compare(retained.jpeg, marker.jpeg) === 0).toBe(true);
        expect(await throwingRejectionOf(BrowserPreview.connect(client, { ticket }))).toThrow('Preview handshake rejected');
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
        const child = await BrowserPreview.connect(parent);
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
  test('auth-disabled Local still requires the current single-use preview ticket', async () => {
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
          const stale = await client.previewTicket();
          const ticket = await client.previewTicket();
          expect(await throwingRejectionOf(BrowserPreview.connect(client, { ticket: stale }))).toThrow('Preview handshake rejected');
          const child = await BrowserPreview.connect(client, { ticket });
          expect(await throwingRejectionOf(BrowserPreview.connect(client, { ticket }))).toThrow('Preview handshake rejected');
          await client.ping();
          expect(child.closed.settled).toBe(false);
          child.close();
        } finally {
          await client.close();
        }
        const requester = await GarconTestClient.connect(server.baseUrl);
        try {
          const replies = await Promise.all(Array.from({ length: 9 }, () => requester.requestPreviewTicket()));
          expect(replies.slice(0, 8).every(reply => reply.type === 'browser-preview-ticket')).toBe(true);
          const refused = replies[8]!;
          if (refused.type !== 'browser-preview-ticket-refused') throw new Error('Expected ticket rate limit');
          expect(refused.retryAfterMs).toBeGreaterThanOrEqual(1);
          expect(refused.retryAfterMs).toBeLessThanOrEqual(1000);
        } finally {
          await requester.close();
        }
      } finally {
        await server.stop();
      }
    } finally {
      await rm(root, { recursive: true, force: true });
    }
  });
}

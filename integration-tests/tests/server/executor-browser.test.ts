import { expect, test } from 'bun:test';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  BrowserCloseResponse,
  BrowserList,
  BrowserTab,
  BrowserTabResponse,
} from '../../../contract/browser.js';
import { browserEnvironment, browserEvent, browserExecutablePath } from '../../support/browser-fixture.js';
import { runCli, withCliFixture } from '../../support/cli-fixture.js';
import { executionBackend } from '../../support/execution-backend.js';
import type { GarconTestClient } from '../../support/garcon-client.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

interface AutomationResponse {
  readonly runtimeId: string;
  readonly tab: BrowserTab;
  readonly result: { readonly kind: 'snapshot'; readonly text: string } | { readonly kind: 'done' };
}

const FIXTURE = `<!doctype html><html><head><title>Browser fixture</title></head><body>
<h1>Browser fixture</h1>
<button onclick="document.title='Clicked'">Change title</button>
<input aria-label="Name">
</body></html>`;

function serveFixture() {
  return Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    fetch: () => new Response(FIXTURE, { headers: { 'content-type': 'text/html' } }),
  });
}

const backend = executionBackend();

const list = (client: GarconTestClient, executorId: string) =>
  client.get<BrowserList>(`/api/v1/browser/tabs?executorId=${encodeURIComponent(executorId)}`);

test.skipIf(!browserExecutablePath)(`executor browser tabs stream, arbitrate control and follow the site policy (${backend})`, async () => {
  const server = serveFixture();
  const origin = `http://127.0.0.1:${server.port}`;
  try {
    await withIntegrationFixture(`browser-${backend}`, async fixture => {
      let client = fixture.client;
      const executorId = client.executorId;
      const inventory = await list(client, executorId);
      expect(inventory).toMatchObject({ available: true, unavailableReason: null, maxTabs: 8, tabs: [] });

      const opened = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', { executorId, url: `${origin}/` });
      const tabId = opened.tab.tabId;
      expect(opened.runtimeId).toBe(inventory.runtimeId);
      expect(opened.tab).toMatchObject({ holder: 'user', openedBy: 'user' });
      await client.waitForEvent(browserEvent('browser-tab-updated', message =>
        message.executorId === executorId && message.tab.tabId === tabId && message.tab.title === 'Browser fixture'), 'tab title');

      client.sendBrowser({ type: 'browser-watch', executorId, runtimeId: inventory.runtimeId, tabId });
      const frame = await client.waitForEvent(browserEvent('browser-frame', message =>
        message.executorId === executorId && message.tabId === tabId), 'first frame');
      expect(Buffer.from(frame.dataBase64, 'base64').subarray(0, 2)).toEqual(Buffer.from([0xff, 0xd8]));
      client.sendBrowser({ type: 'browser-frame-ack', executorId, tabId, seq: frame.seq });

      const automate = (body: Record<string, unknown>) =>
        client.post<AutomationResponse>('/api/v1/browser/tabs/automate', { executorId, tabId, ...body });
      expect(await rejectionOf(automate({ action: 'snapshot' }))).toMatchObject({
        status: 409, body: { errorCode: 'BROWSER_USER_IN_CONTROL' },
      });
      await client.post<BrowserTabResponse>('/api/v1/browser/tabs/control', { executorId, tabId, action: 'release' });
      const snapshot = await automate({ action: 'snapshot' });
      if (snapshot.result.kind !== 'snapshot') throw new Error('expected a snapshot');
      const ref = snapshot.result.text.split('\n').find(line => line.includes('button "Change title"'))?.match(/\[ref=(e\d+)\]/)?.[1];
      expect(ref).toBeString();
      await automate({ action: 'click', ref, button: 'left', clickCount: 1 });
      await client.waitForEvent(browserEvent('browser-tab-updated', message =>
        message.tab.tabId === tabId && message.tab.title === 'Clicked' && message.tab.holder === 'agent'), 'agent click');

      client.sendBrowser({
        type: 'browser-input', executorId, runtimeId: inventory.runtimeId, tabId,
        event: { kind: 'mouse', action: 'move', x: 5, y: 5, button: 'none', buttons: 0, clickCount: 0, modifiers: 0 },
      });
      await client.waitForEvent(browserEvent('browser-error', message =>
        message.tabId === tabId && message.code === 'BROWSER_AGENT_IN_CONTROL'), 'refused input');
      await client.post<BrowserTabResponse>('/api/v1/browser/tabs/control', { executorId, tabId, action: 'take' });
      await client.post<BrowserTabResponse>('/api/v1/browser/tabs/control', { executorId, tabId, action: 'release' });

      await client.put('/api/v1/browser/policy', {
        policy: {
          defaults: { access: 'allow', downloads: 'allow', uploads: 'deny' },
          sites: [{ pattern: '127.0.0.1', access: 'deny', downloads: null, uploads: null }],
        },
      });
      expect(await rejectionOf(automate({ action: 'snapshot' }))).toMatchObject({
        status: 403, body: { errorCode: 'BROWSER_SITE_DENIED' },
      });
      expect(await rejectionOf(client.put('/api/v1/browser/policy', { policy: { defaults: { access: 'allow', downloads: 'allow', uploads: 'deny' }, sites: [{ pattern: 'bad/path', access: 'deny', downloads: null, uploads: null }] } })))
        .toMatchObject({ status: 400, body: { errorCode: 'VALIDATION_FAILED' } });
      await client.put('/api/v1/browser/policy', {
        policy: { defaults: { access: 'allow', downloads: 'allow', uploads: 'deny' }, sites: [] },
      });
      expect((await automate({ action: 'snapshot' })).result.kind).toBe('snapshot');

      if (backend !== 'local') {
        await fixture.crashAndRestartGarcon({ preserveExecutorWorker: true });
        client = fixture.client;
        const after = await list(client, executorId);
        expect(after.runtimeId).toBe(inventory.runtimeId);
        expect(after.tabs.map(tab => tab.tabId)).toEqual([tabId]);
      }

      const closed = await client.delete<BrowserCloseResponse>('/api/v1/browser/tabs', { executorId, tabId });
      expect(closed).toMatchObject({ tabId, closed: true });
      expect((await list(client, executorId)).tabs).toEqual([]);
      expect(await client.delete<BrowserCloseResponse>('/api/v1/browser/tabs', { executorId, tabId }))
        .toMatchObject({ closed: false });
    }, { executionBackend: backend, serverEnvironment: browserEnvironment() });
  } finally {
    server.stop(true);
  }
}, 90_000);

test.skipIf(!browserExecutablePath)(`agents drive browser tabs with garcon-cli (${backend})`, async () => {
  const server = serveFixture();
  const origin = `http://127.0.0.1:${server.port}`;
  try {
    await withCliFixture(`browser-cli-${backend}`, async fixture => {
      const executorId = fixture.client.executorId;
      const cli = async (args: string[]) => {
        const result = await runCli(fixture, ['browser', ...args]);
        expect(result, result.stderr).toMatchObject({ exitCode: 0 });
        return result.stdout;
      };
      const opened = JSON.parse(await cli(['open', `${origin}/`, '--json'])) as BrowserTabResponse;
      expect(opened.tab).toMatchObject({ holder: 'agent', openedBy: 'agent', title: 'Browser fixture' });
      const tabId = opened.tab.tabId;
      expect((await list(fixture.client, executorId)).tabs.map(tab => tab.tabId)).toEqual([tabId]);

      const snapshot = await cli(['snapshot', tabId]);
      const ref = snapshot.split('\n').find(line => line.includes('button "Change title"'))?.match(/\[ref=(e\d+)\]/)?.[1];
      expect(ref, snapshot).toBeString();
      await cli(['click', tabId, ref!]);
      expect(await cli(['evaluate', tabId, 'document.title'])).toContain('"Clicked"');

      const screenshot = join(fixture.executionDirs.project, 'browser-screenshot.png');
      await cli(['screenshot', tabId, '--output', screenshot]);
      expect((await readFile(screenshot)).subarray(1, 4).toString()).toBe('PNG');

      await fixture.client.post('/api/v1/browser/tabs/control', { executorId, tabId, action: 'take' });
      const refused = await runCli(fixture, ['browser', 'snapshot', tabId]);
      expect(refused.exitCode).toBe(3);
      expect(refused.stderr).toContain('BROWSER_USER_IN_CONTROL');
      await fixture.client.post('/api/v1/browser/tabs/control', { executorId, tabId, action: 'release' });

      for (const parent of [join(fixture.executionDirs.project, 'missing'), screenshot]) {
        for (const flags of [[], ['--force']]) {
          const invalid = await runCli(fixture, ['browser', 'screenshot', tabId, '--output', join(parent, 'page.png'), ...flags]);
          expect(invalid.exitCode).not.toBe(0);
          expect((await list(fixture.client, executorId)).tabs[0]).toMatchObject({ tabId, holder: 'none' });
        }
      }

      await cli(['close', tabId]);
      expect((await list(fixture.client, executorId)).tabs).toEqual([]);
    }, { executionBackend: backend, serverEnvironment: browserEnvironment() });
  } finally {
    server.stop(true);
  }
}, 90_000);

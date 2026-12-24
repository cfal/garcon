import { expect, test } from 'bun:test';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import type {
  BrowserAgentList,
  BrowserAgentTabResponse,
  BrowserCloseResponse,
  BrowserInputEvent,
  BrowserList,
  BrowserTab,
  BrowserTabResponse,
} from '../../../contract/browser.js';
import { BrowserPreview } from '../../support/browser-preview.js';
import { browserEnvironment, browserEvent, browserExecutablePath } from '../../support/browser-fixture.js';
import {
  SELECT_CLOSED_ALPHA, SELECT_COMMITTED_BETA, SELECT_COMMITTED_COLOR, SELECT_CONTROL, decodeJpeg, nearColor, openBetaCenter,
  pixelAt, selectRegions, serveSelectFixture, type PixelImage,
} from '../../support/browser-select.js';
import { cliConfigDir, runCli, withCliFixture } from '../../support/cli-fixture.js';
import { invokeCliProbe } from '../../support/ipc-cli-probe.js';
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
<input aria-label="Name" oninput="this.value='changed';document.title='Inputs '+(++window.inputs)" onkeydown="if(event.key==='Enter')document.title='Submitted'">
<script>window.inputs=0; if(location.pathname==='/dialogs') {prompt('Synthetic prompt','First');prompt('Synthetic prompt','Second')}</script>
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

      const child = await BrowserPreview.connect(client);
      const watchId = crypto.randomUUID();
      client.sendBrowser({ type: 'browser-watch', executorId, runtimeId: inventory.runtimeId, tabId, watchId });
      const frame = await child.next(watchId);
      expect(frame.tabId).toBe(tabId);
      expect(frame.runtimeId).toBe(inventory.runtimeId);
      expect(Buffer.from(frame.jpeg).subarray(0, 2)).toEqual(Buffer.from([0xff, 0xd8]));
      child.ack(frame);
      client.sendBrowser({ type: 'browser-unwatch', executorId, tabId, watchId });
      child.close();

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

      await client.post('/api/v1/browser/tabs/control', { executorId, tabId, action: 'take' });
      expect(await rejectionOf(client.post('/api/v1/browser/tabs/navigate', {
        executorId, tabId, navigation: { kind: 'url', url: 'http://127.0.0.1:1/' },
      }))).toMatchObject({ status: 422, body: { errorCode: 'BROWSER_ACTION_FAILED' } });
      expect((await list(client, executorId)).tabs.map(tab => tab.tabId)).toEqual([tabId]);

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

test.skipIf(!browserExecutablePath)(`user input opens, selects from and dismisses a native select picker (${backend})`, async () => {
  const server = serveSelectFixture();
  try {
    await withIntegrationFixture(`browser-select-${backend}`, async fixture => {
      const { client } = fixture;
      const executorId = client.executorId;
      const afterOpen = client.markEvents();
      const { runtimeId, tab } = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', {
        executorId, url: `http://127.0.0.1:${server.port}/`, viewport: { width: 800, height: 600, deviceScaleFactor: 2 },
      });
      const tabId = tab.tabId;
      const titled = (description: string, afterIndex: number, matches: (title: string) => boolean) =>
        client.waitForEvent(browserEvent('browser-tab-updated', event =>
          event.executorId === executorId && event.runtimeId === runtimeId && event.tab.tabId === tabId && matches(event.tab.title)),
        description, { afterIndex });
      await titled('closed select', afterOpen, title => title === SELECT_CLOSED_ALPHA);

      const preview = await BrowserPreview.connect(client);
      const watchId = crypto.randomUUID();
      client.sendBrowser({ type: 'browser-watch', executorId, runtimeId, tabId, watchId });
      const initial = await preview.next(watchId);
      preview.ack(initial);
      expect(selectRegions(await decodeJpeg(initial.jpeg)).beta).toBeNull();
      const painted = async (matches: (image: PixelImage) => boolean) => {
        for (;;) {
          const frame = await preview.next(watchId);
          preview.ack(frame);
          if (matches(await decodeJpeg(frame.jpeg))) return frame;
        }
      };
      const committed = (image: PixelImage) => nearColor(pixelAt(image, 4, 4), SELECT_COMMITTED_COLOR, 40);

      const send = (event: BrowserInputEvent) => client.sendBrowser({ type: 'browser-input', executorId, runtimeId, tabId, event });
      const click = (x: number, y: number) => {
        send({ kind: 'mouse', action: 'move', x, y, button: 'none', buttons: 0, clickCount: 0, modifiers: 0 });
        send({ kind: 'mouse', action: 'down', x, y, button: 'left', buttons: 1, clickCount: 1, modifiers: 0 });
        send({ kind: 'mouse', action: 'up', x, y, button: 'left', buttons: 0, clickCount: 1, modifiers: 0 });
      };
      const press = (key: string, code: string) => {
        send({ kind: 'key', action: 'down', key, code, modifiers: 0, repeat: false });
        send({ kind: 'key', action: 'up', key, code, modifiers: 0, repeat: false });
      };
      const opened = async (afterIndex: number) => {
        const event = await titled('visible Beta option', afterIndex, title => openBetaCenter(title) !== null);
        return openBetaCenter(event.tab.title)!;
      };

      let afterIndex = client.markEvents();
      click(SELECT_CONTROL.left + SELECT_CONTROL.width / 2, SELECT_CONTROL.top + SELECT_CONTROL.height / 2);
      const beta = await opened(afterIndex);
      expect(beta.y).toBeGreaterThan(SELECT_CONTROL.top + SELECT_CONTROL.height);
      expect((await painted(image => selectRegions(image).beta !== null)).seq).toBeGreaterThan(initial.seq);

      afterIndex = client.markEvents();
      click(beta.x, beta.y);
      await titled('committed Beta', afterIndex, title => title === SELECT_COMMITTED_BETA);
      const closed = await painted(image => committed(image) && selectRegions(image).beta === null);

      afterIndex = client.markEvents();
      press(' ', 'Space');
      await opened(afterIndex);
      const reopened = await painted(image => committed(image) && selectRegions(image).beta !== null);
      expect(reopened.seq).toBeGreaterThan(closed.seq);
      afterIndex = client.markEvents();
      press('Escape', 'Escape');
      await titled('dismissed picker', afterIndex, title => title === SELECT_COMMITTED_BETA);

      client.sendBrowser({ type: 'browser-unwatch', executorId, tabId, watchId });
      preview.close();
      expect(await client.delete<BrowserCloseResponse>('/api/v1/browser/tabs', { executorId, tabId }))
        .toMatchObject({ tabId, closed: true });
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
      const opened = JSON.parse(await cli(['open', `${origin}/`, '--json'])) as BrowserAgentTabResponse;
      expect(opened.tab).toEqual({ tabId: expect.any(String), holder: 'agent', dialogId: null });
      const tabId = opened.tab.tabId;
      expect((await list(fixture.client, executorId)).tabs.map(tab => tab.tabId)).toEqual([tabId]);

      const snapshot = await cli(['snapshot', tabId]);
      const ref = snapshot.split('\n').find(line => line.includes('button "Change title"'))?.match(/\[ref=(e\d+)\]/)?.[1];
      expect(ref, snapshot).toBeString();
      await cli(['click', tabId, ref!]);
      expect(await cli(['evaluate', tabId, 'document.title'])).toContain('"Clicked"');

      const name = snapshot.split('\n').find(line => line.includes('textbox "Name"'))?.match(/\[ref=(e\d+)\]/)?.[1];
      expect(name, snapshot).toBeString();
      const partial = await runCli(fixture, ['browser', 'type', tabId, name!, 'test', '--submit']);
      expect(partial.exitCode).not.toBe(0);
      expect(partial.stderr).toContain('BROWSER_ACTION_PARTIAL');
      expect(partial.stderr).toContain('Inspect the tab');
      expect(await cli(['evaluate', tabId, 'document.title'])).toContain('Inputs 1');

      const screenshot = join(fixture.executionDirs.project, 'browser-screenshot.png');
      await cli(['screenshot', tabId, '--output', screenshot]);
      expect((await readFile(screenshot)).subarray(1, 4).toString()).toBe('PNG');

      const projected = async (holder: 'user' | 'agent' | 'none', dialogId: string | null) => {
        const result = JSON.parse(await cli(['tabs', '--json'])) as BrowserAgentList;
        expect(result.tabs).toEqual([{ tabId, holder, dialogId }]);
        const roles = backend === 'local' ? ['controller'] as const : ['controller', 'executor'] as const;
        for (const role of roles) {
          const raw = await invokeCliProbe<{ status: number; body: BrowserAgentList }>(
            cliConfigDir(fixture, role), role, 'browser-list', { executorId },
          );
          expect(raw).toEqual({ status: 200, body: result });
        }
      };
      const jsonTab = async (args: string[]) => (JSON.parse(await cli([...args, '--json'])) as BrowserAgentTabResponse).tab;
      const agentTab = { tabId, holder: 'agent', dialogId: null } as const;
      expect(await jsonTab(['snapshot', tabId])).toEqual(agentTab);
      expect(await jsonTab(['navigate', tabId, `${origin}/next`])).toEqual(agentTab);
      const policy = (access: 'allow' | 'deny') => fixture.client.put('/api/v1/browser/policy', {
        policy: { defaults: { access, downloads: 'deny', uploads: 'deny' }, sites: [] },
      });
      await policy('deny');
      await projected('agent', null);
      expect(await jsonTab(['release', tabId])).toEqual({ tabId, holder: 'none', dialogId: null });
      await projected('none', null);
      await policy('allow');
      await fixture.client.post('/api/v1/browser/tabs/control', { executorId, tabId, action: 'take' });
      await projected('user', null);
      expect((await list(fixture.client, executorId)).tabs[0]?.url).toContain('/next');
      const refused = await runCli(fixture, ['browser', 'snapshot', tabId]);
      expect(refused.exitCode).toBe(3);
      expect(refused.stderr).toContain('BROWSER_USER_IN_CONTROL');
      expect(refused.stderr).not.toContain('Inspect the tab');
      await fixture.client.post('/api/v1/browser/tabs/control', { executorId, tabId, action: 'release' });

      for (const parent of [join(fixture.executionDirs.project, 'missing'), screenshot]) {
        for (const flags of [[], ['--force']]) {
          const invalid = await runCli(fixture, ['browser', 'screenshot', tabId, '--output', join(parent, 'page.png'), ...flags]);
          expect(invalid.exitCode).not.toBe(0);
          expect((await list(fixture.client, executorId)).tabs[0]).toMatchObject({ tabId, holder: 'none' });
        }
      }

      const dialog = async (previous?: string) => {
        const update = await fixture.client.waitForEvent(browserEvent('browser-tab-updated', event =>
          event.tab.tabId === tabId && !!event.tab.dialog && event.tab.dialog.dialogId !== previous), 'prompt');
        const inventory = JSON.parse(await cli(['tabs', '--json'])) as BrowserAgentList;
        const id = inventory.tabs[0]?.dialogId;
        if (!id) throw new Error('Missing CLI dialog identity');
        expect(update.tab.dialog?.dialogId).toBe(id);
        expect(inventory.tabs).toEqual([{ ...agentTab, dialogId: id }]);
        return id;
      };
      await cli(['navigate', tabId, `${origin}/dialogs`]);
      const first = await dialog();
      const answer = (id: string) => ['dialog', tabId, 'dismiss', '--dialog-id', id];
      expect(Object.keys(await jsonTab(answer(first))).sort()).toEqual(['dialogId', 'holder', 'tabId']);
      const second = await dialog(first);
      const stale = await runCli(fixture, ['browser', ...answer(first)]);
      expect(stale.exitCode).not.toBe(0);
      expect(stale.stderr).toContain('BROWSER_ACTION_FAILED');
      expect(stale.stderr).not.toContain('Inspect the tab');
      await projected('agent', second);
      expect((await list(fixture.client, executorId)).tabs[0]?.dialog?.defaultPrompt).toBe('Second');
      await jsonTab(answer(second));
      await projected('agent', null);
      await cli(['close', tabId]);
      expect((await list(fixture.client, executorId)).tabs).toEqual([]);
    }, { executionBackend: backend, serverEnvironment: browserEnvironment() });
  } finally {
    server.stop(true);
  }
}, 90_000);

test.skipIf(!browserExecutablePath)(`CLI opens consecutive pages and protects inherited blank dialogs (${backend})`, async () => {
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    fetch(request) {
      const path = new URL(request.url).pathname;
      return new Response(`<!doctype html><title>Loaded ${path}</title><body>Loaded ${path}</body>`, {
        headers: { 'Content-Type': 'text/html', 'Cache-Control': 'no-store' },
      });
    },
  });
  const origin = `http://127.0.0.1:${server.port}`;
  try {
    await withCliFixture(`browser-policy-${backend}`, async fixture => {
      const { client } = fixture;
      const executorId = client.executorId;
      const cli = async (...args: string[]) => {
        const reply = await runCli(fixture, ['browser', ...args]);
        expect(reply.exitCode, reply.stderr).toBe(0);
        return reply.stdout;
      };
      const open = async (path: string) => {
        const response: BrowserAgentTabResponse = JSON.parse(await cli('open', `${origin}/${path}`, '--json'));
        const { tabId } = response.tab;
        await cli('wait', tabId, '--text', `Loaded /${path}`);
        expect(await cli('evaluate', tabId, 'document.title')).toContain(`Loaded /${path}`);
        return tabId;
      };
      const first = await open('first');
      const second = await open('second');
      expect(first).not.toBe(second);
      for (const id of [first, second]) {
        await cli('navigate', id, `${origin}/private-page?synthetic-query=hidden-value`);
        await cli('wait', id, '--text', 'Loaded /private-page');
        expect(await cli('evaluate', id, 'document.title')).toContain('Loaded /private-page');
      }
      await cli('close', second);
      const access = (mode: 'allow' | 'deny') => client.put('/api/v1/browser/policy', {
        policy: { defaults: { access: 'allow', downloads: 'deny', uploads: 'deny' },
          sites: [{ pattern: '127.0.0.1', access: mode, downloads: null, uploads: null }] },
      });
      const denied = async (...args: string[]) => {
        const reply = await runCli(fixture, ['browser', ...args]);
        expect(reply.exitCode).not.toBe(0);
        expect(reply.stderr).toContain('BROWSER_SITE_DENIED');
        expect(reply.stderr + reply.stdout).not.toMatch(/https?:|127\.0\.0\.1|private-page|synthetic-query|hidden-value/);
      };
      await access('deny');
      await denied('snapshot', first);
      await access('allow');
      const cursor = client.markEvents();
      await cli('evaluate', first, "window.popup=window.open('about:blank');true");
      const popup = await client.waitForEvent(browserEvent('browser-tab-updated', event =>
        event.tab.tabId !== first && event.tab.url === 'about:blank'), 'blank popup', { afterIndex: cursor });
      const tabId = popup.tab.tabId;
      await cli('evaluate', first, `window.popup.setTimeout('confirm("Synthetic dialog")', 0);true`);
      const prompt = await client.waitForEvent(browserEvent('browser-tab-updated', event =>
        event.tab.tabId === tabId && !!event.tab.dialog), 'inherited prompt', { afterIndex: cursor });
      const dialogId = prompt.tab.dialog!.dialogId;
      const discover = async (expected: string | null) => {
        const inventory: BrowserAgentList = JSON.parse(await cli('tabs', '--json'));
        expect(inventory.tabs.find(tab => tab.tabId === tabId)?.dialogId).toBe(expected);
        const roles = backend === 'local' ? ['controller'] as const : ['controller', 'executor'] as const;
        for (const role of roles) {
          const raw = await invokeCliProbe<{ status: number; body: BrowserAgentList }>(
            cliConfigDir(fixture, role), role, 'browser-list', { executorId },
          );
          expect(raw).toEqual({ status: 200, body: inventory });
        }
      };
      await discover(dialogId);
      await access('deny');
      await discover(null);
      await denied('dialog', tabId, 'accept', '--dialog-id', dialogId);
      await access('allow');
      await client.post('/api/v1/browser/tabs/control', { executorId, tabId, action: 'take' });
      await discover(null);
      await client.post('/api/v1/browser/tabs/control', { executorId, tabId, action: 'release' });
      await discover(dialogId);
      await cli('dialog', tabId, 'accept', '--dialog-id', dialogId);
      await discover(null);
      await access('deny');
      await denied('evaluate', tabId, 'document.title');
    }, { executionBackend: backend, serverEnvironment: browserEnvironment() });
  } finally {
    server.stop(true);
  }
}, 120_000);

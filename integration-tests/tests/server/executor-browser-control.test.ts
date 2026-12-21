import { expect, test } from 'bun:test';
import type { BrowserList, BrowserTabResponse } from '../../../contract/browser.js';
import { browserEnvironment, browserEvent, browserExecutablePath } from '../../support/browser-fixture.js';
import { Deferred, withTimeout } from '../../support/deferred.js';
import { executionBackend } from '../../support/execution-backend.js';
import { withIntegrationFixture } from '../../support/integration-fixture.js';
import { rejectionOf } from '../../support/promise-assertions.js';

const backend = executionBackend();
const control = '/api/v1/browser/tabs/control';
const automate = '/api/v1/browser/tabs/automate';

test.skipIf(!browserExecutablePath)(`disconnecting HTTP Take while agent work is held leaves the agent in control (${backend})`, async () => {
  const dismissed = new Deferred<void>();
  const release = new Deferred<void>();
  const server = Bun.serve({
    hostname: '127.0.0.1',
    port: 0,
    async fetch(request) {
      if (new URL(request.url).pathname === '/hold') {
        dismissed.resolve();
        await release.promise;
        return new Response('done');
      }
      return new Response(`<!doctype html><select aria-label="Fruit"><option>Apple</option><option>Cherry</option></select>
        <script>document.querySelector('select').onchange = () => {
          confirm('Waiting for Take');
          const request = new XMLHttpRequest();
          request.open('GET', '/hold', false);
          request.send();
        };
        document.title = 'Ready';</script>`, { headers: { 'content-type': 'text/html' } });
    },
  });
  try {
    await withIntegrationFixture(`browser-control-${backend}`, async ({ client }) => {
      const executorId = client.executorId;
      const opened = await client.post<BrowserTabResponse>('/api/v1/browser/tabs', { executorId, url: server.url.href });
      const target = { executorId, runtimeId: opened.runtimeId, tabId: opened.tab.tabId };
      if (opened.tab.title !== 'Ready') {
        await client.waitForEvent(browserEvent('browser-tab-updated', message =>
          message.executorId === target.executorId && message.runtimeId === target.runtimeId &&
          message.tab.tabId === target.tabId && message.tab.title === 'Ready'), 'fruit selector ready');
      }
      await client.post(control, { ...target, action: 'release' });
      const snapshot = () => client.post<{ result: { text: string } }>(automate, { ...target, action: 'snapshot' });
      const ref = (await snapshot()).result.text.split('\n').find(line => line.includes('"Fruit"'))?.match(/\[ref=(e\d+)\]/)?.[1];
      expect(ref).toBeString();
      const select = client.fetch(automate, {
        method: 'POST', headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ ...target, action: 'select', ref, values: ['Cherry'] }),
      });
      const connection = new AbortController();
      try {
        await client.waitForEvent(browserEvent('browser-tab-updated', message =>
          message.tab.tabId === target.tabId && message.tab.dialog?.message === 'Waiting for Take'), 'agent dialog');
        const take = client.fetch(control, {
          method: 'POST', headers: { 'content-type': 'application/json' }, signal: connection.signal,
          body: JSON.stringify({ ...target, action: 'take' }),
        });
        await withTimeout(dismissed.promise, 3000, () => 'Take did not dismiss the agent dialog');
        connection.abort();
        expect(await rejectionOf(take)).toMatchObject({ name: 'AbortError' });
        const inventory = () => client.get<BrowserList>(`/api/v1/browser/tabs?executorId=${encodeURIComponent(executorId)}`);
        expect((await inventory()).tabs[0].holder).toBe('agent');
        release.resolve();
        const result = await select;
        expect([200, 422]).toContain(result.status);
        expect((await inventory()).tabs[0].holder).toBe('agent');
        await snapshot();
      } finally {
        connection.abort();
        release.resolve();
      }
    }, { executionBackend: backend, serverEnvironment: browserEnvironment() });
  } finally {
    await server.stop(true);
  }
}, 60000);

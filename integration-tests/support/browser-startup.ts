import { expect } from 'bun:test';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import type { BrowserList, BrowserTabResponse } from '../../contract/browser.js';
import { browserEnvironment, browserEvent, browserExecutablePath } from './browser-fixture.js';
import { type BulkBackend, observePending, withBulkFixture } from './executor-bulk-fixture.js';
import type { RequestTimeoutOptions } from './garcon-client.js';
import { rejectionOf } from './promise-assertions.js';

export const startupCases = ['Browser.getVersion', 'Target.createTarget', 'Page.enable', 'navigation', 'timeout', 'page-load', 'reuse'] as const;
type Scenario = typeof startupCases[number];

export async function waitForMarker(path: string, timeoutMs: number) {
  const end = performance.now() + timeoutMs;
  while (!await Bun.file(path).exists()) {
    if (performance.now() >= end) throw new Error('Missing Chromium startup marker ' + path.split('/').at(-1));
    await Bun.sleep(10);
  }
}

export async function startupLauncher(directory: string, hold: string[], targetOpen = 1) {
  const launcher = join(directory, 'chromium');
  await writeFile(join(directory, 'config'), JSON.stringify({ binary: resolve(browserExecutablePath!), hold, targetOpen }));
  await writeFile(launcher, '#!/usr/bin/env python3\n' + await readFile(join(import.meta.dir, 'browser-startup.py'), 'utf8'), { mode: 0o700 });
  return launcher;
}

export async function exerciseStartup(backend: BulkBackend, scenario: Scenario) {
  const directory = await mkdtemp(join(tmpdir(), 'browser-start-'));
  const path = (name: string) => join(directory, name);
  const timeout = scenario === 'timeout';
  const pageLoad = scenario === 'page-load';
  const hold = timeout ? ['Browser.getVersion', 'Target.createTarget']
    : pageLoad ? ['Target.createTarget']
    : scenario === 'navigation' || scenario === 'reuse' ? [] : [scenario];
  const navigation = Promise.withResolvers<void>();
  const arrived = Promise.withResolvers<void>();
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0,
    async fetch() {
      arrived.resolve();
      await navigation.promise;
      return new Response('<title>Startup</title>', { headers: { 'content-type': 'text/html' } });
    },
  });
  if (scenario !== 'navigation') navigation.resolve();
  try {
    const launcher = await startupLauncher(directory, hold);
    await withBulkFixture('startup-' + scenario, backend, async (fixture, proxy, primary, bulk) => {
      const { client } = fixture;
      const executorId = client.executorId;
      const tabs = '/api/v1/browser/tabs';
      const url = 'http://127.0.0.1:' + server.port + '/';
      const list = () => client.get<BrowserList>(tabs + '?executorId=' + encodeURIComponent(executorId));
      const start = performance.now();
      const record = (phase: string) => console.info('browser-startup', backend, scenario, phase, performance.now() - start);
      const beginOpen = (options?: RequestTimeoutOptions) => {
        const cursor = client.markEvents();
        const event = client.waitForEvent(browserEvent('browser-tab-updated', m => m.executorId === executorId),
          'first tab update', { afterIndex: cursor, timeoutMs: pageLoad ? 45_000 : 25_000 }).then(message => {
            record('first-update');
            return message.tab.tabId;
          });
        void event.catch(() => undefined);
        const open = observePending(client.post<BrowserTabResponse>(tabs, { executorId, url }, options).finally(() => record('open-settled')));
        return { open, event, cursor };
      };
      const initial = beginOpen(timeout ? { requestTimeoutMs: 20_000 } : undefined);
      const { open } = initial;
      try {
        for (const method of hold) {
          await waitForMarker(path(method + '.held'), pageLoad ? 45_000 : 19_000);
          record(method + '-held');
          expect(open.settled).toBe(false);
          if (pageLoad) {
            await Bun.sleep(Math.max(0, 22_000 - (performance.now() - start)));
            if (open.settled) await open.result;
            expect(performance.now() - start).toBeGreaterThan(20_000);
            expect(open.settled).toBe(false);
          } else {
            await Bun.sleep(timeout ? 11_000 : 200);
            if (timeout && method === 'Target.createTarget') expect(open.settled).toBe(true);
          }
          await writeFile(path(method + '.release'), '');
          await waitForMarker(path(method + '.elapsed'), 3000);
          const elapsed = Number(await readFile(path(method + '.elapsed'), 'utf8'));
          if (!pageLoad) expect(elapsed).toBeGreaterThanOrEqual(timeout ? 10_900 : 150);
          record(method + '-released-' + elapsed);
        }
        if (scenario === 'navigation') {
          await Promise.race([arrived.promise, open.result.then(() => { throw new Error('Open completed before navigation'); })]);
          record('navigation-held');
          expect(open.settled).toBe(false);
          navigation.resolve();
        }
        if (timeout) {
          expect(await rejectionOf(open.result)).toMatchObject({ message: 'POST /api/v1/browser/tabs did not respond within 20000 ms' });
          expect(primary.connected).toBe(true);
          const deadline = performance.now() + 5000;
          while (!await Bun.file(path('destroyed')).exists() && performance.now() < deadline) {
            if ((await list()).tabs.length) break;
            await Bun.sleep(50);
          }
          const late = await list();
          record('late-tabs-' + late.tabs.length);
          for (const tab of late.tabs) {
            await client.waitForEvent(browserEvent('browser-tab-updated', message =>
              message.executorId === executorId && message.tab.tabId === tab.tabId && message.tab.title === 'Startup'),
            'late navigation', { afterIndex: initial.cursor, timeoutMs: 5000 });
            record('late-navigation');
            await client.delete(tabs, { executorId, tabId: tab.tabId });
          }
          await waitForMarker(path('destroyed'), 5000);
          expect((await list()).tabs).toHaveLength(0);
          expect(primary.connected).toBe(true);
          record('recovery-open');
        }
        const pass = timeout ? beginOpen() : initial;
        const opened = await pass.open.result;
        if (pageLoad) expect(performance.now() - start).toBeLessThan(45_000);
        expect(await pass.event).toBe(opened.tab.tabId);
        if (pageLoad) {
          const posts = client.exchanges().filter(entry => entry.method === 'POST' && entry.path === tabs);
          expect(posts.map(entry => entry.status)).toEqual([201]);
          await client.waitForEvent(browserEvent('browser-tab-updated', message =>
            message.executorId === executorId && message.tab.tabId === opened.tab.tabId
              && message.tab.url === url && message.tab.title === 'Startup'),
          'delayed tab navigation', { afterIndex: pass.cursor, timeoutMs: 5000 });
          expect((await list()).tabs.map(tab => tab.tabId)).toEqual([opened.tab.tabId]);
        }
        if (scenario === 'reuse') {
          const reused = await client.post<BrowserTabResponse>(tabs, { executorId, url });
          expect(reused.runtimeId).toBe(opened.runtimeId);
          await client.delete(tabs, { executorId, tabId: reused.tab.tabId });
        }
        const target = { executorId, tabId: opened.tab.tabId };
        await client.post(tabs + '/control', { ...target, action: 'release' });
        const reconnect = proxy.holdConnections();
        bulk.disconnect();
        await reconnect;
        const pending = rejectionOf(client.post(tabs + '/automate', { ...target, action: 'snapshot' }));
        await Bun.sleep(150);
        await client.put('/api/v1/browser/policy', {
          policy: { defaults: { access: 'deny', downloads: 'deny', uploads: 'deny' }, sites: [] },
        });
        proxy.releaseConnections();
        expect(await pending).toMatchObject({ status: 403, body: { errorCode: 'BROWSER_SITE_DENIED' } });
        expect(primary.connected).toBe(true);
        await client.delete(tabs, target);
        if (pageLoad) {
          await waitForMarker(path('destroyed'), 5000);
          expect((await list()).tabs).toHaveLength(0);
        }
      } finally {
        navigation.resolve();
        for (const method of hold) await writeFile(path(method + '.release'), '');
        for (const line of [...fixture.garcon.logs, ...fixture.executionLogs]) {
          const timing = line.match(/\[browser-(?:worker|controller)\] phase=[\w.]+ (?:start_ms=[\d.]+|outcome=\w+ elapsed_ms=[\d.]+)/);
          if (timing) console.info(backend, scenario, timing[0]);
        }
      }
    }, { serverEnvironment: { ...browserEnvironment(), GARCON_BROWSER_EXECUTABLE: launcher } });
  } finally {
    navigation.resolve();
    server.stop(true);
    await rm(directory, { recursive: true, force: true });
  }
}

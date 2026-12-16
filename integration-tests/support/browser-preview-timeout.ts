import { expect, spyOn } from 'bun:test';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { BrowserList, BrowserTabResponse } from '../../contract/browser.js';
import { browserEnvironment, browserEvent } from './browser-fixture.js';
import { BrowserPreview } from './browser-preview.js';
import { startupLauncher, waitForMarker } from './browser-startup.js';
import { withTimeout } from './deferred.js';
import { observePending } from './executor-bulk-fixture.js';
import type { GarconTestClient, RequestTimeoutOptions } from './garcon-client.js';
import { withIntegrationFixture, type IntegrationDiagnostics, type IntegrationFixture, type IntegrationFixtureOptions } from './integration-fixture.js';
import { rejectionOf } from './promise-assertions.js';
import { waitForStableState } from './wait-for-stable-state.js';

const tabs = '/api/v1/browser/tabs';
const timeoutMessage = 'POST /api/v1/browser/tabs did not respond within 20000 ms';

export async function openPreviewPair(client: GarconTestClient, origin: string, options?: RequestTimeoutOptions) {
  const executorId = client.executorId;
  const watches = [];
  for (const path of ['one', 'two']) {
    const { runtimeId, tab } = await client.post<BrowserTabResponse>(tabs, {
      executorId, url: `${origin}/${path}`,
    }, options);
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
  return { preview, watches };
}

function phaseLogs(diagnostics: IntegrationDiagnostics) {
  const controller = diagnostics.processRuns[0].serverLogs;
  const worker = diagnostics.executionBackend === 'local' ? controller : diagnostics.workerLogs;
  return {
    controller: controller.filter(line => line.includes('[browser-controller] phase=')),
    worker: worker.filter(line => line.includes('[browser-worker] phase=')),
  };
}

function checkBlockedOpen(diagnostics: IntegrationDiagnostics, open: number) {
  const { controller, worker } = phaseLogs(diagnostics);
  const count = (lines: readonly string[], pattern: string) => lines.filter(line => line.includes(pattern)).length;
  expect(count(controller, 'phase=service outcome=ok')).toBe(open);
  expect(count(controller, 'phase=open start_ms=')).toBe(open);
  expect(count(controller, 'phase=open outcome=ok')).toBe(open - 1);
  expect(count(worker, 'phase=spawn outcome=ok')).toBe(1);
  expect(count(worker, 'phase=Browser.getVersion outcome=ok')).toBe(1);
  expect(count(worker, 'phase=ensure outcome=ok')).toBe(open);
  expect(count(worker, 'phase=reuse outcome=ok')).toBe(open - 1);
  expect(count(worker, 'phase=Target.createTarget start_ms=')).toBe(open);
  expect(count(worker, 'phase=Target.createTarget outcome=')).toBe(open - 1);
  expect(count(worker, 'phase=navigate outcome=ok')).toBe(open - 1);
  return { controller, worker };
}

async function removeLateTabs(client: GarconTestClient, directory: string, open: number) {
  const executorId = client.executorId;
  const list = () => client.get<BrowserList>(tabs + '?executorId=' + executorId);
  const destroyed = join(directory, 'destroyed');
  const inventory = await waitForStableState('late tab or target destruction', async () => ({
    tabs: (await list()).tabs,
    destroyed: await Bun.file(destroyed).exists(),
  }), value => value.destroyed || value.tabs.length === open, { timeoutMs: 5000, intervalMs: 50 });
  for (const tab of inventory.tabs) {
    await client.waitForEvent(browserEvent('browser-tab-updated', event =>
      event.tab.tabId === tab.tabId && event.tab.title === 'Moving'), 'late preview navigation');
    await client.delete(tabs, { executorId, tabId: tab.tabId });
  }
  await waitForMarker(destroyed, 5000);
  expect((await list()).tabs).toHaveLength(0);
}

async function delayedOpen(fixture: IntegrationFixture, directory: string, origin: string, open: 1 | 2) {
  const { client } = fixture;
  const ticket = spyOn(client, 'previewTicket');
  const attempt = observePending(openPreviewPair(client, origin, { requestTimeoutMs: 20_000 }));
  try {
    if (open === 1) {
      await waitForMarker(join(directory, 'Browser.getVersion.held'), 19_000);
      await Bun.sleep(10_000);
      expect(attempt.settled).toBe(false);
      await writeFile(join(directory, 'Browser.getVersion.release'), '');
    }
    await waitForMarker(join(directory, 'Target.createTarget.held'), 19_000);
    expect(attempt.settled).toBe(false);
    const error = await rejectionOf(attempt.result);
    expect(error).toMatchObject({ message: timeoutMessage });
    expect(ticket).not.toHaveBeenCalled();
    const completed = client.exchanges().filter(entry => entry.method === 'POST' && entry.path === tabs);
    expect(completed).toHaveLength(open - 1);
    if (open === 2) {
      expect(completed[0]).toMatchObject({ status: 201, requestBody: { url: `${origin}/one` } });
      const { tab } = completed[0].responseBody as BrowserTabResponse;
      await client.waitForEvent(browserEvent('browser-tab-updated', event => event.tab.tabId === tab.tabId), 'first tab update');
    }
    return { error, blocked: checkBlockedOpen(fixture.diagnostics(), open) };
  } finally {
    ticket.mockRestore();
    await writeFile(join(directory, 'Browser.getVersion.release'), '');
    await writeFile(join(directory, 'Target.createTarget.release'), '');
  }
}

async function waitForBrowserExit(directory: string) {
  const pid = Number(await readFile(join(directory, 'browser.pid'), 'utf8'));
  expect(pid).toBeGreaterThan(0);
  await waitForStableState('Chromium exit', async () => {
    const stat = await readFile(`/proc/${pid}/stat`, 'utf8').catch(error => {
      if (error.code !== 'ENOENT') throw error;
      return '';
    });
    return stat === '' || stat.slice(stat.lastIndexOf(') ') + 2).startsWith('Z ');
  }, exited => exited, { timeoutMs: 5000, intervalMs: 50 });
}

type PreviewTimeout = Awaited<ReturnType<typeof delayedOpen>>;

export function capturePreviewTimeout(
  testName: string,
  run: (fixture: IntegrationFixture) => Promise<PreviewTimeout>,
  options: IntegrationFixtureOptions,
) {
  return withIntegrationFixture(testName, async fixture => {
    const result = await run(fixture);
    const artifact = await fixture.writeDiagnostics(testName, result.error);
    return { artifact, blocked: result.blocked };
  }, options);
}

export async function exercisePreviewTimeout(page: string, open: 1 | 2) {
  const directory = await mkdtemp(join(tmpdir(), 'preview-timeout-'));
  const server = Bun.serve({
    hostname: '127.0.0.1', port: 0, fetch: () => new Response(page, { headers: { 'Content-Type': 'text/html' } }),
  });
  try {
    const hold = open === 1 ? ['Browser.getVersion', 'Target.createTarget'] : ['Target.createTarget'];
    const launcher = await startupLauncher(directory, hold, open);
    let recovered = false;
    const { artifact, blocked } = await capturePreviewTimeout(`preview-timeout-${open}`, async fixture => {
      const result = await delayedOpen(fixture, directory, server.url.origin, open);
      const { client } = fixture;
      await removeLateTabs(client, directory, open);
      const { preview, watches } = await openPreviewPair(client, server.url.origin);
      preview.close();
      await withTimeout(preview.closed.promise, 5000, () => 'Recovered preview did not close');
      for (const { executorId, tabId } of watches) await client.delete(tabs, { executorId, tabId });
      await client.ping();
      recovered = true;
      return result;
    }, {
      serverEnvironment: { ...browserEnvironment(), GARCON_BROWSER_EXECUTABLE: launcher },
      afterGarconStop: async () => {
        if (recovered) await waitForBrowserExit(directory);
      },
    });
    const diagnostics = await Bun.file(artifact).json() as IntegrationDiagnostics;
    const { controller, worker } = phaseLogs(diagnostics);
    expect(controller).toEqual(expect.arrayContaining(blocked.controller));
    expect(worker).toEqual(expect.arrayContaining(blocked.worker));
    expect(controller.filter(line => line.includes('phase=open outcome='))).toHaveLength(open + 2);
    expect(controller.filter(line => line.includes('phase=open outcome=ok')).length).toBeGreaterThanOrEqual(open + 1);
    expect(worker.filter(line => line.includes('phase=Target.createTarget outcome=ok'))).toHaveLength(open + 2);
    await rm(artifact);
  } finally {
    server.stop(true);
    await rm(directory, { recursive: true, force: true });
  }
}

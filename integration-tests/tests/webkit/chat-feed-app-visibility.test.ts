import { expect, test } from 'bun:test';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { webkit, type Page } from 'playwright';
import { expect as browserExpect } from 'playwright/test';
import { createServer } from 'vite';
import type { ConversationFeedVirtualController } from '../../../web/src/lib/components/chat/transcript/conversation-feed-virtual-controller.svelte.js';

declare global {
  interface Window {
    feed: {
      controller: ConversationFeedVirtualController;
      viewport: HTMLDivElement;
      update(): Promise<void>;
      append(more: number[]): Promise<void>;
    };
  }
}

async function withFeedPage(run: (page: Page) => Promise<void>): Promise<void> {
  const cacheDir = await mkdtemp(join(tmpdir(), 'chat-feed-app-switch-vite-'));
  const server = await createServer({
    configFile: false,
    root: fileURLToPath(new URL('../../fixtures/chat-feed-app-switch', import.meta.url)),
    cacheDir,
    plugins: [svelte({ configFile: false, compilerOptions: { runes: true } })],
    resolve: {
      conditions: ['browser'],
      dedupe: ['svelte'],
      alias: {
        $lib: fileURLToPath(new URL('../../../web/src/lib', import.meta.url)),
        $shared: fileURLToPath(new URL('../../../contract', import.meta.url)),
      },
    },
    server: { host: '127.0.0.1', port: 0 },
  });
  try {
    await server.listen();
    const address = server.httpServer!.address();
    if (!address || typeof address === 'string') throw new Error('Missing feed fixture address');
    const browser = await webkit.launch({ headless: true, timeout: 20_000 });
    try {
      const page = await browser.newPage({ viewport: { width: 800, height: 1400 } });
      const errors: string[] = [];
      page.on('pageerror', error => errors.push(error.message));
      await page.addInitScript(() => {
        const supports = CSS.supports.bind(CSS);
        Object.defineProperty(CSS, 'supports', {
          configurable: true,
          value: (property: string, value: string) => property === '-webkit-touch-callout'
            ? true
            : supports(property, value),
        });
      });
      await page.goto(`http://127.0.0.1:${address.port}`);
      await page.waitForFunction(() => 'feed' in window);
      await run(page);
      expect(errors).toEqual([]);
    } finally {
      await browser.close();
    }
  } finally {
    await server.close();
    await rm(cacheDir, { recursive: true, force: true });
  }
}

async function runAppSwitch(page: Page, height: number, away: number, update: boolean) {
  await page.evaluate(async height => {
    window.feed.viewport.parentElement!.style.height = `${height}px`;
    window.feed.controller.scrollToEnd();
    await new Promise(resolve => setTimeout(resolve, 500));
    window.feed.viewport.focus();
  }, height);
  const feed = page.locator('.viewport');
  await browserExpect.poll(() => feed.evaluate(element =>
    element.scrollHeight - element.clientHeight - element.scrollTop,
  )).toBeLessThanOrEqual(1);

  return page.evaluate(async ({ height, away, update }) => {
    const { viewport: view } = window.feed;
    const shell = view.parentElement!;
    const wait = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
    const holes = (offset: number) => {
      const box = view.getBoundingClientRect();
      const top = box.top + offset - view.scrollTop;
      const bottom = top + view.clientHeight;
      const rows = [...view.querySelectorAll('.body')]
        .map(row => row.getBoundingClientRect())
        .filter(row => row.height > 0 && row.bottom > top && row.top < bottom)
        .sort((left, right) => left.top - right.top);
      let cursor = top;
      let uncovered = 0;
      for (const row of rows) {
        if (row.top > cursor + 1) uncovered += row.top - cursor;
        cursor = Math.max(cursor, row.bottom);
      }
      return Math.round(uncovered + Math.max(0, bottom - cursor));
    };
    const native = view.scrollTop;
    const focused = document.activeElement;
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    document.dispatchEvent(new Event('visibilitychange'));
    shell.style.height = `${away}px`;
    void view.scrollTop;
    if (update) await window.feed.update();
    for (let hop = 0; hop < 200; hop += 1) await Promise.resolve();
    shell.style.height = `${height}px`;
    void view.scrollTop;
    for (let hop = 0; hop < 200; hop += 1) await Promise.resolve();
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
    document.dispatchEvent(new Event('visibilitychange'));
    await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
    const firstFrame = { pageHole: holes(view.scrollTop), userHole: holes(native) };
    await wait(500);
    return {
      firstFrame,
      drift: Math.round(native - view.scrollTop),
      distanceFromEnd: view.scrollHeight - view.clientHeight - view.scrollTop,
      pageHole: holes(view.scrollTop),
      userHole: holes(native),
      focusPreserved: document.activeElement === focused,
    };
  }, { height, away, update });
}

test('WebKit restores a pinned feed after the app-switch height excursion', async () => {
  await withFeedPage(async page => {
    const result = await runAppSwitch(page, 800, 1142, false);
    expect(result).toMatchObject({
      firstFrame: { pageHole: 0, userHole: 0 }, drift: 0, pageHole: 0, userHole: 0, focusPreserved: true,
    });
    expect(result.distanceFromEnd).toBeLessThanOrEqual(1);

    const distanceFromEnd = await page.evaluate(async () => {
      const view = window.feed.viewport;
      Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
      document.dispatchEvent(new Event('visibilitychange'));
      await window.feed.append([38, 0]);
      Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
      document.dispatchEvent(new Event('visibilitychange'));
      await new Promise(resolve => setTimeout(resolve, 500));
      return view.scrollHeight - view.clientHeight - view.scrollTop;
    });
    expect(distanceFromEnd).toBeLessThanOrEqual(1);
    await browserExpect(page.locator('[data-chat-row-id="row-90"]')).toBeVisible();
  });
}, 60_000);

test('WebKit refreshes a height-neutral update made at the shorter hidden height', async () => {
  await withFeedPage(async page => {
    const result = await runAppSwitch(page, 1150, 808, true);
    expect(result).toMatchObject({
      firstFrame: { pageHole: 0, userHole: 0 }, drift: 0, pageHole: 0, userHole: 0, focusPreserved: true,
    });
    expect(result.distanceFromEnd).toBeLessThanOrEqual(1);
  });
}, 60_000);

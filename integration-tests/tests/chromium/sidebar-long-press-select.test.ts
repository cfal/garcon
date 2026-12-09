import { describe, expect, test } from 'bun:test';
import type { CDPSession, Locator, Page } from 'playwright';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import type { IntegrationFixture } from '../../support/integration-fixture.js';
import { withChromiumFixture, type ChromiumFixture } from '../../support/chromium-fixture.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';

// Comfortably past the sidebar's 360 ms long-press threshold.
const LONG_PRESS_HOLD_MS = 700;

interface TouchPoint {
  x: number;
  y: number;
}

async function createChats(integration: IntegrationFixture, count: number): Promise<string[]> {
  const chatIds = Array.from({ length: count }, () => integration.newChatId());
  for (const [index, chatId] of chatIds.entries()) {
    const started = await integration.client.startDirectChat({
      chatId,
      content: `long-press-${index}`,
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(chatId, started.turnId);
  }
  return chatIds;
}

function chatRow(page: Page, chatId: string): Locator {
  return page.locator(`[data-sidebar-virtual-row="${chatId}"] .chat-item-root button`).first();
}

async function rowPoint(row: Locator): Promise<TouchPoint> {
  const box = await row.boundingBox();
  if (!box) throw new Error('Sidebar row has no touch target bounds.');
  return { x: box.x + box.width / 3, y: box.y + box.height / 2 };
}

async function touchStart(cdp: CDPSession, point: TouchPoint): Promise<void> {
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [point] });
}

async function touchMove(cdp: CDPSession, point: TouchPoint): Promise<void> {
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchMove', touchPoints: [point] });
}

async function touchEnd(cdp: CDPSession): Promise<void> {
  await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
}

async function tap(cdp: CDPSession, row: Locator): Promise<void> {
  await touchStart(cdp, await rowPoint(row));
  await touchEnd(cdp);
}

async function openMobileSidebar(
  fixture: ChromiumFixture,
  sortMode: 'manual' | 'recent',
  selectedChatId: string,
): Promise<CDPSession> {
  const { page, integration } = fixture;
  await page.addInitScript(seedLocalSettings, {
    sidebarSortMode: sortMode,
    sidebarNestDelegatedChats: false,
  });
  await page.setViewportSize({ width: 390, height: 844 });
  const cdp = await fixture.context.newCDPSession(page);
  await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: 1 });
  await page.goto(`${integration.garcon.baseUrl}/chat/${selectedChatId}`);
  await page.waitForSelector('.mobile-shell');
  await page.getByRole('button', { name: 'Menu', exact: true }).click();
  await chatRow(page, selectedChatId).waitFor();
  return cdp;
}

async function expectSelected(page: Page, chatId: string, selected: boolean): Promise<void> {
  await page.waitForFunction(
    ({ id, expected }) =>
      document
        .querySelector(`[data-sidebar-virtual-row="${id}"] [role="checkbox"]`)
        ?.getAttribute('aria-checked') === String(expected),
    { id: chatId, expected: selected },
  );
}

function trackReorderRequests(page: Page): string[] {
  const bodies: string[] = [];
  page.on('request', (request) => {
    if (request.method() === 'POST' && new URL(request.url()).pathname === '/api/v1/chats/reorder') {
      bodies.push(request.postData() ?? '');
    }
  });
  return bodies;
}

describe('Chromium sidebar long press selection', () => {
  test('a held mobile row enters multi-select on release while a dragged one reorders', async () => {
    await withChromiumFixture('sidebar-long-press-manual', async (fixture, markPhase) => {
      const { page, integration } = fixture;
      const chats = await createChats(integration, 4);
      const reorders = trackReorderRequests(page);
      const cdp = await openMobileSidebar(fixture, 'manual', chats[0]!);
      const url = page.url();
      const selectionCount = page.getByText(/^\d+ selected$/);

      markPhase('holding a row in place');
      const held = chats[1]!;
      await touchStart(cdp, await rowPoint(chatRow(page, held)));
      await page.waitForTimeout(LONG_PRESS_HOLD_MS);
      await touchEnd(cdp);
      await expectSelected(page, held, true);
      expect(await selectionCount.textContent()).toBe('1 selected');
      expect(page.url()).toBe(url);
      expect(reorders).toEqual([]);

      const artifacts = join(import.meta.dirname, '../../artifacts/chromium');
      await mkdir(artifacts, { recursive: true });
      await page.screenshot({ path: join(artifacts, 'sidebar-long-press-select-mobile.png') });

      markPhase('tapping to extend the selection');
      await tap(cdp, chatRow(page, chats[2]!));
      await expectSelected(page, chats[2]!, true);
      expect(await selectionCount.textContent()).toBe('2 selected');
      await tap(cdp, chatRow(page, held));
      await expectSelected(page, held, false);
      expect(await selectionCount.textContent()).toBe('1 selected');
      expect(page.url()).toBe(url);

      markPhase('leaving multi-select');
      await page.getByRole('button', { name: 'Done', exact: true }).click();
      await selectionCount.waitFor({ state: 'detached' });

      markPhase('holding and dragging a row');
      const dragged = chats[3]!;
      const start = await rowPoint(chatRow(page, dragged));
      const target = await rowPoint(chatRow(page, chats[0]!));
      const reorderResponse = page.waitForResponse(
        (response) =>
          response.request().method() === 'POST' &&
          new URL(response.url()).pathname === '/api/v1/chats/reorder',
      );
      await touchStart(cdp, start);
      await page.waitForTimeout(LONG_PRESS_HOLD_MS);
      for (let step = 1; step <= 8; step += 1) {
        await touchMove(cdp, { x: start.x, y: start.y + ((target.y - 8 - start.y) * step) / 8 });
      }
      await touchEnd(cdp);
      expect((await reorderResponse).status()).toBe(200);
      expect(reorders).toHaveLength(1);
      expect(JSON.parse(reorders[0]!)).toMatchObject({ chatId: dragged });
      expect(await selectionCount.count()).toBe(0);
      expect(await page.locator('[data-sidebar-virtual-row] [role="checkbox"]').count()).toBe(0);
    });
  }, 120_000);

  test('a mobile long press selects immediately under a derived sort', async () => {
    await withChromiumFixture('sidebar-long-press-recent', async (fixture) => {
      const { page, integration } = fixture;
      const chats = await createChats(integration, 3);
      const cdp = await openMobileSidebar(fixture, 'recent', chats[0]!);
      const url = page.url();
      const held = chats[1]!;

      await touchStart(cdp, await rowPoint(chatRow(page, held)));
      await expectSelected(page, held, true);
      await page.getByText('1 selected', { exact: true }).waitFor({ state: 'attached' });
      // Releasing must not deliver a click that toggles the new selection off.
      await touchEnd(cdp);
      await page.waitForTimeout(300);
      await expectSelected(page, held, true);
      expect(await page.getByText('1 selected', { exact: true }).count()).toBe(1);
      expect(page.url()).toBe(url);
    });
  }, 120_000);
});

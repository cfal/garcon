import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { clickWorkspaceWindowAddAction, collapseCanonicalFilesWindow } from '../../support/chromium-workspace.js';

async function ticketsChunk(baseUrl: string) {
  const manifest = await Bun.file(new URL('../../../web/.svelte-kit/output/client/.vite/manifest.json', import.meta.url)).json();
  return baseUrl + '/' + manifest['src/lib/components/tickets/TicketsPanel.svelte'].file;
}

test('a blocked surface chunk keeps recovery actions on desktop and mobile', async () => {
  await withChromiumFixture('lazy-surface-chunk-failure', async ({ page, context, integration, withExpectedConsoleErrors }, phase) => {
    const chatId = integration.newChatId();
    const started = await integration.client.startDirectChat({
      chatId,
      content: 'Synthetic lazy surface recovery',
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(chatId, started.turnId);
    const chunk = await ticketsChunk(integration.garcon.baseUrl);
    let blockedRequests = 0;
    await page.route(chunk, route => {
      blockedRequests++;
      return route.abort('failed');
    });
    const cdp = await context.newCDPSession(page);

    await withExpectedConsoleErrors(['Failed to load resource: net::ERR_FAILED'], async () => {
      for (const width of [1440, 390]) {
        blockedRequests = 0;
        phase(`blocking Tickets at ${width}px`);
        await page.setViewportSize({ width, height: 900 });
        await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: width < 640, maxTouchPoints: 1 });
        await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
        if (width < 640) {
          await page.locator('[data-mobile-current-chat-menu] button').click();
          await page.getByRole('menuitem', { name: 'Open Tickets', exact: true }).click();
        } else {
          await collapseCanonicalFilesWindow(page);
          await clickWorkspaceWindowAddAction(page, 'Open Tickets');
        }

        const panel = page.locator('[data-workspace-surface-id="singleton:tickets"][aria-hidden="false"]');
        await browserExpect(panel.getByText('This part of the app could not be loaded. Retry, or reload the app if it still does not load.', { exact: true })).toBeVisible();
        await browserExpect(panel.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
        await browserExpect(panel.getByRole('button', { name: 'Reload application', exact: true })).toBeVisible();
        const close = panel.getByRole('button', { name: 'Close view', exact: true });
        await browserExpect(close).toBeVisible();
        expect(blockedRequests).toBeGreaterThan(0);

        await close.click();
        await browserExpect(panel).toHaveCount(0);
        if (width < 640) {
          await browserExpect(page.getByRole('navigation', { name: 'Workspace navigation' })).toBeVisible();
        }
      }
    });
    await cdp.detach();
  }, undefined, { serviceWorkers: 'block' });
}, 180_000);

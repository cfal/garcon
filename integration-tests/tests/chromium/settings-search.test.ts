import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { dismissNewChatLanding } from '../../support/new-chat-project.js';

test('settings search preserves drafts and opens matching sections on desktop and mobile', async () => {
  await withChromiumFixture('settings-search', async ({ page, context, integration, assertNoBrowserErrors }, phase) => {
    await page.goto(integration.garcon.baseUrl);
    await dismissNewChatLanding(page);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    const input = settings.getByRole('searchbox', { name: 'Search settings' });
    const artifacts = join(import.meta.dirname, '../../artifacts/chromium');
    await mkdir(artifacts, { recursive: true });
    const cdp = await context.newCDPSession(page);
    const permissionsTab = settings.getByRole('tab', { name: 'Executors', exact: true });
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: width < 640 });
      await settings.getByRole('tab', { name: 'Behavior', exact: true }).click();
      await settings.getByLabel('Snippet trigger', { exact: true }).fill('@a');
      await input.fill('theme');
      await input.fill('');
      await browserExpect(settings.getByLabel('Snippet trigger', { exact: true })).toHaveValue('@a');

      phase(`searching permissions at ${width}px`);
      await input.fill('Local');
      await settings.getByRole('button', { name: 'Local Executors', exact: true }).click();
      await browserExpect(permissionsTab).toHaveAttribute('aria-selected', 'true');
      await browserExpect(settings.getByRole('heading', { name: 'Local', exact: true })).toBeFocused();
      await browserExpect(settings.getByText('The Local CLI uses controller permissions. A remote CLI can access Local chats if its executor’s CLI rules and scope allow it.', { exact: true })).toBeVisible();
      expect(await settings.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);

      await input.fill('Defaults');
      await settings.getByRole('button', { name: 'Defaults Executors', exact: true }).click();
      await browserExpect(permissionsTab).toHaveAttribute('aria-selected', 'true');
      const defaultsTitle = width < 640 ? 'Defaults' : 'Initial permissions';
      await browserExpect(settings.getByRole('heading', { name: defaultsTitle, exact: true })).toBeVisible();
      await browserExpect(settings.getByRole('group', { name: 'Where can the CLI work?' })).toBeVisible();

      await input.fill('model');
      await browserExpect(settings.getByRole('button', { name: 'Commit message model Automation', exact: true })).toBeVisible();
      if (width < 640) expect(await input.evaluate(element => parseFloat(getComputedStyle(element).fontSize))).toBeGreaterThanOrEqual(16);
      await page.screenshot({ path: join(artifacts, `settings-search-${width}.png`) });
      await settings.getByRole('button', { name: 'Commit message model Automation', exact: true }).click();
      await browserExpect(input).toHaveValue('');
      await browserExpect(settings.getByRole('tab', { name: 'Automation', exact: true })).toBeFocused();
      await browserExpect(settings.getByRole('tabpanel', { name: 'Automation', exact: true })).toBeVisible();
      await input.fill('zzzz-no-match');
      await browserExpect(settings.getByRole('status')).toContainText('No matching settings');
      await input.fill('');
      await settings.getByRole('tab', { name: 'Behavior', exact: true }).click();
      await browserExpect(settings.getByLabel('Snippet trigger', { exact: true })).toHaveValue('@a');
    }
    await cdp.detach();
    assertNoBrowserErrors();
  });
}, 180_000);

test('settings search cancels a queued permissions target when navigation changes', async () => {
  await withChromiumFixture('settings-search-cancel', async ({ page, integration, assertNoBrowserErrors }) => {
    await page.goto(integration.garcon.baseUrl);
    await dismissNewChatLanding(page);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    const input = settings.getByRole('searchbox', { name: 'Search settings' });
    await settings.getByRole('tab', { name: 'Behavior', exact: true }).click();
    await settings.getByLabel('Snippet trigger', { exact: true }).fill('@a');
    const gate = Promise.withResolvers<void>();
    const route = '**/api/v1/script-permissions/workspace';
    let held = false;
    let released = false;
    await page.route(route, async (requestRoute) => {
      if (!held && requestRoute.request().method() === 'GET') {
        held = true;
        await gate.promise;
      }
      try {
        await requestRoute.fallback();
      } catch {
      } finally {
        released = true;
      }
    });
    try {
      await input.fill('Local');
      await settings.getByRole('button', { name: 'Local Executors', exact: true }).click();
      await browserExpect.poll(() => held).toBe(true);
      await settings.getByRole('tab', { name: 'Behavior', exact: true }).click();
      await browserExpect(settings.getByRole('tab', { name: 'Behavior', exact: true })).toHaveAttribute('aria-selected', 'true');
      gate.resolve();
      await browserExpect.poll(() => released).toBe(true);
      await browserExpect(settings.getByRole('tab', { name: 'Behavior', exact: true })).toHaveAttribute('aria-selected', 'true');
      await browserExpect(settings.getByRole('tabpanel', { name: 'Behavior', exact: true })).toBeVisible();
      await browserExpect(settings.getByLabel('Snippet trigger', { exact: true })).toHaveValue('@a');
      await input.fill('Local');
      await settings.getByRole('button', { name: 'Local Executors', exact: true }).click();
      await browserExpect(settings.getByText('The Local CLI uses controller permissions. A remote CLI can access Local chats if its executor’s CLI rules and scope allow it.', { exact: true })).toBeVisible();
      assertNoBrowserErrors();
    } finally {
      gate.resolve();
      await page.unroute(route);
    }
  });
}, 120_000);

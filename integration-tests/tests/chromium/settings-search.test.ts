import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

test('settings search preserves drafts and opens matching sections on desktop and mobile', async () => {
  await withChromiumFixture('settings-search', async ({ page, context, integration, assertNoBrowserErrors }, phase) => {
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    const input = settings.getByRole('searchbox', { name: 'Search settings' });
    const artifacts = join(import.meta.dirname, '../../artifacts/chromium');
    await mkdir(artifacts, { recursive: true });
    const cdp = await context.newCDPSession(page);
    const permissionsTab = settings.getByRole('tab', { name: 'Permissions', exact: true });
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: width < 640 });
      await settings.getByRole('tab', { name: 'Behavior', exact: true }).click();
      await settings.getByLabel('Snippet trigger', { exact: true }).fill('@a');
      await input.fill('theme');
      await input.fill('');
      await browserExpect(settings.getByLabel('Snippet trigger', { exact: true })).toHaveValue('@a');

      phase(`searching permissions at ${width}px`);
      await input.fill('list_chats');
      await browserExpect(settings.getByRole('button', { name: 'List chats Permissions', exact: true })).toBeVisible();
      await input.fill('list chats');
      await settings.getByRole('button', { name: 'List chats Permissions', exact: true }).click();
      await browserExpect(permissionsTab).toHaveAttribute('aria-selected', 'true');
      await browserExpect(settings.getByRole('tabpanel', { name: 'Permissions', exact: true })).toBeVisible();
      const listChats = settings.locator('[data-permission-installed] [data-profile-rule="list_chats"]');
      await browserExpect(listChats).toBeFocused();
      const nav = settings.getByRole('navigation', { name: 'Permission settings sections' });
      const targetBox = await listChats.boundingBox();
      const navBox = await nav.boundingBox();
      expect(targetBox).not.toBeNull();
      expect(navBox).not.toBeNull();
      expect(targetBox!.y).toBeGreaterThanOrEqual(navBox!.y + navBox!.height - 1);
      const scrollTop = await listChats.evaluate((element) => {
        let pane = element.parentElement;
        while (pane) {
          const overflow = getComputedStyle(pane).overflowY;
          if (overflow === 'auto' || overflow === 'scroll') return pane.scrollTop;
          pane = pane.parentElement;
        }
        return 0;
      });
      expect(scrollTop).toBeGreaterThan(0);
      expect(await settings.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);

      await input.fill('read chat');
      await settings.getByRole('button', { name: 'Read chat Permissions', exact: true }).click();
      await browserExpect(settings.locator('[data-permission-installed] [data-profile-rule="read_chat"]')).toBeFocused();
      await input.fill('read chat');
      await settings.getByRole('button', { name: 'Read chat Permissions', exact: true }).click();
      await browserExpect(settings.locator('[data-permission-installed] [data-profile-rule="read_chat"]')).toBeFocused();

      await input.fill('Read-only');
      await settings.getByRole('button', { name: 'Read-only Permissions', exact: true }).click();
      await browserExpect(settings.locator('[data-permission-master]')).toBeFocused();

      await input.fill('Remote CLI defaults');
      await settings.getByRole('button', { name: 'Remote CLI defaults Permissions', exact: true }).click();
      await browserExpect(settings.locator('[data-permissions-section="cli"] h2')).toBeFocused();

      await input.fill('workspace reads');
      await settings.getByRole('button', { name: 'Workspace reads Permissions', exact: true }).click();
      await browserExpect.poll(() => page.evaluate(() => {
        const active = document.activeElement;
        return active?.tagName === 'H2' && active.textContent?.trim() === 'Executor permissions';
      })).toBe(true);

      await input.fill('Local');
      await settings.getByRole('button', { name: 'Local Permissions', exact: true }).click();
      await browserExpect(settings.locator('[data-permission-executor="local"]')).toBeFocused();
      expect(await settings.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);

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
      await input.fill('list chats');
      await settings.getByRole('button', { name: 'List chats Permissions', exact: true }).click();
      await browserExpect.poll(() => held).toBe(true);
      await settings.getByRole('tab', { name: 'Behavior', exact: true }).click();
      await browserExpect(settings.getByRole('tab', { name: 'Behavior', exact: true })).toHaveAttribute('aria-selected', 'true');
      gate.resolve();
      await browserExpect.poll(() => released).toBe(true);
      await browserExpect(settings.getByRole('tab', { name: 'Behavior', exact: true })).toHaveAttribute('aria-selected', 'true');
      await browserExpect(settings.getByRole('tabpanel', { name: 'Behavior', exact: true })).toBeVisible();
      await browserExpect(settings.getByLabel('Snippet trigger', { exact: true })).toHaveValue('@a');
      expect(await page.evaluate(() => document.activeElement?.getAttribute('data-profile-rule'))).toBeNull();
      expect(await page.evaluate(() => document.activeElement?.hasAttribute('data-permission-master'))).toBe(false);
      await input.fill('read chat');
      await settings.getByRole('button', { name: 'Read chat Permissions', exact: true }).click();
      await browserExpect(settings.locator('[data-permission-installed] [data-profile-rule="read_chat"]')).toBeFocused();
      assertNoBrowserErrors();
    } finally {
      gate.resolve();
      await page.unroute(route);
    }
  });
}, 120_000);

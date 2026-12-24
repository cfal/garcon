import { expect, test } from 'bun:test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { expect as browserExpect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { dismissNewChatLanding } from '../../support/new-chat-project.js';

test('hidden tool call types toggle from one dropdown inside the settings dialog', async () => {
  await withChromiumFixture('hidden-tool-calls-setting', async ({ page, integration, assertNoBrowserErrors }) => {
    await page.goto(integration.garcon.baseUrl);
    await dismissNewChatLanding(page);
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'Behavior', exact: true }).click();
    const hideAll = settings.getByRole('switch', { name: 'Hide all tool call types', exact: true });
    const trigger = settings.getByRole('button', { name: /^Choose hidden tool calls:/ });
    const artifacts = join(import.meta.dirname, '../../artifacts/chromium');
    await mkdir(artifacts, { recursive: true });

    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      await trigger.scrollIntoViewIfNeeded();
      await browserExpect(trigger).toHaveText(/None hidden/);
      await browserExpect(hideAll).toHaveAttribute('aria-checked', 'false');

      await trigger.click();
      const bash = page.getByRole('menuitemcheckbox', { name: 'Bash', exact: true });
      const web = page.getByRole('menuitemcheckbox', { name: 'Web searches and fetches', exact: true });
      await bash.click();
      await web.click();
      await browserExpect(bash).toHaveAttribute('aria-checked', 'true');
      await browserExpect(web).toHaveAttribute('aria-checked', 'true');
      await browserExpect(page.getByRole('menuitemcheckbox', { name: 'Garcon Scripts', exact: true })).toBeVisible();
      await browserExpect(trigger).toHaveText(/2 of 8 hidden/);
      const menuBounds = await page.getByRole('menu').boundingBox();
      expect(menuBounds).not.toBeNull();
      expect(menuBounds!.x).toBeGreaterThanOrEqual(0);
      expect(menuBounds!.x + menuBounds!.width).toBeLessThanOrEqual(width);
      await page.screenshot({ path: join(artifacts, `hidden-tool-calls-menu-${width}.png`) });

      await page.keyboard.press('Escape');
      await browserExpect(page.getByRole('menu')).toHaveCount(0);
      await browserExpect(settings).toBeVisible();
      await browserExpect(trigger).toBeFocused();
      expect(await settings.evaluate((element) => element.scrollWidth <= element.clientWidth + 1)).toBe(true);

      await hideAll.click();
      await browserExpect(trigger).toHaveText(/All types hidden/);
      await hideAll.click();
      await browserExpect(trigger).toHaveText(/None hidden/);
    }

    const stored = await page.evaluate(() => JSON.parse(localStorage.getItem('pref_local_settings') ?? '{}'));
    expect(stored.hiddenToolTypes).toEqual([]);
    assertNoBrowserErrors();
  });
});

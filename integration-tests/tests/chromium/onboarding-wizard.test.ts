import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { COMBINED_RESPONSE, seedCombinedAnchorHistory } from '../../support/combined-anchor-history.js';
import type { Page } from 'playwright';
import type { RemoteSettingsSnapshot } from '../../../contract/settings.js';

function selectFits(element: Element): boolean {
  if (!(element instanceof HTMLSelectElement)) return false;
  const style = getComputedStyle(element);
  const context = document.createElement('canvas').getContext('2d')!;
  context.font = style.font;
  const text = context.measureText(element.selectedOptions[0].text);
  const width = element.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
  const height = element.clientHeight - parseFloat(style.paddingTop) - parseFloat(style.paddingBottom);
  const bounds = element.getBoundingClientRect();
  const dialog = element.closest('[role="dialog"]')!.getBoundingClientRect();
  return bounds.left >= dialog.left && bounds.right <= dialog.right
    && text.width <= width + 1 && parseFloat(style.lineHeight) <= height + 1;
}

async function expectUsableWorkspace(page: Page): Promise<void> {
  await page.getByRole('button', { name: 'More actions', exact: true }).click();
  await browserExpect(page.getByRole('menuitem', { name: 'Settings', exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
  await browserExpect(page.getByRole('menuitem', { name: 'Settings', exact: true })).toBeHidden();
  await browserExpect(page.getByRole('dialog')).toHaveCount(0);
}

test('fresh-browser setup persists choices, fits small screens, and stays dismissed on reload', async () => {
  await withChromiumFixture('fresh-browser-setup', async ({ browser, integration, watchBrowserErrors, assertNoBrowserErrors, withExpectedConsoleErrors }, phase) => {
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'block' });
    watchBrowserErrors(context);
    const page = await context.newPage();
    const artifacts = join(import.meta.dirname, '../../artifacts/chromium');
    await mkdir(artifacts, { recursive: true });
    try {
      await seedCombinedAnchorHistory(integration);
      await integration.client.updateSettings({ features: { transcriptSearch: { enabled: false } } });
      await page.goto(`${integration.garcon.baseUrl}/login`);
      await page.getByLabel('Username', { exact: true }).fill(integration.garcon.credentials!.username);
      await page.getByLabel('Password', { exact: true }).fill(integration.garcon.credentials!.password);
      await browserExpect(page.getByRole('dialog')).toHaveCount(0);
      await page.getByRole('button', { name: 'Sign in', exact: true }).click();
      const wizard = page.getByRole('dialog');
      const body = wizard.locator(':scope > div.overflow-y-auto');
      await browserExpect(wizard.getByRole('heading', { name: 'One workspace for your agents' })).toBeVisible();
      const titles = [
        'One workspace for your agents',
        'Choose your theme',
        'Arrange your sidebar',
        'Chat display',
        'Writing and behavior',
        'Search your conversations',
        "What's next",
      ];
      const desktopHeights: number[] = [];
      for (const [index, title] of titles.entries()) {
        phase(title);
        await browserExpect(wizard.getByRole('heading', { name: title })).toBeFocused();
        const isDonePage = index === titles.length - 1;
        const nextButton = wizard.getByRole('button', {
          name: isDonePage ? 'Set up API providers' : 'Continue',
          exact: true,
        });
        for (const [width, height] of [[1440, 900], [900, 500], [390, 844], [320, 568]]) {
          await page.setViewportSize({ width, height });
          await browserExpect.poll(async () => {
            const bounds = (await wizard.boundingBox())!;
            return bounds.y >= 0 && bounds.y + bounds.height <= height + 1;
          }).toBe(true);
          const bounds = (await wizard.boundingBox())!;
          if (width === 1440) desktopHeights.push(bounds.height);
          expect(bounds.x).toBeGreaterThanOrEqual(0);
          expect(bounds.y).toBeGreaterThanOrEqual(0);
          expect(bounds.x + bounds.width).toBeLessThanOrEqual(width + 1);
          expect(bounds.y + bounds.height).toBeLessThanOrEqual(height + 1);
          expect(await wizard.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
          expect(await body.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
          expect(await body.evaluate(element => {
            const last = element.lastElementChild!;
            const contentBottom = last.getBoundingClientRect().bottom + element.scrollTop;
            const bodyBottom = element.getBoundingClientRect().bottom;
            return bodyBottom <= contentBottom + Number.parseFloat(getComputedStyle(element).paddingBottom) + 1;
          })).toBe(true);
          await browserExpect(nextButton).toBeInViewport();
          await browserExpect.poll(() => wizard.evaluate(element => {
            const buttons = element.querySelectorAll('[data-slot="dialog-footer"] button');
            const back = buttons[0].getBoundingClientRect();
            const next = buttons[1].getBoundingClientRect();
            return Math.abs(back.y + back.height / 2 - next.y - next.height / 2);
          })).toBeLessThan(1);
          if (title === 'Search your conversations') {
            await browserExpect(wizard.getByRole('switch', { name: 'Transcript search', exact: true })).toBeInViewport({ ratio: 1 });
          }
          if (title === 'Arrange your sidebar') {
            const nesting = wizard.getByRole('switch', { name: 'Nest delegated chats', exact: true });
            await browserExpect(nesting).toBeChecked();
            await browserExpect(nesting).toBeInViewport({ ratio: 1 });
            const preview = wizard.locator('[data-sidebar-display-preview]');
            const tabs = wizard.getByRole('tablist');
            const layoutTab = tabs.getByRole('tab', { name: 'Layout' });
            await browserExpect(layoutTab.locator('svg')).toBeVisible();
            await browserExpect(layoutTab.getByText('Layout')).toBeVisible({ visible: width !== 320 });
            const previewBounds = (await preview.boundingBox())!;
            expect(previewBounds.y + previewBounds.height).toBeLessThanOrEqual((await tabs.boundingBox())!.y);
            await tabs.getByRole('tab', { name: 'Grouping' }).click();
            await browserExpect(wizard.getByRole('group', { name: 'Add grouping' })).toBeVisible();
            expect(await preview.boundingBox()).toEqual(previewBounds);
            expect((await wizard.boundingBox())!.height).toBe(bounds.height);
            await tabs.getByRole('tab', { name: 'Layout' }).click();
          }
          await page.screenshot({ path: join(artifacts, `setup-${index}-${width}.png`) });
        }

        await page.setViewportSize({ width: 320, height: 256 });
        await browserExpect.poll(async () => {
          const bounds = (await wizard.boundingBox())!;
          return bounds.y >= 0 && bounds.y + bounds.height <= 256;
        }).toBe(true);
        await wizard.hover();
        await page.mouse.wheel(0, await wizard.evaluate(element => element.scrollHeight));
        await browserExpect(nextButton).toBeInViewport({ ratio: 1 });
        expect(await body.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
        if (isDonePage) {
          await browserExpect(wizard.getByRole('button', { name: 'Set up API providers', exact: true })).toBeInViewport({ ratio: 1 });
          expect(await wizard.evaluate(element => element.scrollTop)).toBeGreaterThan(0);
        }
        await page.screenshot({ path: join(artifacts, `setup-${index}-short.png`) });
        await page.setViewportSize({ width: 320, height: 568 });
        await browserExpect.poll(() => wizard.evaluate(element => element.scrollTop)).toBe(0);

        if (title === 'Arrange your sidebar') {
          await wizard.getByRole('tab', { name: 'Grouping', exact: true }).click();
          await wizard.getByRole('button', { name: 'Add Project path grouping', exact: true }).click();
          await wizard.getByRole('tab', { name: 'Layout', exact: true }).click();
          await wizard.getByRole('switch', { name: 'Show project path', exact: true }).check();
          const layout = wizard.getByRole('combobox', { name: 'Chat layout' });
          await browserExpect(layout).toHaveValue('single-line');
          await browserExpect(layout.locator('option')).toHaveText(['Single-line', 'Compact', 'Detailed']);
          const visibility = wizard.getByRole('combobox', { name: 'Show idle delegated chats' });
          await browserExpect(visibility).toHaveValue('unread-errors');
          const collapse = wizard.getByRole('switch', { name: 'Collapse delegated chat trees by default' });
          await browserExpect(collapse).toBeEnabled();
          await browserExpect(collapse).toBeChecked();
          for (const select of [layout, visibility]) {
            expect(await select.evaluate(element => Number.parseFloat(getComputedStyle(element).fontSize))).toBeGreaterThanOrEqual(16);
          }
          await browserExpect(wizard.getByRole('tab', { name: 'Position' })).toHaveCount(0);
          for (const width of [320, 390, 1440]) {
            await page.setViewportSize({ width, height: 568 });
            for (const fontSize of [18, 20]) {
              await page.evaluate(size => {
                document.documentElement.style.setProperty('--interface-font-scale', String(size / 14));
              }, fontSize);
              expect(await layout.evaluate(selectFits)).toBe(true);
              expect(await visibility.evaluate(selectFits)).toBe(true);
              for (const font of ['JetBrains Mono', 'Departure Mono']) {
                await visibility.evaluate(async (element, family) => {
                  element.style.fontFamily = `"${family}"`;
                  await document.fonts.load(`20px "${family}"`);
                }, font);
                expect(await visibility.evaluate(selectFits)).toBe(true);
              }
              await visibility.evaluate(element => element.style.removeProperty('font-family'));
            }
          }
          await page.evaluate(() => document.documentElement.style.setProperty('--interface-font-scale', '1'));
          await wizard.getByRole('tab', { name: 'Position' }).click();
          await wizard.getByRole('radio', { name: 'Right', exact: true }).check();
          await page.setViewportSize({ width: 320, height: 568 });
          await browserExpect(wizard.getByRole('tab', { name: 'Layout' })).toHaveAttribute('aria-selected', 'true');
          await browserExpect(layout).toBeVisible();
        }
        if (title === 'Chat display') {
          await browserExpect(wizard.getByRole('switch', { name: 'Show thinking' })).not.toBeChecked();
          await wizard.getByRole('switch', { name: 'Combine tool use messages', exact: true }).uncheck();
          await browserExpect(page.getByRole('dialog', { name: 'Refresh required', exact: true })).toHaveCount(0);
          await browserExpect(wizard.getByRole('heading', { name: title })).toBeVisible();
        }
        if (title === 'Writing and behavior') {
          await wizard.getByText('Source', { exact: true }).click();
          await wizard.getByRole('switch', { name: 'Reduce motion', exact: true }).click();
        }
        if (title === 'Search your conversations') {
          const toggle = wizard.getByRole('switch', { name: 'Transcript search', exact: true });
          await browserExpect(toggle).toBeEnabled();
          await browserExpect(toggle).toBeChecked();
          expect((await integration.client.get<RemoteSettingsSnapshot>('/api/v1/app/settings')).features.transcriptSearch.enabled).toBe(true);
          await withExpectedConsoleErrors([/Failed to load resource: the server responded with a status of 503 .*/], async () => {
            await page.route('**/api/v1/app/settings', route => route.fulfill({
              status: 503, json: { error: 'Synthetic settings failure' },
            }), { times: 1 });
            await toggle.focus();
            await toggle.click();
            await browserExpect(wizard.getByRole('alert')).toHaveText("Couldn't update transcript search. Please try again.");
            await browserExpect(toggle).toBeChecked();
            await browserExpect(toggle).toBeFocused();
          });
          await wizard.getByRole('button', { name: 'Retry', exact: true }).click();
          await browserExpect(toggle).toBeEnabled();
          await browserExpect(toggle).not.toBeChecked();
          await browserExpect(toggle).toBeFocused();
          await wizard.getByRole('button', { name: 'Back', exact: true }).click();
          await wizard.getByRole('button', { name: 'Continue', exact: true }).click();
          await browserExpect(toggle).not.toBeChecked();
        }
        if (isDonePage) {
          await page.evaluate(() => document.documentElement.style.setProperty('--interface-font-scale', String(20 / 14)));
          await browserExpect(nextButton).toBeInViewport({ ratio: 1 });
          expect(await nextButton.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
          expect(await wizard.evaluate(element => element.scrollWidth <= element.clientWidth + 1)).toBe(true);
          await page.screenshot({ path: join(artifacts, 'setup-done-large-text.png') });
          await page.evaluate(() => document.documentElement.style.setProperty('--interface-font-scale', '1'));
        }
        await body.evaluate(element => {
          element.scrollTop = element.scrollHeight;
        });
        if (title === 'Choose your theme') {
          expect(await body.evaluate(element => element.scrollTop)).toBeGreaterThan(0);
        }
        await nextButton.click();
        if (!isDonePage) {
          await browserExpect.poll(() => body.evaluate(element => element.scrollTop)).toBe(0);
        }
      }
      expect(Math.max(...desktopHeights) - Math.min(...desktopHeights)).toBeGreaterThan(40);
      await browserExpect(page.getByRole('dialog', { name: 'Settings', exact: true })).toBeVisible();
      await browserExpect.poll(() => page.getByRole('dialog', { name: 'Settings', exact: true }).evaluate(element => element.contains(document.activeElement))).toBe(true);
      await browserExpect(page.getByRole('tab', { name: 'Providers', exact: true })).toHaveAttribute('aria-selected', 'true');
      await page.keyboard.press('Escape');
      await browserExpect(page.getByRole('dialog')).toHaveCount(0);
      await page.setViewportSize({ width: 1440, height: 900 });
      const summary = page.locator('[data-slot="sidebar-chat-summary"]').filter({ hasText: 'Synthetic combined history seed' }).first();
      await summary.locator('xpath=ancestor::button[1]').click();
      const feed = page.locator('[data-chat-scroll-viewport]');
      await browserExpect(feed.getByText(COMBINED_RESPONSE, { exact: true })).toBeVisible();
      await browserExpect(feed.locator('[data-chat-tool-group]')).toHaveCount(0);
      await page.reload();
      await expectUsableWorkspace(page);
      expect((await integration.client.get<RemoteSettingsSnapshot>('/api/v1/app/settings')).features.transcriptSearch.enabled).toBe(false);
      expect(await page.evaluate(() => JSON.parse(localStorage.getItem('pref_local_settings')!))).toMatchObject({
        sidebarGroupingFields: [
          { field: 'project', enabled: true },
          { field: 'executor', enabled: false },
          { field: 'activity', enabled: false },
          { field: 'status', enabled: false },
        ],
        sidebarSortMode: 'recent',
        sidebarNestDelegatedChats: true,
        sidebarShowProjectPath: true,
        chatListDock: 'right',
        combineToolUseMessages: false,
        composerInputMode: 'source',
        reduceMotion: true,
      });

      phase('manual restart');
      await page.getByRole('button', { name: 'More actions', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
      await page.getByRole('tab', { name: 'Behavior', exact: true }).click();
      await page.getByRole('button', { name: 'Restart setup wizard', exact: true }).click();
      await browserExpect(wizard.getByRole('heading', { name: 'One workspace for your agents' })).toBeVisible();
      await page.keyboard.press('Escape');
      await browserExpect(wizard).toHaveCount(0);
      await page.reload();
      await expectUsableWorkspace(page);

      for (const [button, dialog] of [['Scheduled Tasks', 'Scheduled Prompts'], ['Prompts & scripts', 'Prompts & scripts']]) {
        phase(`final shortcut: ${button}`);
        await page.getByRole('button', { name: 'More actions', exact: true }).click();
        await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
        await page.getByRole('tab', { name: 'Behavior', exact: true }).click();
        await page.getByRole('button', { name: 'Restart setup wizard', exact: true }).click();
        for (const title of titles.slice(0, -1)) {
          await browserExpect(wizard.getByRole('heading', { name: title })).toBeVisible();
          await wizard.getByRole('button', { name: 'Continue', exact: true }).click();
        }
        await wizard.getByRole('button', { name: button, exact: true }).click();
        const destination = page.getByRole('dialog', { name: dialog, exact: true });
        await browserExpect(destination).toBeVisible();
        await browserExpect.poll(() => destination.evaluate(element => element.contains(document.activeElement))).toBe(true);
        await page.keyboard.press('Escape');
        await expectUsableWorkspace(page);
      }

      phase('existing preferences and cleared storage');
      await page.evaluate(() => {
        localStorage.setItem('pref_local_settings', JSON.stringify({
          sidebarGroupingFields: [{ field: 'status', enabled: true }],
          sidebarSortMode: 'manual',
        }));
      });
      await page.reload();
      await expectUsableWorkspace(page);
      await page.evaluate(() => localStorage.removeItem('pref_local_settings'));
      await page.reload();
      await browserExpect(wizard.getByRole('heading', { name: 'One workspace for your agents' })).toBeVisible();
      await wizard.getByRole('button', { name: 'Close', exact: true }).click();
      await page.reload();
      await expectUsableWorkspace(page);
      assertNoBrowserErrors();
    } finally {
      await context.close();
    }
  });
}, 180_000);

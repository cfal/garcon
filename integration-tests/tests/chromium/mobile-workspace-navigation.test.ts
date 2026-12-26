import { expect, test } from 'bun:test';
import type { ExecutionGhResults } from '../../../contract/git-execution.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

test('keeps the mobile shell full height across non-keyboard viewport discrepancies and resume', async () => {
  await withChromiumFixture('mobile-viewport-resume', async (fixture) => {
    const { page, context, integration } = fixture;
    await page.setViewportSize({ width: 390, height: 800 });
    await context.addInitScript(() => {
      Object.defineProperties(window.visualViewport!, {
        height: { configurable: true, value: 756 },
        offsetTop: { configurable: true, value: 0 },
      });
    });
    await page.goto(integration.garcon.baseUrl, { waitUntil: 'domcontentloaded' });
    const shell = page.locator('.mobile-shell');
    const navigation = page.getByRole('navigation', { name: 'Workspace navigation' });
    const menu = page.locator('[data-mobile-current-chat-menu]').getByRole('button');

    async function assertFullHeight() {
      await navigation.waitFor({ state: 'visible' });
      await page.waitForFunction(() =>
        document.querySelector('.mobile-shell')?.getBoundingClientRect().height === 800,
      );
      const bounds = await shell.boundingBox();
      expect(bounds!.y).toBe(0);
      expect(bounds!.height).toBe(800);
      const tabs = await navigation.boundingBox();
      expect(tabs!.y + tabs!.height).toBe(800);
      const headerControl = await menu.boundingBox();
      expect(headerControl!.y).toBeGreaterThanOrEqual(0);
      expect(headerControl!.y + headerControl!.height).toBeLessThan(tabs!.y);
      await menu.click();
      await page.getByRole('menuitem', { name: 'Open Chat Map', exact: true }).click();
      await page.locator('[data-chat-map-panel]').waitFor({ state: 'visible' });
      await page.getByRole('button', { name: 'Close view', exact: true }).click();
      await navigation.waitFor({ state: 'visible' });
    }

    await assertFullHeight();
    await page.getByRole('button', { name: 'New Chat', exact: true }).click();
    const newChatDialog = page.getByRole('dialog');
    const promptInput = newChatDialog.locator('textarea');
    await promptInput.waitFor({ state: 'visible' });
    await promptInput.focus();
    await page.waitForFunction(() => document.activeElement?.tagName === 'TEXTAREA');
    await page.waitForFunction(() =>
      document.querySelector('.mobile-shell')?.getBoundingClientRect().height === 800,
    );
    await page.keyboard.press('Escape');
    await newChatDialog.waitFor({ state: 'detached' });
    await assertFullHeight();
    await page.evaluate(() => {
      Object.defineProperties(window.visualViewport!, {
        height: { configurable: true, value: 500 },
        offsetTop: { configurable: true, value: 120 },
      });
      window.visualViewport!.dispatchEvent(new Event('resize'));
    });
    await navigation.waitFor({ state: 'detached' });
    const keyboardBounds = await shell.boundingBox();
    expect(keyboardBounds!.y).toBe(120);
    expect(keyboardBounds!.height).toBe(500);

    await page.evaluate(() => {
      Object.defineProperties(window.visualViewport!, {
        height: { configurable: true, value: 756 },
        offsetTop: { configurable: true, value: 0 },
      });
      window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }));
    });
    await assertFullHeight();
    await page.reload({ waitUntil: 'domcontentloaded' });
    await assertFullHeight();
    fixture.assertNoBrowserErrors();
  });
}, 120_000);

test('stabilizes shell bounds and navigation across iPhone Duo fold, front-panel confinement, and stale offsetTop', async () => {
  await withChromiumFixture('iphone-duo-viewport', async (fixture) => {
    const { page, integration } = fixture;
    await page.setViewportSize({ width: 669, height: 902 });
    await page.goto(integration.garcon.baseUrl, { waitUntil: 'domcontentloaded' });
    const shell = page.locator('.mobile-shell');
    const navigation = page.getByRole('navigation', { name: 'Workspace navigation' });
    const menu = page.locator('[data-mobile-current-chat-menu]').getByRole('button');

    async function assertMobileShellFits(expectedWidth: number, expectedHeight: number) {
      await navigation.waitFor({ state: 'visible' });
      await page.waitForFunction(
        ({ width, height }) => {
          const rect = document.querySelector('.mobile-shell')?.getBoundingClientRect();
          const nav = document.querySelector('nav[aria-label="Workspace navigation"]')?.getBoundingClientRect();
          return (
            rect !== undefined &&
            Math.abs(rect.top) <= 1 &&
            Math.abs(rect.width - width) <= 1 &&
            Math.abs(rect.height - height) <= 1 &&
            nav !== undefined &&
            Math.abs(nav.bottom - height) <= 1
          );
        },
        { width: expectedWidth, height: expectedHeight },
      );
      const shellBox = await shell.boundingBox();
      expect(shellBox).not.toBeNull();
      expect(shellBox!.y).toBe(0);
      expect(shellBox!.width).toBe(expectedWidth);
      expect(shellBox!.height).toBe(expectedHeight);
      const navBox = await navigation.boundingBox();
      expect(navBox).not.toBeNull();
      expect(navBox!.y + navBox!.height).toBe(expectedHeight);
      const menuBox = await menu.boundingBox();
      expect(menuBox).not.toBeNull();
      expect(menuBox!.x).toBeGreaterThanOrEqual(0);
      expect(menuBox!.x + menuBox!.width).toBeLessThanOrEqual(expectedWidth);
    }

    await assertMobileShellFits(669, 902);

    await page.setViewportSize({ width: 382, height: 902 });
    await page.waitForFunction(() => document.documentElement.clientWidth === 382);
    await page.setViewportSize({ width: 382, height: 618 });
    await assertMobileShellFits(382, 618);

    await page.setViewportSize({ width: 669, height: 902 });
    await assertMobileShellFits(669, 902);
    await page.setViewportSize({ width: 382, height: 618 });
    await assertMobileShellFits(382, 618);

    await page.evaluate(() => {
      Object.defineProperties(window.visualViewport!, {
        height: { configurable: true, value: 618 },
        offsetTop: { configurable: true, value: 120 },
      });
      window.visualViewport!.dispatchEvent(new Event('resize'));
      window.visualViewport!.dispatchEvent(new Event('scroll'));
    });
    await page.waitForFunction(() => document.documentElement.style.getPropertyValue('--app-shell-transform') === '');
    await assertMobileShellFits(382, 618);

    await page.setViewportSize({ width: 382, height: 800 });
    await page.evaluate(() => {
      Object.defineProperties(window.visualViewport!, {
        width: { configurable: true, value: 382 },
        height: { configurable: true, value: 800 },
        offsetTop: { configurable: true, value: 0 },
        offsetLeft: { configurable: true, value: 0 },
        scale: { configurable: true, value: 1 },
      });
      window.visualViewport!.dispatchEvent(new Event('resize'));
    });
    await assertMobileShellFits(382, 800);

    await page.setViewportSize({ width: 466, height: 678 });
    await page.evaluate(() => {
      Object.defineProperties(window.visualViewport!, {
        width: { configurable: true, value: 382 },
        height: { configurable: true, value: 678 },
        offsetTop: { configurable: true, value: 0 },
        offsetLeft: { configurable: true, value: 0 },
        scale: { configurable: true, value: 1 },
      });
      window.visualViewport!.dispatchEvent(new Event('resize'));
    });
    await page.waitForFunction(() =>
      document.documentElement.style.getPropertyValue('--app-width') === '382px' &&
      document.documentElement.style.getPropertyValue('--app-height') === '',
    );
    await assertMobileShellFits(382, 678);

    await page.evaluate(() => {
      const vv = window.visualViewport as unknown as Record<string, unknown>;
      delete vv.width;
      delete vv.height;
      delete vv.offsetTop;
      delete vv.offsetLeft;
      delete vv.scale;
    });
    await page.setViewportSize({ width: 951, height: 620 });
    await navigation.waitFor({ state: 'detached' });
    expect(await shell.count()).toBe(0);

    await page.setViewportSize({ width: 382, height: 618 });
    await assertMobileShellFits(382, 618);

    fixture.assertNoBrowserErrors();
  });
}, 120_000);

test('confines mobile overlays, sheets, and async resume recovery across iPhone Duo geometry', async () => {
  await withChromiumFixture('iphone-duo-overlays', async (fixture) => {
    const { page, integration } = fixture;
    const chatId = integration.newChatId();
    const prompt = 'Synthetic held Duo layout turn';
    const held = integration.fakeProviders.openAi.holdNext({ lastUserText: prompt });

    try {
      const accepted = await integration.client.startDirectChat({
        chatId,
        content: prompt,
        projectPath: integration.dirs.project,
        agent: integration.directAgents.openAi,
      });
      await held.received;
      await integration.client.pauseQueue(chatId);
      await integration.client.enqueueNew(chatId, 'Synthetic Duo queued input');

      await page.setViewportSize({ width: 382, height: 800 });
      await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`, { waitUntil: 'domcontentloaded' });
      const shell = page.locator('.mobile-shell');
      const navigation = page.getByRole('navigation', { name: 'Workspace navigation' });
      const queueTray = page.locator('[data-queue-status-summary]');
      await navigation.waitFor({ state: 'visible' });
      await queueTray.getByRole('button', { name: 'Edit queued message', exact: true }).waitFor({ state: 'visible' });
      await page.waitForFunction(() =>
        document.querySelector('.mobile-shell')?.getBoundingClientRect().height === 800,
      );

      async function settledBoundingBox(locator: ReturnType<typeof page.locator>) {
        await locator.waitFor({ state: 'visible' });
        await locator.evaluate(async (element) => {
          await Promise.all(
            element.getAnimations().map((animation) => animation.finished.catch(() => undefined)),
          );
        });
        return (await locator.boundingBox())!;
      }

      await page.waitForFunction(() => document.querySelector('textarea') !== null);
      await page.evaluate(() => {
        const textarea = document.querySelector('textarea');
        textarea?.focus();
      });
      await page.waitForFunction(() => document.activeElement?.tagName === 'TEXTAREA');

      await page.evaluate(() => {
        Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
        document.dispatchEvent(new Event('visibilitychange'));
      });
      await page.setViewportSize({ width: 382, height: 600 });
      await page.evaluate(() => {
        Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
        document.dispatchEvent(new Event('visibilitychange'));
        window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }));
      });
      await navigation.waitFor({ state: 'visible' });
      await page.waitForFunction(() =>
        document.querySelector('.mobile-shell')?.getBoundingClientRect().height === 600 &&
        document.documentElement.style.getPropertyValue('--app-height') === '',
      );

      await page.setViewportSize({ width: 382, height: 800 });
      await page.waitForFunction(() =>
        document.querySelector('.mobile-shell')?.getBoundingClientRect().height === 800 &&
        document.documentElement.style.getPropertyValue('--app-height') === '',
      );
      await page.waitForTimeout(450);

      await page.evaluate(() => {
        Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
        document.dispatchEvent(new Event('visibilitychange'));
        Object.defineProperties(window.visualViewport!, {
          height: { configurable: true, value: 500 },
          offsetTop: { configurable: true, value: 100 },
          scale: { configurable: true, value: 1 },
        });
      });
      await page.setViewportSize({ width: 382, height: 600 });
      await navigation.waitFor({ state: 'detached' });
      await page.evaluate(() => {
        const w = window as unknown as Record<string, unknown>;
        w.__occludedAppHeight = document.documentElement.style.getPropertyValue('--app-height');
        w.__occludedNavDetached =
          document.querySelector('nav[aria-label="Workspace navigation"]') === null;
        Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'visible' });
        document.dispatchEvent(new Event('visibilitychange'));
        window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }));
        window.setTimeout(() => {
          Object.defineProperties(window.visualViewport!, {
            height: { configurable: true, value: 600 },
            offsetTop: { configurable: true, value: 0 },
          });
          w.__resumeUpdateApplied = true;
        }, 50);
      });
      await page.waitForFunction(
        () => (window as unknown as Record<string, unknown>).__resumeUpdateApplied === true,
      );
      expect(
        await page.evaluate(() => (window as unknown as Record<string, unknown>).__occludedAppHeight),
      ).toBe('500px');
      expect(
        await page.evaluate(
          () => (window as unknown as Record<string, unknown>).__occludedNavDetached,
        ),
      ).toBe(true);
      await navigation.waitFor({ state: 'visible' });
      await page.waitForFunction(() => {
        const rect = document.querySelector('.mobile-shell')?.getBoundingClientRect();
        const nav = document.querySelector('nav[aria-label="Workspace navigation"]')?.getBoundingClientRect();
        return (
          rect !== undefined &&
          rect.top === 0 &&
          Math.abs(rect.height - 600) <= 1 &&
          nav !== undefined &&
          Math.abs(nav.bottom - 600) <= 1 &&
          document.documentElement.style.getPropertyValue('--app-height') === '' &&
          document.documentElement.style.getPropertyValue('--app-shell-transform') === ''
        );
      });

      const scenarios = [
        { offsetLeft: 0, visibleStart: 0, visibleEnd: 382 },
        { offsetLeft: 84, visibleStart: 84, visibleEnd: 466 },
      ] as const;

      for (const { offsetLeft, visibleStart, visibleEnd } of scenarios) {
        await page.setViewportSize({ width: 466, height: 678 });
        await page.evaluate((nextOffsetLeft) => {
          Object.defineProperties(window.visualViewport!, {
            width: { configurable: true, value: 382 },
            height: { configurable: true, value: 678 },
            offsetTop: { configurable: true, value: 0 },
            offsetLeft: { configurable: true, value: nextOffsetLeft },
            scale: { configurable: true, value: 1 },
          });
          window.visualViewport!.dispatchEvent(new Event('resize'));
        }, offsetLeft);
        await page.waitForFunction((expectedLeft) => {
          const style = document.documentElement.style;
          return (
            style.getPropertyValue('--app-width') === '382px' &&
            style.getPropertyValue('--app-viewport-offset-left') === `${expectedLeft}px`
          );
        }, offsetLeft);
        await page.waitForFunction(({ start, end }) => {
          const rect = document.querySelector('.mobile-shell')?.getBoundingClientRect();
          const nav = document.querySelector('nav[aria-label="Workspace navigation"]')?.getBoundingClientRect();
          return (
            rect !== undefined &&
            Math.abs(rect.left - start) <= 1 &&
            Math.abs(rect.right - end) <= 1 &&
            Math.abs(rect.height - 678) <= 1 &&
            nav !== undefined &&
            nav.left >= start - 1 &&
            nav.right <= end + 1 &&
            Math.abs(nav.bottom - 678) <= 1
          );
        }, { start: visibleStart, end: visibleEnd });

        const shellBox = (await shell.boundingBox())!;
        expect(Math.abs(shellBox.x - visibleStart)).toBeLessThanOrEqual(1);
        expect(Math.abs(shellBox.width - 382)).toBeLessThanOrEqual(1);
        expect(Math.abs(shellBox.height - 678)).toBeLessThanOrEqual(1);

        await navigation.getByRole('button', { name: 'Menu', exact: true }).click();
        const drawer = page.locator('[data-workspace-chat-list]');
        await drawer.waitFor({ state: 'visible' });
        await page.waitForFunction(({ start, maxEnd }) => {
          const rect = document.querySelector('[data-workspace-chat-list]')?.getBoundingClientRect();
          return rect !== undefined && Math.abs(rect.left - start) <= 1 && rect.right <= maxEnd + 1;
        }, { start: visibleStart, maxEnd: visibleEnd });
        const drawerBox = (await drawer.boundingBox())!;
        expect(Math.abs(drawerBox.x - visibleStart)).toBeLessThanOrEqual(1);
        expect(Math.abs(drawerBox.width - Math.round(382 * 0.85))).toBeLessThanOrEqual(2);
        expect(drawerBox.x + drawerBox.width).toBeLessThanOrEqual(visibleEnd);
        expect(Math.abs(drawerBox.height - 678)).toBeLessThanOrEqual(1);

        await drawer.getByRole('button', { name: 'Search chats...', exact: true }).click();
        const searchDialog = page.locator('[data-search-dialog-content]');
        const searchBox = await settledBoundingBox(searchDialog);
        expect(Math.abs(searchBox.x - visibleStart)).toBeLessThanOrEqual(1);
        expect(Math.abs(searchBox.width - 382)).toBeLessThanOrEqual(1);
        expect(Math.abs(searchBox.x + searchBox.width - visibleEnd)).toBeLessThanOrEqual(1);

        await searchDialog.getByRole('button', { name: 'Manage searches', exact: true }).click();
        const savedSearchDialog = page.getByRole('dialog', { name: 'Manage saved searches' });
        const savedBox = await settledBoundingBox(savedSearchDialog);
        expect(Math.abs(savedBox.x - visibleStart)).toBeLessThanOrEqual(1);
        expect(Math.abs(savedBox.width - 382)).toBeLessThanOrEqual(1);
        expect(Math.abs(savedBox.x + savedBox.width - visibleEnd)).toBeLessThanOrEqual(1);
        await savedSearchDialog.getByRole('button', { name: 'Close', exact: true }).click();
        await savedSearchDialog.waitFor({ state: 'detached' });

        await searchDialog.getByRole('button', { name: 'Close search', exact: true }).click();
        await searchDialog.waitFor({ state: 'detached' });
        if (await drawer.isVisible().catch(() => false)) {
          await page.keyboard.press('Escape');
          await drawer.waitFor({ state: 'detached' });
        }

        await queueTray.getByRole('button', { name: 'Edit queued message', exact: true }).click();
        const queueDialog = page.getByRole('dialog', { name: 'Edit queued message' });
        const queueBox = await settledBoundingBox(queueDialog);
        expect(Math.abs(queueBox.x - visibleStart)).toBeLessThanOrEqual(1);
        expect(Math.abs(queueBox.x + queueBox.width - visibleEnd)).toBeLessThanOrEqual(1);
        expect(Math.abs(queueBox.width - 382)).toBeLessThanOrEqual(1);
        expect(Math.abs(queueBox.height - 678)).toBeLessThanOrEqual(1);
        if (offsetLeft === 0) {
          await page.evaluate(() => {
            Object.defineProperties(window.visualViewport!, {
              height: { configurable: true, value: 360 },
              offsetTop: { configurable: true, value: 40 },
            });
            window.visualViewport!.dispatchEvent(new Event('resize'));
          });
          await page.waitForFunction(() => {
            const style = document.documentElement.style;
            const rect = document
              .querySelector('[role="dialog"][aria-label], [role="dialog"]')
              ?.getBoundingClientRect();
            return (
              style.getPropertyValue('--app-height') === '360px' &&
              style.getPropertyValue('--app-viewport-offset-top') === '40px' &&
              rect !== undefined &&
              Math.abs(rect.top - 40) <= 1 &&
              Math.abs(rect.height - 360) <= 1
            );
          });
          const queueKeyboardBox = await settledBoundingBox(queueDialog);
          expect(Math.abs(queueKeyboardBox.y - 40)).toBeLessThanOrEqual(1);
          expect(Math.abs(queueKeyboardBox.height - 360)).toBeLessThanOrEqual(1);
          expect(Math.abs(queueKeyboardBox.x - visibleStart)).toBeLessThanOrEqual(1);
          expect(Math.abs(queueKeyboardBox.width - 382)).toBeLessThanOrEqual(1);
          const cancelButton = queueDialog.getByRole('button', { name: 'Cancel', exact: true });
          const cancelBox = await settledBoundingBox(cancelButton);
          expect(cancelBox.y).toBeGreaterThanOrEqual(39);
          expect(cancelBox.y + cancelBox.height).toBeLessThanOrEqual(401);
          const queueField = queueDialog.locator('[data-slot="prompt-text-field"]');
          expect(
            await queueField.evaluate((element) => element.clientHeight === element.scrollHeight),
          ).toBe(true);
          const expandButton = queueDialog.getByRole('button', { name: 'Open expanded editor', exact: true });
          await expandButton.scrollIntoViewIfNeeded();
          const expandBox = await settledBoundingBox(expandButton);
          expect(expandBox.height).toBeGreaterThanOrEqual(30);
          expect(expandBox.y).toBeGreaterThanOrEqual(39);
          expect(expandBox.y + expandBox.height).toBeLessThanOrEqual(401);
          await page.evaluate(() => {
            Object.defineProperties(window.visualViewport!, {
              height: { configurable: true, value: 678 },
              offsetTop: { configurable: true, value: 0 },
            });
            window.visualViewport!.dispatchEvent(new Event('resize'));
          });
          await page.waitForFunction(() => document.documentElement.style.getPropertyValue('--app-height') === '');
        }
        await queueDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
        await queueDialog.waitFor({ state: 'detached' });

        await navigation.getByRole('button', { name: 'Menu', exact: true }).click();
        await drawer.waitFor({ state: 'visible' });
        await drawer.getByRole('button', { name: 'More actions', exact: true }).click();
        await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
        const settingsDialog = page.getByRole('dialog', { name: 'Settings' });
        const settingsBox = await settledBoundingBox(settingsDialog);
        expect(settingsBox.x).toBeGreaterThanOrEqual(visibleStart + 15);
        expect(settingsBox.x + settingsBox.width).toBeLessThanOrEqual(visibleEnd - 15);
        expect(settingsBox.width).toBeLessThanOrEqual(382 - 30);
        if (offsetLeft === 0) {
          await page.evaluate(() => {
            Object.defineProperties(window.visualViewport!, {
              height: { configurable: true, value: 360 },
              offsetTop: { configurable: true, value: 40 },
            });
            window.visualViewport!.dispatchEvent(new Event('resize'));
          });
          await page.waitForFunction(() => {
            const style = document.documentElement.style;
            const rect = document.querySelector('.safe-viewport-dialog')?.getBoundingClientRect();
            return (
              style.getPropertyValue('--app-height') === '360px' &&
              style.getPropertyValue('--app-viewport-offset-top') === '40px' &&
              rect !== undefined &&
              rect.top >= 39 &&
              rect.bottom <= 401
            );
          });
          const settingsKeyboardBox = await settledBoundingBox(settingsDialog);
          expect(settingsKeyboardBox.y).toBeGreaterThanOrEqual(39);
          expect(settingsKeyboardBox.y + settingsKeyboardBox.height).toBeLessThanOrEqual(401);
          await page.evaluate(() => {
            Object.defineProperties(window.visualViewport!, {
              height: { configurable: true, value: 678 },
              offsetTop: { configurable: true, value: 0 },
            });
            window.visualViewport!.dispatchEvent(new Event('resize'));
          });
          await page.waitForFunction(() => document.documentElement.style.getPropertyValue('--app-height') === '');
        }
        await settingsDialog.getByRole('button', { name: 'Close', exact: true }).click();
        await settingsDialog.waitFor({ state: 'detached' });
        if (await drawer.isVisible().catch(() => false)) {
          await page.keyboard.press('Escape');
          await drawer.waitFor({ state: 'detached' });
        }

        await page.keyboard.press('Control+p');
        const palette = page.getByRole('dialog', { name: 'Command palette' });
        const paletteBox = await settledBoundingBox(palette);
        expect(paletteBox.x).toBeGreaterThanOrEqual(visibleStart + 15);
        expect(paletteBox.x + paletteBox.width).toBeLessThanOrEqual(visibleEnd - 15);
        expect(Math.abs(paletteBox.width - (382 - 32))).toBeLessThanOrEqual(2);
        if (offsetLeft === 0) {
          await page.evaluate(() => {
            Object.defineProperties(window.visualViewport!, {
              height: { configurable: true, value: 360 },
              offsetTop: { configurable: true, value: 40 },
            });
            window.visualViewport!.dispatchEvent(new Event('resize'));
          });
          await page.waitForFunction(() => {
            const style = document.documentElement.style;
            return (
              style.getPropertyValue('--app-height') === '360px' &&
              style.getPropertyValue('--app-viewport-offset-top') === '40px'
            );
          });
          const paletteKeyboardBox = await settledBoundingBox(palette);
          expect(paletteKeyboardBox.y).toBeGreaterThanOrEqual(39);
          expect(paletteKeyboardBox.y + paletteKeyboardBox.height).toBeLessThanOrEqual(401);
          await page.evaluate(() => {
            Object.defineProperties(window.visualViewport!, {
              height: { configurable: true, value: 678 },
              offsetTop: { configurable: true, value: 0 },
            });
            window.visualViewport!.dispatchEvent(new Event('resize'));
          });
          await page.waitForFunction(() => document.documentElement.style.getPropertyValue('--app-height') === '');
        }
        await page.keyboard.press('Escape');
        await palette.waitFor({ state: 'detached' });
      }

      await page.evaluate(() => {
        const vv = window.visualViewport as unknown as Record<string, unknown>;
        delete vv.width;
        delete vv.height;
        delete vv.offsetTop;
        delete vv.offsetLeft;
        delete vv.scale;
      });
      await page.setViewportSize({ width: 844, height: 390 });
      await queueTray.getByRole('button', { name: 'Edit queued message', exact: true }).click();
      const landscapeQueueDialog = page.getByRole('dialog', { name: 'Edit queued message' });
      const landscapeQueueField = landscapeQueueDialog.locator('[data-slot="prompt-text-field"]');
      expect(
        await landscapeQueueField.evaluate((element) => element.clientHeight === element.scrollHeight),
      ).toBe(true);
      const landscapeExpand = landscapeQueueDialog.getByRole('button', { name: 'Open expanded editor', exact: true });
      await landscapeExpand.scrollIntoViewIfNeeded();
      const landscapeExpandBox = await settledBoundingBox(landscapeExpand);
      expect(landscapeExpandBox.height).toBeGreaterThanOrEqual(30);
      expect(landscapeExpandBox.y).toBeGreaterThanOrEqual(0);
      expect(landscapeExpandBox.y + landscapeExpandBox.height).toBeLessThanOrEqual(390);
      await landscapeQueueDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
      await landscapeQueueDialog.waitFor({ state: 'detached' });

      held.releaseEcho();
      await integration.client.waitForTurnTerminal(chatId, accepted.turnId!);

      await page.getByRole('button', { name: 'More actions', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
      const landscapeSettings = page.getByRole('dialog', { name: 'Settings' });
      await landscapeSettings.getByRole('tab', { name: 'Automation', exact: true }).click();
      await landscapeSettings.getByRole('button', { name: 'Edit generation prompt', exact: true }).first().click();
      const promptDialog = page.getByRole('dialog').last();
      const promptTextarea = promptDialog.locator('textarea#generation-prompt-draft');
      await promptTextarea.waitFor({ state: 'visible' });
      await page.waitForFunction(() => document.activeElement?.id === 'generation-prompt-draft');
      await page.evaluate(() => {
        Object.defineProperties(window.visualViewport!, {
          height: { configurable: true, value: 200 },
          offsetTop: { configurable: true, value: 0 },
          scale: { configurable: true, value: 1 },
        });
        window.visualViewport!.dispatchEvent(new Event('resize'));
      });
      await page.waitForFunction(() => document.documentElement.style.getPropertyValue('--app-height') === '200px');
      const landscapeTextareaVisibleHeight = await promptTextarea.evaluate((element) => {
        const scroller = element.closest('.overflow-y-auto');
        if (!scroller) return 0;
        const fieldRect = element.getBoundingClientRect();
        const scrollerRect = scroller.getBoundingClientRect();
        return Math.max(0, Math.min(fieldRect.bottom, scrollerRect.bottom) - Math.max(fieldRect.top, scrollerRect.top));
      });
      expect(landscapeTextareaVisibleHeight).toBeGreaterThanOrEqual(60);
      const landscapeSavePromptBox = await settledBoundingBox(
        promptDialog.getByRole('button', { name: 'Save', exact: true }),
      );
      expect(landscapeSavePromptBox.y).toBeGreaterThanOrEqual(0);
      expect(landscapeSavePromptBox.y + landscapeSavePromptBox.height).toBeLessThanOrEqual(201);

      await page.setViewportSize({ width: 390, height: 844 });
      await page.evaluate(() => {
        Object.defineProperties(window.visualViewport!, {
          height: { configurable: true, value: 400 },
          offsetTop: { configurable: true, value: 0 },
          scale: { configurable: true, value: 1 },
        });
        window.visualViewport!.dispatchEvent(new Event('resize'));
      });
      await page.waitForFunction(() => document.documentElement.style.getPropertyValue('--app-height') === '400px');
      const promptTextareaBox = await settledBoundingBox(promptTextarea);
      expect(promptTextareaBox.height).toBeGreaterThanOrEqual(150);
      const promptFeedbackBox = await settledBoundingBox(promptDialog.locator('#generation-prompt-feedback'));
      const promptLegendBox = await settledBoundingBox(
        promptDialog.getByText('Available placeholders', { exact: true }),
      );
      expect(promptFeedbackBox.y + promptFeedbackBox.height).toBeLessThanOrEqual(promptLegendBox.y);
      const savePromptBox = await settledBoundingBox(promptDialog.getByRole('button', { name: 'Save', exact: true }));
      expect(savePromptBox.y).toBeGreaterThanOrEqual(0);
      expect(savePromptBox.y + savePromptBox.height).toBeLessThanOrEqual(401);

      await promptDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
      await promptTextarea.waitFor({ state: 'detached' });
      await page.evaluate(() => {
        const vv = window.visualViewport as unknown as Record<string, unknown>;
        delete vv.height;
        delete vv.offsetTop;
        delete vv.scale;
        window.visualViewport!.dispatchEvent(new Event('resize'));
      });
      await landscapeSettings.getByRole('button', { name: 'Close', exact: true }).click();
      await landscapeSettings.waitFor({ state: 'detached' });

      await page.setViewportSize({ width: 844, height: 390 });
      await page.locator('[data-composer-project-path]:visible').click();
      const projectPathDialog = page.getByRole('dialog', { name: 'Change project path' });
      const projectCancelBox = await settledBoundingBox(
        projectPathDialog.getByRole('button', { name: 'Cancel', exact: true }),
      );
      const projectUpdateBox = await settledBoundingBox(
        projectPathDialog.getByRole('button', { name: 'Update path', exact: true }),
      );
      expect(projectCancelBox.height).toBeGreaterThanOrEqual(30);
      expect(projectCancelBox.y + projectCancelBox.height).toBeLessThanOrEqual(390);
      expect(projectUpdateBox.height).toBeGreaterThanOrEqual(30);
      expect(projectUpdateBox.y + projectUpdateBox.height).toBeLessThanOrEqual(390);
      await projectPathDialog.getByRole('button', { name: 'Cancel', exact: true }).click();
      await projectPathDialog.waitFor({ state: 'detached' });

      fixture.assertNoBrowserErrors();
    } finally {
      held.releaseEcho();
    }
  });
}, 120_000);

test('keeps primary mobile tabs compact and opens secondary views from the chat menu', async () => {
  await withChromiumFixture('mobile-workspace-navigation', async (fixture, markPhase) => {
    const { page, integration } = fixture;
    const chatId = integration.newChatId();
    const started = await integration.client.startDirectChat({
      chatId,
      content: 'mobile navigation',
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(chatId, started.turnId);
    const scope = { executorId: 'local', instanceId: 'mobile-navigation-instance' };
    const status = {
      ...scope, available: true, authenticated: true, reason: 'authenticated',
      login: 'integration-user', host: 'github.com',
    } satisfies ExecutionGhResults['getStatus'];
    const repo = { nameWithOwner: 'integration-user/mobile', url: 'https://github.com/integration-user/mobile' };
    const pull = {
      number: 42, title: 'Keep mobile tabs compact', state: 'open', isDraft: false,
      author: 'integration-author', authorAssociation: 'member', authorIsBot: false, authoredByViewer: false,
      headRefName: 'compact-tabs', baseRefName: 'main', headRefOid: 'a'.repeat(40), isCrossRepository: false,
      additions: 8, deletions: 3, changedFiles: 1, labels: ['mobile'], url: `${repo.url}/pull/42`,
      createdAt: '2026-01-01T12:00:00Z', updatedAt: '2026-01-02T12:00:00Z',
      reviewDecision: 'review_required', reviewRequest: 'me', checksState: 'passing',
    } satisfies ExecutionGhResults['listPullRequests']['pulls'][number];
    const list = {
      ...scope, repo, viewerLogin: status.login, pulls: [pull],
    } satisfies ExecutionGhResults['listPullRequests'];
    await page.route('**/api/v1/gh/status?executorId=local', route => route.fulfill({ json: status }));
    await page.route('**/api/v1/gh/pull-requests?**', route => {
      const request = route.request();
      expect(request.method()).toBe('GET');
      expect(Object.fromEntries(new URL(request.url()).searchParams)).toMatchObject({
        executorId: scope.executorId, project: integration.dirs.project,
      });
      return route.fulfill({ json: list });
    });
    await page.setViewportSize({ width: 320, height: 844 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`, { waitUntil: 'domcontentloaded' });
    const navigation = page.getByRole('navigation', { name: 'Workspace navigation' });
    await navigation.getByRole('button', { name: 'Chat', exact: true }).waitFor();
    const tabLabels = async () =>
      (await navigation.getByRole('button').allTextContents()).map((label) => label.trim());
    expect(await tabLabels()).toEqual(['Menu', 'Chat', 'Git', 'Files']);

    markPhase('adding extra destinations from Appearance settings');
    await navigation.getByRole('button', { name: 'Menu', exact: true }).click();
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'Appearance', exact: true }).click();
    const extras = settings.getByRole('region', { name: 'Mobile navigation bar' });
    for (const name of ['Terminal', 'Workflows', 'Browser']) {
      await extras.getByRole('switch', { name, exact: true }).click();
    }
    await page.keyboard.press('Escape');
    await settings.waitFor({ state: 'detached' });
    const drawer = page.getByRole('dialog', { name: 'Chats', exact: true });
    await drawer.waitFor({ state: 'visible' });
    await page.keyboard.press('Escape');
    await drawer.waitFor({ state: 'detached' });
    const expectedTabs = ['Menu', 'Chat', 'Git', 'Files', 'Terminal', 'Workflows', 'Browser'];
    await navigation.getByRole('button', { name: 'Terminal', exact: true }).waitFor();
    expect(await tabLabels()).toEqual(expectedTabs);

    for (const width of [320, 390]) {
      markPhase(`checking navigation containment at ${width}px`);
      await page.setViewportSize({ width, height: 844 });
      const clipped = await navigation.evaluate((nav) => {
        const bounds = nav.getBoundingClientRect();
        return Array.from(nav.querySelectorAll('button'))
          .filter((button) => {
            const rect = button.getBoundingClientRect();
            const range = document.createRange();
            range.selectNodeContents(button.querySelector('span')!);
            const text = range.getBoundingClientRect();
            return rect.left < Math.max(0, bounds.left) ||
              rect.right > Math.min(window.innerWidth, bounds.right) ||
              text.left < rect.left || text.right > rect.right;
          })
          .map((button) => button.textContent?.trim());
      });
      expect(clipped).toEqual([]);
    }

    for (const width of [320, 390]) {
      await page.setViewportSize({ width, height: 844 });
      for (const [label, kind, selector] of [
        ['Open Chat Map', 'chat-map', '[data-chat-map-panel]'],
        ['Open Canvas', 'chat-canvas', '[data-canvas-panel]'],
        ['Open PRs', 'pull-requests', '[data-pr-panel]'],
      ]) {
        markPhase(`opening and closing ${kind} at ${width}px`);
        for (const exit of ['Back', 'Close view']) {
          await page.locator('[data-mobile-current-chat-menu]').getByRole('button').click();
          await page.getByRole('menuitem', { name: label, exact: true }).click();
          const panel = page.locator(`[data-workspace-surface-id="singleton:${kind}"]`);
          await panel.locator(selector).waitFor({ state: 'visible' });
          if (kind === 'pull-requests') {
            const row = panel.locator(`[data-pr-inbox-row$="#${pull.number}"]`);
            await row.getByText(pull.title, { exact: true }).waitFor({ state: 'visible' });
          }
          expect(await navigation.count()).toBe(0);
          const close = panel.getByRole('button', { name: 'Close view', exact: true });
          const bounds = await close.boundingBox();
          expect(bounds).not.toBeNull();
          expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(width);
          await panel.getByRole('button', { name: exit, exact: true }).click();
          await navigation.waitFor({ state: 'visible' });
          expect(await navigation.getByRole('button').count()).toBe(expectedTabs.length);
          if (exit === 'Close view') expect(await panel.count()).toBe(0);
        }
      }
    }

    await page.setViewportSize({ width: 1440, height: 900 });
    await navigation.waitFor({ state: 'detached' });
    expect(await page.locator('[data-mobile-current-chat-menu]').count()).toBe(0);
    fixture.assertNoBrowserErrors();
  });
}, 120_000);

test('opens a terminal from the mobile chat menu and keeps its tab while it is running', async () => {
  await withChromiumFixture('mobile-terminal-navigation', async (fixture, markPhase) => {
    const { page, integration } = fixture;
    const chatId = integration.newChatId();
    const started = await integration.client.startDirectChat({
      chatId,
      content: 'mobile terminal',
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(chatId, started.turnId);
    await page.setViewportSize({ width: 320, height: 844 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`, { waitUntil: 'domcontentloaded' });
    const navigation = page.getByRole('navigation', { name: 'Workspace navigation' });
    const chatTab = navigation.getByRole('button', { name: 'Chat', exact: true });
    const terminalTab = navigation.getByRole('button', { name: 'Terminal', exact: true });
    const chatMenu = page.locator('[data-mobile-current-chat-menu]').getByRole('button');
    const terminal = page.locator('[data-workspace-surface-id^="terminal:"]').filter({ visible: true });
    const openFromMenu = async () => {
      await chatMenu.click();
      await page.getByRole('menuitem', { name: 'Open Terminal', exact: true }).click();
      await terminal.waitFor();
    };
    await chatTab.waitFor();
    expect(await terminalTab.count()).toBe(0);

    markPhase('starting a terminal from the chat menu');
    await openFromMenu();
    await terminalTab.waitFor();
    expect(await terminalTab.getAttribute('aria-current')).toBe('page');
    const surfaceId = await terminal.getAttribute('data-workspace-surface-id');
    await terminal.getByRole('status', { name: 'Attached', exact: true }).waitFor();
    await terminal.locator('.xterm-helper-textarea').focus();
    await page.keyboard.type('echo mobile-$((40+2))');
    await page.keyboard.press('Enter');
    await terminal.locator('.xterm-rows').getByText('mobile-42').first().waitFor();

    markPhase('returning to the same terminal from its tab and from the menu');
    await chatTab.click();
    await chatMenu.waitFor();
    await terminalTab.click();
    await terminal.waitFor();
    expect(await terminal.getAttribute('data-workspace-surface-id')).toBe(surfaceId);
    await chatTab.click();
    await openFromMenu();
    expect(await terminal.getAttribute('data-workspace-surface-id')).toBe(surfaceId);

    markPhase('restoring the tab after a reload');
    await page.reload({ waitUntil: 'domcontentloaded' });
    await terminalTab.waitFor();

    markPhase('keeping the tab after leaving a running terminal');
    await terminalTab.click();
    await terminal.getByRole('button', { name: 'Exit terminal', exact: true }).click();
    await chatMenu.waitFor();
    await terminalTab.click();
    await terminal.waitFor();
    expect(await terminal.getAttribute('data-workspace-surface-id')).toBe(surfaceId);

    markPhase('removing the tab when the terminal is terminated');
    await terminal.getByRole('button', { name: 'View actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Terminate', exact: true }).click();
    await page.getByRole('button', { name: 'Terminate', exact: true }).click();
    await terminalTab.waitFor({ state: 'detached' });
    await chatTab.waitFor();
    fixture.assertNoBrowserErrors();
  });
}, 120_000);

test('finds terminals that another browser started', async () => {
  await withChromiumFixture('mobile-terminal-discovery', async (fixture, markPhase) => {
    const { page, context, integration } = fixture;
    const chatId = integration.newChatId();
    const started = await integration.client.startDirectChat({
      chatId,
      content: 'shared terminal',
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(chatId, started.turnId);
    const other = await context.newPage();
    const views = [page, other].map((target) => {
      const navigation = target.getByRole('navigation', { name: 'Workspace navigation' });
      return {
        target,
        chatTab: navigation.getByRole('button', { name: 'Chat', exact: true }),
        terminalTab: navigation.getByRole('button', { name: 'Terminal', exact: true }),
        terminal: target.locator('[data-workspace-surface-id^="terminal:"]').filter({ visible: true }),
        async openFromMenu() {
          await target.locator('[data-mobile-current-chat-menu]').getByRole('button').click();
          await target.getByRole('menuitem', { name: 'Open Terminal', exact: true }).click();
          await this.terminal.waitFor();
          return this.terminal.getAttribute('data-workspace-surface-id');
        },
      };
    });
    const [phone, desktop] = views;
    for (const { target, chatTab } of views) {
      const listed = target.waitForResponse((response) =>
        response.request().method() === 'GET' && new URL(response.url()).pathname.endsWith('/terminals'));
      await target.setViewportSize({ width: 390, height: 844 });
      await target.goto(`${integration.garcon.baseUrl}/chat/${chatId}`, { waitUntil: 'domcontentloaded' });
      await chatTab.waitFor();
      await listed;
    }

    markPhase('reusing the terminal of the other browser from the chat menu');
    const first = await desktop!.openFromMenu();
    expect(await phone!.terminalTab.count()).toBe(0);
    expect(await phone!.openFromMenu()).toBe(first);

    markPhase('ending the shared terminal');
    await phone!.terminal.getByRole('button', { name: 'View actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Terminate', exact: true }).click();
    await page.getByRole('button', { name: 'Terminate', exact: true }).click();
    for (const { terminalTab, chatTab } of views) {
      await terminalTab.waitFor({ state: 'detached' });
      await chatTab.waitFor();
    }

    markPhase('showing the tab when the browser returns to the foreground');
    await desktop!.openFromMenu();
    expect(await phone!.terminalTab.count()).toBe(0);
    await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
    await phone!.terminalTab.waitFor();
    fixture.assertNoBrowserErrors();
  });
}, 120_000);

test('keeps mobile workspace commands reachable before selecting a chat', async () => {
  await withChromiumFixture('mobile-workspace-navigation-empty', async ({ page, integration }) => {
    await page.setViewportSize({ width: 320, height: 844 });
    await page.goto(integration.garcon.baseUrl, { waitUntil: 'domcontentloaded' });
    const navigation = page.getByRole('navigation', { name: 'Workspace navigation' });
    for (const [label, selector] of [
      ['Open Chat Map', '[data-chat-map-panel]'],
      ['Open Canvas', '[data-canvas-panel]'],
    ]) {
      await page.locator('[data-mobile-current-chat-menu]').getByRole('button').click();
      expect(await page.locator('[data-composer-shell]').isVisible()).toBe(false);
      expect(await page.getByRole('menuitem', { name: 'Share', exact: true }).count()).toBe(0);
      await page.getByRole('menuitem', { name: label, exact: true }).click();
      await page.locator(selector).waitFor({ state: 'visible' });
      await page.getByRole('button', { name: 'Close view', exact: true }).click();
      await navigation.waitFor({ state: 'visible' });
      expect(await page.locator('[data-composer-shell]').isVisible()).toBe(false);
    }
    await page.getByRole('button', { name: 'New Chat', exact: true }).click();
    await page.getByRole('textbox', { name: 'Project Path', exact: true }).waitFor();
  });
}, 120_000);

test('pads iPad standalone windows below the top inset without affecting Duo or phones', async () => {
  await withChromiumFixture('ipad-standalone-top-inset', async (fixture) => {
    const { page, integration } = fixture;
    let rewrittenStylesheets = 0;
    await page.route('**/*.css', async (route) => {
      const response = await route.fetch();
      const body = await response.text();
      if (body.includes('-webkit-touch-callout')) {
        rewrittenStylesheets += 1;
      }
      const patched = body
        .replaceAll('-webkit-touch-callout:none', 'display:block')
        .replaceAll('-webkit-touch-callout: none', 'display: block')
        .replaceAll('display-mode:standalone', 'display-mode:browser')
        .replaceAll('display-mode: standalone', 'display-mode: browser');
      await route.fulfill({ response, body: patched });
    });

    await page.setViewportSize({ width: 1180, height: 820 });
    await page.goto(integration.garcon.baseUrl, { waitUntil: 'domcontentloaded' });
    const shell = page.locator('.app-shell');
    const strip = page.locator('.app-standalone-top-inset');
    const titlebar = page.locator('[data-workspace-window-titlebar]').first();
    const desktopSidebar = page.locator('[data-workspace-chat-list]').first();
    await titlebar.waitFor({ state: 'visible' });
    expect(rewrittenStylesheets).toBeGreaterThan(0);

    expect(await shell.evaluate((el) => getComputedStyle(el).paddingTop)).toBe('4px');
    const stripBox = await strip.boundingBox();
    expect(stripBox).not.toBeNull();
    expect(stripBox!.y).toBe(0);
    expect(stripBox!.height).toBe(4);
    const titlebarBox = await titlebar.boundingBox();
    expect(titlebarBox!.y).toBeGreaterThanOrEqual(4);
    const sidebarBox = await desktopSidebar.boundingBox();
    expect(sidebarBox!.y).toBeGreaterThanOrEqual(4);

    const defaultRootFontSize = await page.evaluate(() =>
      Number.parseFloat(getComputedStyle(document.documentElement).fontSize),
    );
    expect(defaultRootFontSize).toBeCloseTo(16, 1);
    const defaultTitlebarHeight = titlebarBox!.height;

    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const appearanceDialog = page.getByRole('dialog', { name: 'Settings' });
    await appearanceDialog.getByRole('tab', { name: 'Appearance', exact: true }).click();
    await appearanceDialog.getByRole('combobox', { name: 'UI zoom', exact: true }).selectOption('85');
    await appearanceDialog
      .getByRole('combobox', { name: 'Display density', exact: true })
      .selectOption('compact');
    await appearanceDialog.getByRole('button', { name: 'Close', exact: true }).click();
    await appearanceDialog.waitFor({ state: 'detached' });

    const zoomedRootFontSize = await page.evaluate(() =>
      Number.parseFloat(getComputedStyle(document.documentElement).fontSize),
    );
    expect(zoomedRootFontSize).toBeCloseTo(13.6, 1);
    const compactSpacing = await page.evaluate(() =>
      getComputedStyle(document.documentElement).getPropertyValue('--spacing').trim(),
    );
    expect(compactSpacing.endsWith('rem')).toBe(true);
    expect(Number.parseFloat(compactSpacing)).toBeCloseTo(0.2125, 4);
    const scaledTitlebarBox = await titlebar.boundingBox();
    expect(scaledTitlebarBox!.height).toBeLessThan(defaultTitlebarHeight);

    await page.reload({ waitUntil: 'domcontentloaded' });
    await titlebar.waitFor({ state: 'visible' });
    expect(await page.evaluate(() => document.documentElement.getAttribute('data-ui-zoom'))).toBe(
      '85',
    );
    expect(
      await page.evaluate(() => document.documentElement.getAttribute('data-display-density')),
    ).toBe('compact');
    expect(
      await page.evaluate(() =>
        Number.parseFloat(getComputedStyle(document.documentElement).fontSize),
      ),
    ).toBeCloseTo(13.6, 1);

    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    await appearanceDialog.getByRole('tab', { name: 'Appearance', exact: true }).click();
    await appearanceDialog
      .getByRole('combobox', { name: 'UI zoom', exact: true })
      .selectOption('100');
    await appearanceDialog
      .getByRole('combobox', { name: 'Display density', exact: true })
      .selectOption('default');
    await appearanceDialog.getByRole('button', { name: 'Close', exact: true }).click();
    await appearanceDialog.waitFor({ state: 'detached' });

    await page.setViewportSize({ width: 744, height: 1133 });
    const navigation = page.getByRole('navigation', { name: 'Workspace navigation' });
    await navigation.waitFor({ state: 'visible' });
    expect(await shell.evaluate((el) => getComputedStyle(el).paddingTop)).toBe('4px');
    const miniStripBox = await strip.boundingBox();
    expect(miniStripBox).not.toBeNull();
    expect(miniStripBox!.height).toBe(4);
    const mobileMenuBox = await page.locator('[data-mobile-current-chat-menu]').boundingBox();
    expect(mobileMenuBox!.y).toBeGreaterThanOrEqual(4);

    await navigation.getByRole('button', { name: 'Menu', exact: true }).click();
    const drawer = page.getByRole('dialog', { name: 'Chats', exact: true });
    await drawer.waitFor({ state: 'visible' });
    expect(await drawer.evaluate((el) => getComputedStyle(el).paddingTop)).toBe('4px');
    const drawerFirstButtonBox = await drawer.getByRole('button').first().boundingBox();
    expect(drawerFirstButtonBox!.y).toBeGreaterThanOrEqual(4);

    await drawer.getByRole('button', { name: 'Search chats...', exact: true }).click();
    const searchDialog = page.locator('[data-search-dialog-content]');
    await searchDialog.waitFor({ state: 'visible' });
    await searchDialog.evaluate(async (element) => {
      await Promise.all(
        element.getAnimations().map((animation) => animation.finished.catch(() => undefined)),
      );
    });
    const searchBox = await searchDialog.boundingBox();
    expect(searchBox).not.toBeNull();
    expect(searchBox!.y).toBeGreaterThanOrEqual(3.5);
    expect(searchBox!.y + searchBox!.height).toBeLessThanOrEqual(1134);
    const searchInput = searchDialog.getByRole('textbox');
    const searchInputBox = await searchInput.boundingBox();
    expect(searchInputBox!.y).toBeGreaterThanOrEqual(4);
    const searchCloseButton = searchDialog.getByRole('button', { name: 'Close search', exact: true });
    const searchCloseBox = await searchCloseButton.boundingBox();
    expect(searchCloseBox!.y).toBeGreaterThanOrEqual(4);

    await searchInput.focus();
    await page.evaluate(() => {
      Object.defineProperties(window.visualViewport!, {
        height: { configurable: true, value: 1078 },
        offsetTop: { configurable: true, value: 55 },
        scale: { configurable: true, value: 1 },
      });
      window.visualViewport!.dispatchEvent(new Event('resize'));
    });
    await page.waitForFunction(() => document.documentElement.style.getPropertyValue('--app-height') === '1078px');
    const searchShortcutsBox = await searchDialog.boundingBox();
    expect(searchShortcutsBox!.y).toBeGreaterThanOrEqual(58.5);
    expect(searchShortcutsBox!.y + searchShortcutsBox!.height).toBeLessThanOrEqual(1134);
    await page.evaluate(() => {
      const vv = window.visualViewport as unknown as Record<string, unknown>;
      delete vv.height;
      delete vv.offsetTop;
      delete vv.scale;
      window.visualViewport!.dispatchEvent(new Event('resize'));
    });
    await searchCloseButton.click();
    await searchDialog.waitFor({ state: 'detached' });
    if (await drawer.isVisible()) {
      await page.keyboard.press('Escape');
      await drawer.waitFor({ state: 'detached' });
    }

    await page.setViewportSize({ width: 951, height: 620 });
    await titlebar.waitFor({ state: 'visible' });
    expect(await shell.evaluate((el) => getComputedStyle(el).paddingTop)).toBe('0px');
    expect(await strip.evaluate((el) => getComputedStyle(el).display)).toBe('none');
    const duoTitlebarBox = await titlebar.boundingBox();
    expect(duoTitlebarBox!.y).toBe(0);

    await page.setViewportSize({ width: 390, height: 844 });
    await navigation.waitFor({ state: 'visible' });
    expect(await shell.evaluate((el) => getComputedStyle(el).paddingTop)).toBe('0px');
    expect(await strip.evaluate((el) => getComputedStyle(el).display)).toBe('none');

    fixture.assertNoBrowserErrors();
  });
}, 120_000);

test('keeps sidebar and tab drags working under coarse pointers while composer is focused', async () => {
  await withChromiumFixture('coarse-pointer-focused-drag', async (fixture) => {
    const { page, context, integration } = fixture;
    await context.addInitScript(() => {
      const originalMatchMedia = window.matchMedia.bind(window);
      window.matchMedia = ((query: string) => {
        if (query === '(pointer: coarse)') {
          return {
            matches: true,
            media: query,
            onchange: null,
            addListener() {},
            removeListener() {},
            addEventListener() {},
            removeEventListener() {},
            dispatchEvent: () => false,
          } as MediaQueryList;
        }
        return originalMatchMedia(query);
      }) as typeof window.matchMedia;
    });

    const firstChatId = integration.newChatId();
    const secondChatId = integration.newChatId();
    const firstTurn = await integration.client.startDirectChat({
      chatId: firstChatId,
      content: 'Coarse drag first chat',
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(firstChatId, firstTurn.turnId);
    const secondTurn = await integration.client.startDirectChat({
      chatId: secondChatId,
      content: 'Coarse drag second chat',
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(secondChatId, secondTurn.turnId);

    await page.setViewportSize({ width: 1180, height: 820 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${firstChatId}`, {
      waitUntil: 'domcontentloaded',
    });

    const composer = page.locator('[data-composer-plain-input]');
    await composer.waitFor({ state: 'visible' });
    await composer.focus();
    await page.waitForFunction(() => document.activeElement?.matches('[data-composer-plain-input]'));

    await page.evaluate(() => {
      const record = {
        sidebarDragStarts: 0,
        tabDragStarts: 0,
        sidebarClickRetainedFocus: [] as boolean[],
        tabClickRetainedFocus: [] as boolean[],
      };
      (window as unknown as Record<string, unknown>).__coarseDragRecord = record;
      document.addEventListener(
        'dragstart',
        (event) => {
          const target = event.target;
          if (!(target instanceof Element)) return;
          if (target.closest('[data-workspace-chat-list]')) record.sidebarDragStarts += 1;
          if (target.closest('[role="tab"]')) record.tabDragStarts += 1;
        },
        true,
      );
      window.addEventListener('click', (event) => {
        const target = event.target;
        if (!(target instanceof Element)) return;
        const retained = Boolean(document.activeElement?.matches('[data-composer-plain-input]'));
        if (target.closest('[data-workspace-chat-list] [data-sidebar-virtual-row]')) {
          record.sidebarClickRetainedFocus.push(retained);
        }
        if (target.closest('[data-workspace-window-titlebar] [role="tab"]')) {
          record.tabClickRetainedFocus.push(retained);
        }
      });
    });

    const secondRow = page.locator(`[data-sidebar-virtual-row="${secondChatId}"][draggable="true"]`).first();
    await secondRow.waitFor({ state: 'visible' });
    const rowBox = (await secondRow.boundingBox())!;
    await page.mouse.move(rowBox.x + rowBox.width / 2, rowBox.y + rowBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(rowBox.x + rowBox.width / 2 + 120, rowBox.y + rowBox.height / 2 + 20, {
      steps: 8,
    });
    await page.mouse.up();

    const sidebarStarts = await page.evaluate(
      () => ((window as unknown as Record<string, { sidebarDragStarts: number }>).__coarseDragRecord).sidebarDragStarts,
    );
    expect(sidebarStarts).toBeGreaterThan(0);

    await composer.focus();
    await page.waitForFunction(() => document.activeElement?.matches('[data-composer-plain-input]'));
    await secondRow.click();
    await page.waitForURL(new RegExp(`/chat/${secondChatId}$`));
    await page.waitForFunction(() => document.activeElement?.matches('[data-composer-plain-input]'));
    const sidebarClickRetainedFocus = await page.evaluate(
      () =>
        (
          (window as unknown as Record<string, { sidebarClickRetainedFocus: boolean[] }>)
            .__coarseDragRecord
        ).sidebarClickRetainedFocus,
    );
    expect(sidebarClickRetainedFocus).toEqual([true]);

    const chatTab = page
      .locator('[data-workspace-window-titlebar] [role="tab"][aria-selected="true"][draggable="true"]')
      .first();
    await chatTab.waitFor({ state: 'visible' });
    await composer.focus();
    await page.waitForFunction(() => document.activeElement?.matches('[data-composer-plain-input]'));
    await chatTab.click();
    const tabClickRetainedFocus = await page.evaluate(
      () =>
        (
          (window as unknown as Record<string, { tabClickRetainedFocus: boolean[] }>)
            .__coarseDragRecord
        ).tabClickRetainedFocus,
    );
    expect(tabClickRetainedFocus).toEqual([true]);

    await composer.focus();
    await page.waitForFunction(() => document.activeElement?.matches('[data-composer-plain-input]'));

    const tabBox = (await chatTab.boundingBox())!;
    await page.mouse.move(tabBox.x + tabBox.width / 2, tabBox.y + tabBox.height / 2);
    await page.mouse.down();
    await page.mouse.move(tabBox.x + tabBox.width / 2 + 80, tabBox.y + tabBox.height / 2 + 10, {
      steps: 8,
    });
    await page.mouse.up();

    const tabStarts = await page.evaluate(
      () => ((window as unknown as Record<string, { tabDragStarts: number }>).__coarseDragRecord).tabDragStarts,
    );
    expect(tabStarts).toBeGreaterThan(0);

    fixture.assertNoBrowserErrors();
  });
}, 120_000);

import type { Page } from 'playwright';
import { expect } from 'playwright/test';
import type { IntegrationFixture } from './integration-fixture.js';
import { openWorkspace } from './workflow-browser.js';

const HELD_STYLESHEET_PATH = '/__garcon-held-stylesheet.css';
const WINDOW_ERRORS_KEY = '__garconWindowErrors';
const INLINE_ADD_ACTION_ROOM_PX = 150;
const FRAMES_WITH_HELD_STYLESHEET = 3;

function recordWindowErrors(key: string): void {
  const errors: string[] = [];
  Object.defineProperty(window, key, { value: errors });
  window.addEventListener('error', event => errors.push(String(event.message)), true);
}

async function animationFrames(page: Page, count: number): Promise<void> {
  await page.evaluate(total => new Promise<void>(resolve => {
    let remaining = total;
    const step = () => {
      remaining -= 1;
      if (remaining <= 0) resolve();
      else requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  }), count);
}

export async function adaptTitlebarControlsWhileStylesheetLoads(
  page: Page,
  integration: IntegrationFixture,
): Promise<readonly string[]> {
  await page.addInitScript(recordWindowErrors, WINDOW_ERRORS_KEY);
  let releaseStylesheet = () => {};
  const stylesheetReleased = new Promise<void>(resolve => {
    releaseStylesheet = resolve;
  });
  await page.route(`**${HELD_STYLESHEET_PATH}`, async route => {
    await stylesheetReleased;
    await route.fulfill({ contentType: 'text/css', body: '' });
  });
  try {
    await openWorkspace(page, integration);
    const windowId = await page.locator('[data-workspace-window-current="true"]').getAttribute('data-workspace-window-id');
    if (!windowId) throw new Error('The workspace has no current window.');
    const titlebar = page.locator(`[data-workspace-window-titlebar="${windowId}"]`);
    const tabViewport = titlebar.locator('[data-workspace-window-tabs]');
    const overflowTrigger = titlebar.locator('[data-workspace-window-add-trigger]');
    await expect(tabViewport).toHaveAttribute('data-workspace-tab-label-mode', 'full');
    await expect(overflowTrigger).toHaveCount(0);

    await page.evaluate(href => {
      const link = document.createElement('link');
      link.rel = 'stylesheet';
      link.href = href;
      document.head.append(link);
    }, HELD_STYLESHEET_PATH);
    await titlebar.evaluate((header, room) => {
      const element = header as HTMLElement;
      const viewport = element.querySelector<HTMLElement>('[data-workspace-window-tabs]');
      const addControls = element.querySelector<HTMLElement>('[data-workspace-window-add-controls]');
      const tabs = Array.from(element.querySelectorAll<HTMLElement>('[data-window-tab-measure-id]'));
      if (!viewport || !addControls || tabs.length === 0) throw new Error('The title bar is not measurable.');
      const gap = Number.parseFloat(getComputedStyle(viewport).columnGap);
      const naturalTabsWidth = tabs.reduce(
        (width, tab, index) => width + tab.getBoundingClientRect().width + (index > 0 ? gap : 0),
        0,
      );
      const fixedWidth = element.getBoundingClientRect().width
        - viewport.getBoundingClientRect().width
        - addControls.getBoundingClientRect().width;
      element.style.width = `${Math.ceil(fixedWidth + naturalTabsWidth + room)}px`;
    }, INLINE_ADD_ACTION_ROOM_PX);
    await page.waitForFunction(
      selector => document.querySelector(selector) !== null,
      `[data-workspace-window-titlebar="${windowId}"] [data-workspace-window-add-trigger]`,
      { polling: 'raf' },
    );
    await animationFrames(page, FRAMES_WITH_HELD_STYLESHEET);
    releaseStylesheet();

    await expect(overflowTrigger).toBeVisible();
    await expect(tabViewport).toHaveAttribute('data-workspace-tab-label-mode', 'full');
    expect(await tabViewport.evaluate(element => element.scrollWidth <= element.clientWidth)).toBe(true);
    return await page.evaluate(key => [...(window as unknown as Record<string, string[]>)[key] ?? []], WINDOW_ERRORS_KEY);
  } finally {
    releaseStylesheet();
    await page.unrouteAll({ behavior: 'ignoreErrors' });
  }
}

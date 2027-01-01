import { addLibraryPrompt } from '../../support/library-prompt.js';
import { openComposerSnippets } from '../../support/composer-actions.js';
import { describe, expect, test } from 'bun:test';
import type { CDPSession, Locator, Page } from 'playwright';
import { withChromiumFixture } from '../../support/chromium-fixture.js';

interface ViewportScenario {
  name: string;
  width: number;
  height: number;
  touch: boolean;
}

const scenarios: ViewportScenario[] = [
  { name: 'desktop', width: 1_440, height: 900, touch: false },
  { name: 'mobile portrait', width: 390, height: 844, touch: true },
  { name: 'mobile keyboard', width: 390, height: 390, touch: true },
  { name: 'mobile landscape', width: 844, height: 390, touch: true },
  { name: 'narrow mobile', width: 320, height: 568, touch: true },
];

async function setViewport(page: Page, cdp: CDPSession, scenario: ViewportScenario): Promise<void> {
  if (scenario.touch) {
    await cdp.send('Emulation.setTouchEmulationEnabled', {
      enabled: true,
      maxTouchPoints: 1,
    });
  }
  await page.setViewportSize({ width: scenario.width, height: scenario.height });
  expect(await page.evaluate(() => matchMedia('(pointer: fine)').matches)).toBe(!scenario.touch);
}

async function openNewChat(page: Page, projectPath: string): Promise<Locator> {
  await page.getByRole('button', { name: 'New Chat', exact: true }).first().click();
  const composer = page.getByPlaceholder('How can I help you today?');
  const dialog = page.locator('[role="dialog"]').filter({ has: composer });
  await dialog.waitFor();
  await dialog.getByRole('textbox', { name: 'Project Path' }).fill(projectPath);
  const pathOverlay = page.locator('[data-slot="directory-browser-dismiss"]');
  if (await pathOverlay.isVisible()) {
    await pathOverlay.click({ position: { x: 4, y: 4 } });
  }
  return dialog;
}

async function openSnippetPalette(page: Page, newChat: Locator): Promise<Locator> {
  const directoryBrowser = page.locator('[data-slot="directory-browser"]');
  if (await directoryBrowser.isVisible()) {
    const dismiss = page.locator('[data-slot="directory-browser-dismiss"]');
    if (await dismiss.isVisible()) {
      await dismiss.evaluate((element) => (element as HTMLButtonElement).click());
    } else {
      await directoryBrowser.getByRole('button', { name: 'Cancel', exact: true }).click();
    }
    await directoryBrowser.waitFor({ state: 'detached' });
  }
  await openComposerSnippets(page, newChat);
  const palette = page.getByRole('dialog', { name: 'Add to message' });
  await palette.waitFor();
  return palette;
}

async function dialogLayout(dialog: Locator, step: 'list' | 'arguments') {
  return dialog.evaluate((root, mode) => {
    const header = root.querySelector('[data-slot="dialog-header"]');
    const list = mode === 'list';
    const body = root.querySelector(list ? '[role="listbox"]' : 'form > .overflow-y-auto');
    const field = root.querySelector(list ? 'input[type="search"]' : 'textarea');
    const footer = root.querySelector(list ? ':scope > div:last-of-type' : 'form > div:last-child');
    if (!header || !footer || !body || !field) throw new Error('Missing dialog layout element.');
    const rect = root.getBoundingClientRect();
    const headerRect = header.getBoundingClientRect();
    const bodyRect = body.getBoundingClientRect();
    const footerRect = footer.getBoundingClientRect();
    return {
      rect: {
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
        left: rect.left,
        width: rect.width,
        height: rect.height,
      },
      headerBottom: headerRect.bottom,
      bodyTop: bodyRect.top,
      bodyBottom: bodyRect.bottom,
      footerTop: footerRect.top,
      footerBottom: footerRect.bottom,
      bodyOverflowY: getComputedStyle(body).overflowY,
      dialogOverflow: getComputedStyle(root).overflow,
      fieldFontSize: getComputedStyle(field).fontSize,
      documentOverflow: document.documentElement.scrollWidth - innerWidth,
    };
  }, step);
}

function expectContainedLayout(
  layout: Awaited<ReturnType<typeof dialogLayout>>,
  scenario: ViewportScenario,
): void {
  expect(layout.rect.top).toBeGreaterThanOrEqual(-1);
  expect(layout.rect.left).toBeGreaterThanOrEqual(-1);
  expect(layout.rect.right).toBeLessThanOrEqual(scenario.width + 1);
  expect(layout.rect.bottom).toBeLessThanOrEqual(scenario.height + 1);
  expect(layout.headerBottom).toBeLessThanOrEqual(layout.bodyTop + 1);
  expect(layout.bodyBottom).toBeLessThanOrEqual(layout.footerTop + 1);
  expect(layout.footerBottom).toBeLessThanOrEqual(layout.rect.bottom + 1);
  expect(layout.bodyOverflowY).toBe('auto');
  expect(layout.dialogOverflow).toBe('hidden');
  expect(layout.documentOverflow).toBeLessThanOrEqual(1);
}

describe('snippet default argument layouts', () => {
  test('keeps the argument editor usable across desktop and mobile', async () => {
    await withChromiumFixture('snippet-default-arguments-layout', async (fixture, markPhase) => {
      const savedDefault = Array.from(
        { length: 8 },
        (_, index) => `default line ${String(index + 1)} $&`,
      ).join('\n');
      await addLibraryPrompt(fixture.integration.client, 'review', 'Review {{arguments}} in {{project_path}}', savedDefault);
      const cdp = await fixture.context.newCDPSession(fixture.page);
      for (const scenario of scenarios) {
        markPhase(`checking ${scenario.name} snippet dialogs`);
        await setViewport(fixture.page, cdp, scenario);
        const response = await fixture.page.goto(fixture.integration.garcon.baseUrl);
        if (!response?.ok())
          throw new Error(`SPA navigation failed with ${String(response?.status())}.`);
        await fixture.page.getByRole('button', { name: 'New Chat', exact: true }).first().waitFor();
        const newChat = await openNewChat(fixture.page, fixture.integration.dirs.project);

        const palette = await openSnippetPalette(fixture.page, newChat);
        const listLayout = await dialogLayout(palette, 'list');
        expectContainedLayout(listLayout, scenario);
        expect(listLayout.fieldFontSize).toBe(scenario.touch ? '16px' : '14px');
        await palette.getByRole('option', { name: /^(?:Prompt|Script) review/ }).click();
        const argumentsDialog = fixture.page.getByRole('dialog', {
          name: 'review',
        });
        await argumentsDialog.waitFor();
        await fixture.page.waitForFunction((expected) => {
          const field = [...document.querySelectorAll<HTMLTextAreaElement>('textarea')].find(
            (element) => element.labels?.[0]?.textContent?.trim() === 'Arguments',
          );
          return (
            field?.value === expected &&
            document.activeElement === field &&
            field.selectionStart === 0 &&
            field.selectionEnd === expected.length
          );
        }, savedDefault);
        expect(await argumentsDialog.locator('[data-slot="composer-arguments-preview"]').textContent()).toBe(
          `Review ${savedDefault} in {{project_path}}`,
        );
        const argumentsLayout = await dialogLayout(argumentsDialog, 'arguments');
        expectContainedLayout(argumentsLayout, scenario);
        expect(argumentsLayout.fieldFontSize).toBe(scenario.touch ? '16px' : '14px');
        expect(argumentsLayout.rect.width).toBeLessThanOrEqual(
          Math.min(512, scenario.width - (scenario.touch ? 8 : 0)) + 1,
        );
        await argumentsDialog.getByRole('button', { name: 'Close' }).click();
      }
      fixture.assertNoBrowserErrors();
    });
  });
});

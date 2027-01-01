import { expect } from 'bun:test';
import type { CDPSession, Locator, Page } from 'playwright';

export interface ViewportScenario {
  name: string;
  width: number;
  height: number;
  touch: boolean;
}

export async function setViewport(page: Page, cdp: CDPSession, scenario: ViewportScenario): Promise<void> {
  if (scenario.touch) {
    await cdp.send('Emulation.setTouchEmulationEnabled', {
      enabled: true,
      maxTouchPoints: 1,
    });
  }
  await page.setViewportSize({
    width: scenario.width,
    height: scenario.height,
  });
  expect(await page.evaluate(() => matchMedia('(pointer: fine)').matches)).toBe(!scenario.touch);
}

export async function waitForDialogAnimations(dialog: Locator): Promise<void> {
  await dialog.evaluate(async (element) => {
    await Promise.all(
      element
        .getAnimations({ subtree: true })
        .filter(animation => animation.effect?.getTiming().iterations !== Infinity)
        .map((animation) => animation.finished.catch(() => undefined)),
    );
  });
}

export async function openPreambles(
  page: Page,
  baseUrl: string,
): Promise<{
  trigger: Locator;
  dialog: Locator;
}> {
  const response = await page.goto(baseUrl);
  if (!response?.ok()) throw new Error(`SPA navigation failed with ${String(response?.status())}.`);
  const trigger = page.getByRole('button', { name: 'More actions' }).first();
  if (await page.evaluate(() => matchMedia('(max-width: 768px)').matches)) {
    await page.getByRole('button', { name: 'Menu', exact: true }).click();
  }
  await trigger.click();
  await page.getByRole('menuitem', { name: 'Prompts & scripts', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Prompts & scripts', exact: true });
  await dialog.waitFor();
  await waitForDialogAnimations(dialog);
  return { trigger, dialog };
}

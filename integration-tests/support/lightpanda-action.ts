import { type Page, ProtocolError } from 'puppeteer-core';

export async function clickOnNextFrame(page: Page, selector: string): Promise<void> {
  await page.evaluate((selector) => {
    const target = document.querySelector<HTMLElement>(selector);
    if (!target || target.matches(':disabled, [aria-disabled="true"]')) {
      throw new Error(`Missing or disabled click target: ${selector}`);
    }
    requestAnimationFrame(() => target.click());
  }, selector);
}

export async function performLightpandaAction(
  action: () => Promise<unknown>,
  confirm: () => Promise<unknown>,
): Promise<void> {
  try {
    await action();
  } catch (error) {
    if (!(error instanceof ProtocolError) || error.originalMessage !== 'Promise was collected') throw error;
  }
  await confirm();
}

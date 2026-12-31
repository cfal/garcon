import type { Locator, Page } from 'playwright';
import { expect as browserExpect } from 'playwright/test';

export async function setViewportAndFit(
  page: Page,
  target: Locator,
  size: { width: number; height: number },
): Promise<void> {
  await page.setViewportSize(size);
  await browserExpect.poll(() => target.evaluate((element, width) => {
    const bounds = element.getBoundingClientRect();
    return window.innerWidth === width
      && bounds.left >= -1
      && bounds.right <= width + 1
      && element.scrollWidth <= element.clientWidth;
  }, size.width)).toBe(true);
}

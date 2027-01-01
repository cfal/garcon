import type { E2eFixture } from './e2e-fixture.js';
import type { SpaDriver } from './spa-driver.js';

export async function openPreambleMenu(fixture: E2eFixture, selector: string): Promise<void> {
  await fixture.page.waitForSelector(selector + ':not(:disabled)');
  await fixture.page.$eval(selector, element => {
    element.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
  });
  await fixture.page.waitForSelector('[role="menuitem"]');
}

export async function newMarkdownPreamble(
  fixture: E2eFixture,
  app: SpaDriver,
  title: string,
  content: string,
): Promise<void> {
  await openPreambleMenu(fixture, '#new-preamble');
  await app.waitForMenuItemEnabled('Text snippet');
  await app.clickMenuItem('Text snippet');
  await app.fill('#preamble-title', title);
  await pasteEditorText(fixture, '[role="dialog"] .cm-content', content);
  await app.waitForButtonEnabled('Save');
}

export async function openPreambleSettings(fixture: E2eFixture): Promise<void> {
  await fixture.page.evaluate(() => {
    const tab = [...document.querySelectorAll<HTMLElement>('[role="tab"]')]
      .find(element => element.textContent?.trim() === 'Settings');
    tab?.focus();
  });
  await fixture.page.waitForSelector('#preamble-enabled');
  await fixture.page.$eval('#preamble-enabled', element => {
    if (element.getAttribute('aria-checked') !== 'true') (element as HTMLElement).click();
  });
  await fixture.page.waitForSelector('input[name="preamble-scope"]');
}

export async function savePreamble(app: SpaDriver): Promise<void> {
  await app.waitForButtonEnabled('Save');
  await app.clickButton('Save');
  await app.waitForText('Saved');
  await app.clickButton('Back to snippets');
}

export async function pasteEditorText(fixture: E2eFixture, selector: string, content: string): Promise<void> {
  await fixture.page.waitForSelector(selector);
  await fixture.page.$eval(selector, (element, text) => {
    (element as HTMLElement).focus();
    const paste = new Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(paste, 'clipboardData', {
      value: { files: [], getData: (type: string) => type === 'text/plain' ? text : '' },
    });
    element.dispatchEvent(paste);
  }, content);
}

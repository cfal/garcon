import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import type { Locator, Page } from 'playwright';
import {
  parseTerminalStreamClientMessage,
  parseTerminalStreamServerMessage,
  type TerminalStreamClientMessage,
  type TerminalStreamServerMessage,
} from '../../../contract/terminal.js';
import { authenticateChromiumContext, withChromiumFixture } from '../../support/chromium-fixture.js';
import { clickWorkspaceWindowAddAction } from '../../support/chromium-workspace.js';
import { seedLocalSettings } from '../../support/local-settings-seed.js';

type PageScope = typeof globalThis & {
  __garconClipboardEvents: { copy: number; paste: number };
  __garconSystemCopies: boolean[];
};

type RecorderStart = 'Enter' | 'Space' | 'tap';

async function openShortcutSettings(page: Page): Promise<Locator> {
  await page.keyboard.press('Control+,');
  const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
  await settings.getByRole('tab', { name: 'Shortcuts', exact: true }).click();
  return settings;
}

async function expectFocused(locator: Locator): Promise<void> {
  await browserExpect.poll(() => locator.evaluate((element) => element === document.activeElement)).toBe(true);
}

async function assignShortcut(
  page: Page,
  settings: Locator,
  command: string,
  chord: string,
  keys: string[],
  start: RecorderStart,
): Promise<void> {
  const group = settings.getByRole('group', { name: command, exact: true });
  const change = group.getByRole('button', { name: `Change shortcut for ${command}`, exact: true });
  await change.scrollIntoViewIfNeeded();
  if (start === 'tap') {
    const other = settings.getByRole('combobox', { name: 'Send key (mobile layout)' });
    await other.focus();
    await expectFocused(other);
    await change.tap();
  } else {
    await change.focus();
    await page.keyboard.press(start);
  }
  await expectFocused(change);
  await browserExpect(change).toHaveText('Press shortcut');
  await page.keyboard.press(chord);
  await browserExpect(change.locator('kbd')).toHaveText(keys);
  await browserExpect(group).toContainText('Custom');
}

test('Copy and Paste shortcuts copy from the chat and paste into the composer and terminal exactly once', async () => {
  await withChromiumFixture('copy-paste-shortcuts', async ({ page, context, browser, integration, watchBrowserErrors, assertNoBrowserErrors }) => {
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
    const sent: TerminalStreamClientMessage[] = [];
    const received: TerminalStreamServerMessage[] = [];
    page.on('websocket', socket => {
      socket.on('framesent', frame => {
        const parsed = parseTerminalStreamClientMessage(JSON.parse(String(frame.payload)));
        if (parsed) sent.push(parsed);
      });
      socket.on('framereceived', frame => {
        const parsed = parseTerminalStreamServerMessage(JSON.parse(String(frame.payload)));
        if (parsed) received.push(parsed);
      });
    });
    const chatId = integration.newChatId();
    const started = await integration.client.startDirectChat({
      chatId,
      content: 'Copy paste shortcut fixture',
      projectPath: integration.dirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(chatId, started.turnId);
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    const composer = page.locator('[data-composer] textarea');
    await browserExpect(composer).toBeVisible();

    const settings = await openShortcutSettings(page);
    for (const command of ['Copy', 'Paste']) {
      await browserExpect(settings.getByRole('group', { name: command, exact: true }))
        .toHaveText(new RegExp(`^\\s*${command}\\s*Unassigned\\s*Remove\\s*Reset\\s*$`));
    }
    await assignShortcut(page, settings, 'Copy', 'Alt+C', ['Alt', 'C'], 'Enter');
    await assignShortcut(page, settings, 'Paste', 'Alt+V', ['Alt', 'V'], 'Space');
    await settings.getByRole('button', { name: 'Close', exact: true }).click();
    await page.evaluate(() => {
      const scope = globalThis as PageScope;
      scope.__garconClipboardEvents = { copy: 0, paste: 0 };
      scope.__garconSystemCopies = [];
      document.addEventListener('copy', () => { scope.__garconClipboardEvents.copy += 1; }, true);
      document.addEventListener('paste', () => { scope.__garconClipboardEvents.paste += 1; }, true);
      window.addEventListener('keydown', (event) => {
        if (event.ctrlKey && !event.altKey && event.key.toLowerCase() === 'c') {
          scope.__garconSystemCopies.push(event.defaultPrevented);
        }
      });
    });
    const clipboardEvents = () => page.evaluate(() => ({ ...(globalThis as PageScope).__garconClipboardEvents }));

    const message = page.locator('[data-chat-feed-content] [data-chat-message-type="user-message"]');
    await browserExpect(message).toContainText('Copy paste shortcut fixture');
    const selectMessage = () => message.evaluate((element) => {
      (document.activeElement as HTMLElement | null)?.blur();
      const range = document.createRange();
      range.selectNodeContents(element);
      const selection = window.getSelection()!;
      selection.removeAllRanges();
      selection.addRange(range);
      return selection.toString();
    });
    const copied = await selectMessage();
    expect(copied).toContain('Copy paste shortcut fixture');
    await page.evaluate(() => navigator.clipboard.writeText('stale clipboard text'));
    await page.keyboard.press('Alt+C');
    await browserExpect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(copied);
    expect(await clipboardEvents()).toEqual({ copy: 1, paste: 0 });

    await composer.focus();
    await page.keyboard.press('Alt+V');
    await browserExpect(composer).toHaveValue(copied);
    expect(await clipboardEvents()).toEqual({ copy: 1, paste: 1 });

    const reopened = await openShortcutSettings(page);
    await assignShortcut(page, reopened, 'Copy', 'Control+C', ['Ctrl', 'C'], 'Enter');
    await reopened.getByRole('button', { name: 'Close', exact: true }).click();
    await page.evaluate(() => { (globalThis as PageScope).__garconSystemCopies = []; });
    expect(await selectMessage()).toBe(copied);
    await page.evaluate(() => navigator.clipboard.writeText('stale clipboard text'));
    await page.keyboard.press('Control+C');
    await browserExpect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(copied);
    expect(await page.evaluate(() => (globalThis as PageScope).__garconSystemCopies)).toEqual([false]);
    expect(await clipboardEvents()).toEqual({ copy: 2, paste: 1 });

    await clickWorkspaceWindowAddAction(page, 'New Terminal');
    const terminal = page.locator('.xterm');
    const terminalInput = page.locator('.xterm-helper-textarea');
    await browserExpect(terminal).toBeVisible();
    await browserExpect.poll(
      () => received.some(message => message.type === 'terminal-attached'),
      { timeout: 15_000 },
    ).toBe(true);
    await terminalInput.focus();
    await page.keyboard.type("printf '\\033[?2004h'; printf 'paste-%s\\n' ready");
    await page.keyboard.press('Enter');
    await browserExpect(terminal).toContainText('paste-ready', { timeout: 15_000 });
    await terminalInput.focus();
    sent.length = 0;
    const inputs = () => sent.filter(message => message.type === 'terminal-input').map(message => message.data);
    const bracketedPaste = `\x1b[200~${copied.replace(/\r?\n/g, '\r')}\x1b[201~`;

    await page.keyboard.press('Alt+V');
    await browserExpect.poll(() => inputs().includes(bracketedPaste), { timeout: 15_000 }).toBe(true);
    await page.keyboard.type('x');
    await browserExpect.poll(() => inputs().includes('x'), { timeout: 15_000 }).toBe(true);
    expect(inputs().slice(0, inputs().indexOf('x') + 1)).toEqual([bracketedPaste, 'x']);
    expect(await clipboardEvents()).toEqual({ copy: 2, paste: 2 });

    const touch = await browser.newContext({
      viewport: { width: 1366, height: 1024 }, hasTouch: true, serviceWorkers: 'block',
    });
    watchBrowserErrors(touch);
    try {
      await authenticateChromiumContext(touch, integration);
      await touch.addInitScript(seedLocalSettings, { allowDirectChats: true });
      const touchPage = await touch.newPage();
      await touchPage.goto(integration.garcon.baseUrl);
      await browserExpect(touchPage.getByRole('button', { name: 'New Chat', exact: true }).first()).toBeVisible();
      await assignShortcut(touchPage, await openShortcutSettings(touchPage), 'Copy', 'Alt+C', ['Alt', 'C'], 'tap');
    } finally {
      await touch.close();
    }
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' } });
});

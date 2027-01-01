import { expect, test } from 'bun:test';
import { expect as browserExpect } from 'playwright/test';
import type { Locator, Page } from 'playwright';
import {
  parseTerminalStreamClientMessage,
  type TerminalStreamClientMessage,
} from '../../../contract/terminal.js';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import { clickWorkspaceWindowAddAction } from '../../support/chromium-workspace.js';

type ClipboardEventScope = typeof globalThis & { __garconClipboardEvents: { copy: number; paste: number } };

async function openShortcutSettings(page: Page): Promise<Locator> {
  await page.keyboard.press('Control+,');
  const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
  await settings.getByRole('tab', { name: 'Shortcuts', exact: true }).click();
  return settings;
}

async function assignShortcut(settings: Locator, command: string, chord: string): Promise<void> {
  const group = settings.getByRole('group', { name: command, exact: true });
  const change = group.getByRole('button', { name: `Change shortcut for ${command}`, exact: true });
  await change.click();
  await change.press(chord);
  await browserExpect(group).toContainText('Custom');
}

test('Copy and Paste shortcuts copy from the chat and paste into the composer and terminal exactly once', async () => {
  await withChromiumFixture('copy-paste-shortcuts', async ({ page, context, integration, assertNoBrowserErrors }) => {
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
    const sent: TerminalStreamClientMessage[] = [];
    page.on('websocket', socket => socket.on('framesent', frame => {
      const parsed = parseTerminalStreamClientMessage(JSON.parse(String(frame.payload)));
      if (parsed) sent.push(parsed);
    }));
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
    await assignShortcut(settings, 'Copy', 'Alt+C');
    await assignShortcut(settings, 'Paste', 'Alt+V');
    await settings.getByRole('button', { name: 'Close', exact: true }).click();
    await page.evaluate(() => {
      const counts = { copy: 0, paste: 0 };
      (globalThis as ClipboardEventScope).__garconClipboardEvents = counts;
      document.addEventListener('copy', () => { counts.copy += 1; }, true);
      document.addEventListener('paste', () => { counts.paste += 1; }, true);
    });
    const clipboardEvents = () =>
      page.evaluate(() => ({ ...(globalThis as ClipboardEventScope).__garconClipboardEvents }));

    const message = page.locator('[data-chat-feed-content] [data-chat-message-type="user-message"]');
    await browserExpect(message).toContainText('Copy paste shortcut fixture');
    const copied = await message.evaluate((element) => {
      (document.activeElement as HTMLElement | null)?.blur();
      const range = document.createRange();
      range.selectNodeContents(element);
      const selection = window.getSelection()!;
      selection.removeAllRanges();
      selection.addRange(range);
      return selection.toString();
    });
    expect(copied).toContain('Copy paste shortcut fixture');
    await page.evaluate(() => navigator.clipboard.writeText('stale clipboard text'));
    await page.keyboard.press('Alt+C');
    await browserExpect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(copied);
    expect(await clipboardEvents()).toEqual({ copy: 1, paste: 0 });

    await composer.focus();
    await page.keyboard.press('Alt+V');
    await browserExpect(composer).toHaveValue(copied);
    expect(await clipboardEvents()).toEqual({ copy: 1, paste: 1 });

    await clickWorkspaceWindowAddAction(page, 'New Terminal');
    const terminal = page.locator('.xterm');
    const terminalInput = page.locator('.xterm-helper-textarea');
    await browserExpect(terminal).toBeVisible();
    await terminalInput.focus();
    await page.keyboard.type("printf '\\033[?2004h'; printf 'paste-%s\\n' ready");
    await page.keyboard.press('Enter');
    await browserExpect(terminal).toContainText('paste-ready', { timeout: 15_000 });
    await terminalInput.focus();
    sent.length = 0;
    const inputs = () => sent.filter(message => message.type === 'terminal-input');
    const terminalPastes = () =>
      inputs().filter(message => message.data.startsWith('\x1b[200~')).map(message => message.data);
    const bracketedPaste = [`\x1b[200~${copied.replace(/\r?\n/g, '\r')}\x1b[201~`];

    await page.keyboard.press('Alt+V');
    await browserExpect.poll(terminalPastes, { timeout: 15_000 }).toEqual(bracketedPaste);
    await page.keyboard.type('x');
    await browserExpect.poll(() => inputs().some(message => message.data === 'x'), { timeout: 15_000 }).toBe(true);
    expect(terminalPastes()).toEqual(bracketedPaste);
    expect(await clipboardEvents()).toEqual({ copy: 1, paste: 2 });
    assertNoBrowserErrors();
  }, undefined, { serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh' } });
});

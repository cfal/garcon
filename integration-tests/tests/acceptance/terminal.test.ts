import { serveLocalTerminalFonts } from '../../support/local-terminal-fonts.js';
import { parseTerminalStreamServerMessage } from '../../../contract/terminal.js';
import { expect } from 'playwright/test';
import { journey, reviewPause } from '../../acceptance/journey.js';
import { openChat, seed } from '../../acceptance/chat.js';
import { clickWorkspaceWindowAddAction } from '../../support/chromium-workspace.js';

journey('terminal', async (fixture, show) => {
  const { page, integration: { client } } = fixture;
  await serveLocalTerminalFonts(page.context());
  const { chatId, turnId } = await seed(fixture, 'Review the project notes.');
  await client.waitForTurnTerminal(chatId, turnId);
  let attached = false;
  page.on('websocket', socket => socket.on('framereceived', frame => {
    if (parseTerminalStreamServerMessage(JSON.parse(String(frame.payload)))?.type === 'terminal-attached') attached = true;
  }));
  await openChat(fixture, chatId);
  await show(async () => {
    await clickWorkspaceWindowAddAction(page, 'New Terminal');
    const input = page.locator('.xterm-helper-textarea').describe('Terminal');
    const screen = page.locator('.xterm-screen');
    await expect(screen).toContainText('demo>');
    await expect.poll(() => attached).toBe(true);
    await input.focus();
    await input.pressSequentially("printf 'Release %s\\n' ready", { delay: 40 });
    await input.press('Enter');
    await expect(screen).toContainText('Release ready');
    await reviewPause(1800);
    await page.waitForFunction(() => localStorage.getItem('workspace_layout_v2')?.includes('"terminalId"'));
    await page.reload();
    await page.getByRole('tab', { name: /Local 1/ }).first().describe('Reopen terminal').click();
    await expect(screen).toContainText('Release ready');
    await expect(screen).toContainText('demo>');
  });
}, run => run({ serverEnvironment: { GARCON_TERMINAL_SHELL: '/bin/sh', PS1: 'demo> ', ENV: '' } }));

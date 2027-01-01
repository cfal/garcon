import { expect, test } from 'bun:test';
import type { Locator, Page } from 'playwright';
import { withChromiumFixture, type ChromiumFixture } from '../../support/chromium-fixture.js';
import { waitForDialogAnimations } from '../../support/preamble-dialog.js';

const topInset = 59;

async function phoneWithStandaloneMediaRules({ page, context }: ChromiumFixture) {
  await page.setViewportSize({ width: 402, height: 874 });
  const cdp = await context.newCDPSession(page);
  await cdp.send('Emulation.setTouchEmulationEnabled', { enabled: true });
  await cdp.send('Emulation.setSafeAreaInsetsOverride', { insets: { top: topInset, bottom: 34 } });
  await page.route('**/*.css', async (route) => {
    const response = await route.fetch();
    const body = (await response.text()).replaceAll(/display-mode:\s*standalone/g, 'display-mode:browser');
    await route.fulfill({ response, body });
  });
}

async function menu(page: Page, name: string) {
  await page.getByRole('button', { name: 'Menu', exact: true }).click();
  await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
  await page.getByRole('menuitem', { name, exact: true }).click();
}

async function checkHeader(dialog: Locator, closeName = 'Close') {
  const close = dialog.getByRole('button', { name: closeName, exact: true });
  await close.waitFor();
  await waitForDialogAnimations(dialog);
  const header = await dialog.locator('[data-slot="dialog-title"]').first().evaluate((title) =>
    (title.closest('[data-slot="dialog-header"]') ?? title.parentElement!).getBoundingClientRect().top,
  );
  const hit = await close.evaluate((button) => {
    const rect = button.getBoundingClientRect();
    const target = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
    return { top: rect.top, clickable: button.contains(target) };
  });
  expect(header).toBeGreaterThanOrEqual(topInset);
  expect(hit.top).toBeGreaterThanOrEqual(topInset);
  expect(hit.clickable).toBeTrue();
}

async function checkAndClose(dialog: Locator, closeName = 'Close') {
  await checkHeader(dialog, closeName);
  await dialog.getByRole('button', { name: closeName, exact: true }).click();
  await dialog.waitFor({ state: 'detached' });
}

for (const name of ['Scheduled prompts', 'Preambles', 'Workflows', 'Snippets']) {
  test(`standalone phone: ${name} stays below the status bar`, async () => {
    await withChromiumFixture('phone-' + name.toLowerCase().replaceAll(' ', '-'), async (fixture) => {
      await phoneWithStandaloneMediaRules(fixture);
      const { page, integration } = fixture;
      await page.goto(integration.garcon.baseUrl);
      await menu(page, name);
      const dialog = page.locator('[data-slot="dialog-content"]').last();
      if (name === 'Scheduled prompts') {
        await dialog.getByRole('button', { name: 'New', exact: true }).click();
        await dialog.locator('#scheduled-prompt-name').waitFor();
      }
      await checkAndClose(dialog);
    });
  });
}

test('standalone phone: saved search editor and manager', async () => {
  await withChromiumFixture('phone-saved-searches', async (fixture) => {
    await phoneWithStandaloneMediaRules(fixture);
    const { page, integration } = fixture;
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'Menu', exact: true }).click();
    await page.getByRole('button', { name: 'Search chats...', exact: true }).click();
    const search = page.locator('[data-search-dialog-content]');
    await search.getByRole('textbox').fill('Release notes');
    await search.getByRole('button', { name: 'Add saved search' }).click();
    await checkAndClose(page.getByRole('dialog', { name: 'Add saved search' }));
    await search.getByRole('button', { name: 'Manage searches' }).click();
    await checkAndClose(page.getByRole('dialog', { name: 'Manage saved searches' }));
  });
});

test('standalone phone: provider and generation editors', async () => {
  await withChromiumFixture('phone-settings-editors', async (fixture) => {
    await phoneWithStandaloneMediaRules(fixture);
    const { page, integration } = fixture;
    await page.goto(integration.garcon.baseUrl);
    await menu(page, 'Settings');
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('tab', { name: 'Providers', exact: true }).click();
    await settings.getByRole('button', { name: 'Add OpenAI-compatible provider' }).click();
    await page.getByRole('menuitem', { name: /Add custom provider/ }).click();
    await checkAndClose(page.getByRole('dialog').filter({ has: page.locator('#api-provider-label') }));
    await settings.getByRole('tab', { name: 'Automation', exact: true }).click();
    await settings.getByRole('button', { name: 'Edit generation prompt' }).first().click();
    await checkAndClose(page.getByRole('dialog').filter({ has: page.locator('#generation-prompt-draft') }), 'Cancel');
  });
});

test('standalone phone: chat dialogs and expanded composer with keyboard', async () => {
  await withChromiumFixture('phone-chat-dialogs', async (fixture) => {
    await phoneWithStandaloneMediaRules(fixture);
    const { page, integration } = fixture;
    const chatId = integration.newChatId();
    const turn = await integration.client.startDirectChat({
      chatId,
      content: 'Diagram\n\n```mermaid\nflowchart LR\nA --> B\n```',
      projectPath: integration.executionDirs.project,
      agent: integration.directAgents.openAi,
    });
    await integration.client.waitForTurnTerminal(chatId, turn.turnId);
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    await page.getByRole('button', { name: 'Expand diagram' }).first().click();
    await checkAndClose(page.getByRole('dialog', { name: 'Mermaid diagram' }), 'Close (Escape)');
    await page.locator('[data-composer-project-path]:visible').click();
    await checkAndClose(page.getByRole('dialog', { name: 'Change project path' }));
    await page.getByRole('button', { name: 'Settings', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Jump to user message' }).click();
    await checkAndClose(page.getByRole('dialog', { name: 'User messages' }));
    await page.getByRole('button', { name: 'Open expanded composer' }).click();
    const editor = page.locator('[data-prompt-editor-dialog]');
    const close = 'Close expanded editor';
    await checkHeader(editor, close);
    await page.evaluate(() => {
      Object.defineProperty(window.visualViewport!, 'height', { configurable: true, value: 420 });
      window.visualViewport!.dispatchEvent(new Event('resize'));
    });
    await page.waitForFunction(() => document.documentElement.style.getPropertyValue('--app-height') === '420px');
    expect(await editor.evaluate((element) => element.getBoundingClientRect().bottom)).toBeCloseTo(420);
    await checkAndClose(editor, close);
  });
});

import { expect, test } from 'bun:test';
import type { Locator, Page } from 'playwright';
import { withChromiumFixture, type ChromiumFixture } from '../../support/chromium-fixture.js';
import { addLibraryPrompt } from '../../support/library-prompt.js';
import { openComposerSnippets } from '../../support/composer-actions.js';
import { waitForDialogAnimations } from '../../support/preamble-dialog.js';

const topInset = 59;
const keyboardTop = 420;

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

async function showKeyboard(page: Page, height = keyboardTop) {
  await page.evaluate((height) => {
    Object.defineProperty(window.visualViewport!, 'height', { configurable: true, value: height });
    window.visualViewport!.dispatchEvent(new Event('resize'));
  }, height);
  await page.waitForFunction(
    (height) => document.documentElement.style.getPropertyValue('--app-height') === `${height}px`,
    height,
  );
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
  expect(header).toBeGreaterThanOrEqual(topInset);
  await checkControl(close);
}

async function checkControl(control: Locator) {
  const hit = await control.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    const target = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
    return { top: rect.top, clickable: element.contains(target) };
  });
  expect(hit.top).toBeGreaterThanOrEqual(topInset);
  expect(hit.clickable).toBeTrue();
}

async function checkAndClose(dialog: Locator, closeName = 'Close') {
  await checkHeader(dialog, closeName);
  await dialog.getByRole('button', { name: closeName, exact: true }).click();
  await dialog.waitFor({ state: 'detached' });
}

for (const name of ['Scheduled prompts', 'Prompts & scripts', 'Workflows']) {
  test(`standalone phone: ${name} stays below the status bar`, async () => {
    await withChromiumFixture('phone-' + name.toLowerCase().replaceAll(/\W+/g, '-'), async (fixture) => {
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

test('standalone phone: full-screen dialogs fill the shell when 100dvh is shorter', async () => {
  await withChromiumFixture('phone-short-dvh', async (fixture) => {
    await phoneWithStandaloneMediaRules(fixture);
    const { page, integration } = fixture;
    await page.goto(integration.garcon.baseUrl);
    await menu(page, 'Prompts & scripts');
    const dialog = page.getByRole('dialog', { name: 'Prompts & scripts', exact: true });
    await waitForDialogAnimations(dialog);
    const bounds = await dialog.evaluate((element) => {
      document.documentElement.style.setProperty('--app-height', '800px');
      const { top, bottom } = element.getBoundingClientRect();
      return { top, bottom };
    });
    expect(bounds).toEqual({ top: topInset, bottom: 874 });
  });
});

test('standalone phone: command palette clears the status bar above a tall keyboard', async () => {
  await withChromiumFixture('phone-command-palette', async (fixture) => {
    await phoneWithStandaloneMediaRules(fixture);
    const { page, integration } = fixture;
    await page.goto(integration.garcon.baseUrl);
    await page.locator('[data-mobile-current-chat-menu]').waitFor();
    await page.keyboard.press('Control+p');
    const palette = page.getByRole('dialog', { name: 'Command palette' });
    await palette.getByRole('combobox').waitFor();
    await showKeyboard(page, 300);
    await waitForDialogAnimations(palette);
    const bounds = await palette.boundingBox();
    expect(bounds!.y).toBeGreaterThanOrEqual(topInset);
    expect(bounds!.y + bounds!.height).toBeLessThanOrEqual(300);
    const close = palette.getByRole('button', { name: 'Close command menu' });
    await checkControl(close);
    await close.click();
    await palette.waitFor({ state: 'detached' });
  });
});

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
    const manager = page.getByRole('dialog', { name: 'Manage saved searches' });
    const listMaxHeight = await manager.locator('.overflow-y-auto').evaluate((list) => getComputedStyle(list).maxHeight);
    expect(listMaxHeight).toBe(`${(874 - topInset) / 2}px`);
    await checkAndClose(manager);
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
    await showKeyboard(page);
    expect(await editor.evaluate((element) => element.getBoundingClientRect().bottom)).toBeCloseTo(keyboardTop);
    await checkAndClose(editor, close);
  });
});

async function checkAboveKeyboard(dialog: Locator) {
  await waitForDialogAnimations(dialog);
  const bounds = await dialog.boundingBox();
  expect(bounds!.y).toBeGreaterThanOrEqual(topInset);
  expect(bounds!.y + bounds!.height).toBeLessThanOrEqual(keyboardTop);
}

for (const context of ['new', 'existing']) {
  test(`standalone phone with keyboard: add to message and select prompts (${context} chat)`, async () => {
    await withChromiumFixture('phone-prompts-' + context, async (fixture) => {
      await phoneWithStandaloneMediaRules(fixture);
      const { page, integration } = fixture;
      await addLibraryPrompt(integration.client, 'review', 'Review {{arguments}}', 'the latest changes');
      if (context === 'new') {
        await page.goto(integration.garcon.baseUrl);
        await page.getByRole('button', { name: 'New Chat', exact: true }).click();
        await page.getByPlaceholder('How can I help you today?').waitFor();
        await openComposerSnippets(page, page.getByRole('dialog'));
      } else {
        const chatId = integration.newChatId();
        const turn = await integration.client.startDirectChat({
          chatId, content: 'First turn',
          projectPath: integration.executionDirs.project, agent: integration.directAgents.openAi,
        });
        await integration.client.waitForTurnTerminal(chatId, turn.turnId);
        await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
        await page.getByPlaceholder('Reply...', { exact: true }).waitFor();
        await openComposerSnippets(page, page.locator('[data-composer-toolbar]'));
      }

      const picker = page.getByRole('dialog', { name: 'Add to message', exact: true });
      const review = picker.getByRole('option', { name: /^Prompt review/ });
      await review.waitFor();
      await showKeyboard(page);
      await checkAboveKeyboard(picker);
      await checkHeader(picker);
      await review.click();
      const args = page.getByRole('dialog', { name: 'review', exact: true });
      await checkAboveKeyboard(args);
      await checkAndClose(args);

      const title = 'Prompts & scripts in this chat';
      if (context === 'new') {
        await page.getByRole('button', { name: 'Change prompts and scripts', exact: true }).click();
      } else {
        await page.locator('[data-mobile-current-chat-menu] button').click();
        await page.getByRole('menuitem', { name: title, exact: true }).click();
      }
      const selection = page.getByRole('dialog', { name: title, exact: true });
      await selection.getByRole('searchbox').focus();
      await checkAboveKeyboard(selection);
      await checkAndClose(selection);
    });
  });
}

test('standalone phone with keyboard: compact model selector', async () => {
  await withChromiumFixture('phone-model-selector', async (fixture) => {
    await phoneWithStandaloneMediaRules(fixture);
    const { page, integration } = fixture;
    await page.goto(integration.garcon.baseUrl);
    await page.getByRole('button', { name: 'New Chat', exact: true }).click();
    await page.locator('[data-slot="model-selector-trigger"]:visible').first().click();
    await showKeyboard(page);
    const compact = page.locator('[data-slot="model-selector-compact"]');
    const dialog = page.getByRole('dialog').filter({ has: compact });
    await compact.waitFor();
    await waitForDialogAnimations(dialog);
    expect(await compact.locator('header').evaluate((element) => element.getBoundingClientRect().top))
      .toBeGreaterThanOrEqual(topInset);
    await checkControl(compact.locator('input'));
    await compact.getByRole('button', { name: 'Cancel' }).click();
    await compact.waitFor({ state: 'detached' });
  });
});

test('standalone phone with keyboard: board columns', async () => {
  await withChromiumFixture('phone-board-columns', async (fixture) => {
    await phoneWithStandaloneMediaRules(fixture);
    const { page, integration } = fixture;
    await integration.client.post('/api/v1/chat-boards', { expectedRevision: 0, name: 'Delivery' });
    await page.goto(integration.garcon.baseUrl);
    await page.locator('[data-mobile-current-chat-menu]').waitFor();
    await page.keyboard.press('Control+p');
    const palette = page.getByRole('dialog', { name: 'Command palette' });
    await palette.getByRole('combobox').fill('Open Chat Board');
    await palette.getByRole('option', { name: /Open Chat Board/ }).click();
    await page.getByRole('button', { name: 'Edit columns' }).first().click();
    const dialog = page.getByRole('dialog', { name: 'Edit columns' });
    await dialog.getByRole('button', { name: 'Add column' }).click();
    await showKeyboard(page);
    await checkAndClose(dialog);
  });
});

test('standalone phone: sidebar display settings with and without the keyboard', async () => {
  await withChromiumFixture('phone-sidebar-display', async (fixture) => {
    await phoneWithStandaloneMediaRules(fixture);
    const { page, integration } = fixture;
    await page.goto(integration.garcon.baseUrl);
    await menu(page, 'Configure sidebar');
    const dialog = page.getByRole('dialog', { name: 'Configure sidebar' });
    await checkHeader(dialog);
    await showKeyboard(page);
    await checkAndClose(dialog);
  });
});

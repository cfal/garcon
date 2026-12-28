import { test } from 'bun:test';
import { expect, type Locator, type Page } from 'playwright/test';
import type {
  StartChatCommandRequest, StartChatCommandResponse,
} from '../../../contract/chat-command-contracts.js';
import { parseExecutors } from '../../../contract/executors.js';
import type { ChatScriptPolicySnapshot } from '../../../contract/script-permissions.js';
import { withChromiumFixture, type ChromiumFixture } from '../../support/chromium-fixture.js';
import { withTimeout } from '../../support/deferred.js';
import { backendsForTrace } from '../../support/execution-backend.js';
import { completeScript, setExecutorScriptRules } from '../../support/garcon-script.js';

const chatPolicyPath = '/api/v1/chats/script-permissions';
const workspacePolicyPath = '/api/v1/script-permissions/workspace';

const composerOf = (dialog: Locator) => dialog.locator('[data-slot="new-chat-composer"]');
const pickerTrigger = (dialog: Locator) => composerOf(dialog).locator('button[data-chat-script-picker]');
const settingsOverflow = (dialog: Locator) => composerOf(dialog).locator('[data-composer-overflow="settings"]');
const overflowEntry = (page: Page) => page.locator('[role="menuitem"][data-composer-control="script-permission"]');
const pickerSurface = (page: Page) =>
  page.locator('[data-slot="chat-script-picker-popover"], [data-slot="chat-script-picker-dialog"]')
    .or(page.getByRole('menu', { name: 'Script permissions', exact: true }));
const scriptChoice = (page: Page, name: 'read-only' | 'custom') =>
  page.locator(`[data-script-permission-choice="${name}"]`);
const settleLayout = (page: Page) => page.evaluate(() => new Promise<void>((resolve) =>
  requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));

async function openNewChat(page: Page, baseUrl: string): Promise<Locator> {
  const response = await page.goto(baseUrl, { waitUntil: 'domcontentloaded' });
  if (!response?.ok()) throw new Error(`SPA navigation failed with ${response?.status()}.`);
  await page.getByRole('button', { name: 'New Chat', exact: true }).first().click();
  await page.getByRole('status', { name: 'Loading chat defaults...' }).waitFor({ state: 'detached' });
  const dialog = page.getByRole('dialog').filter({ has: page.locator('[data-slot="new-chat-composer"]') });
  await expect(composerOf(dialog)).toBeVisible();
  return dialog;
}

async function settledVisibility(locator: Locator): Promise<boolean> {
  return locator.evaluate((node) => new Promise<boolean>((resolve) => {
    let visible = node.checkVisibility();
    let stable = 0;
    const tick = () => {
      const next = node.checkVisibility();
      stable = next === visible ? stable + 1 : 0;
      visible = next;
      if (stable >= 3) resolve(visible);
      else requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }));
}

async function pickerPlacement(dialog: Locator): Promise<'inline' | 'overflow'> {
  if (await settledVisibility(pickerTrigger(dialog))) return 'inline';
  await expect(settingsOverflow(dialog)).toBeVisible();
  return 'overflow';
}

async function openPicker(page: Page, dialog: Locator): Promise<Locator> {
  if (await pickerPlacement(dialog) === 'inline') await pickerTrigger(dialog).click();
  else {
    await settingsOverflow(dialog).click();
    await expect(overflowEntry(page)).toBeEnabled();
    await overflowEntry(page).click();
  }
  const surface = pickerSurface(page);
  await expect(surface).toBeVisible();
  return surface;
}

async function expectPickerSelection(page: Page, dialog: Locator, selection: string) {
  if (await pickerPlacement(dialog) === 'inline') {
    await expect(pickerTrigger(dialog)).toHaveAttribute('aria-label', `Script permissions: ${selection}`);
    return;
  }
  await settingsOverflow(dialog).click();
  await expect(overflowEntry(page)).toHaveAccessibleName(`Script permissions: ${selection}`);
  await page.keyboard.press('Escape');
}

async function startFromNewChat(page: Page, dialog: Locator, content: string, projectPath: string) {
  const path = dialog.getByRole('textbox', { name: 'Project Path', exact: true });
  if ((await path.inputValue()) !== projectPath) await path.fill(projectPath);
  await dialog.getByPlaceholder('How can I help you today?').fill(content);
  const isStart = (method: string, url: string) =>
    method === 'POST' && new URL(url).pathname === '/api/v1/chats/start';
  const request = page.waitForRequest((candidate) => isStart(candidate.method(), candidate.url()));
  const response = page.waitForResponse((candidate) => isStart(candidate.request().method(), candidate.url()));
  await page.getByRole('button', { name: 'Start session', exact: true }).click();
  const body = (await request).postDataJSON() as StartChatCommandRequest;
  const accepted = (await (await response).json()) as StartChatCommandResponse;
  if (!accepted.chatId || !accepted.turnId) throw new Error('New Chat did not start a turn.');
  return { body, chatId: accepted.chatId, turnId: accepted.turnId };
}

async function chooseNewChatExecutor(page: Page, dialog: Locator, label: string) {
  const executorPicker = dialog.locator('[data-executor-picker]');
  await settledVisibility(executorPicker);
  await executorPicker.click();
  await page.getByRole('menuitemradio', { name: label, exact: true }).click();
}

async function seedRecentDirectChat(integration: ChromiumFixture['integration']) {
  const chatId = integration.newChatId();
  const turn = await integration.client.startDirectChat({
    chatId, content: 'Synthetic recent direct model',
    projectPath: integration.executionDirs.project, agent: integration.directAgents.openAi,
  });
  await integration.client.waitForTurnTerminal(chatId, turn.turnId);
}

test('New Chat saves its Script choice with the first request and the first turn observes it', async () => {
  await withChromiumFixture('new-chat-script-permissions', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { client, fakeProviders: { openAi } } = integration;
    await seedRecentDirectChat(integration);
    await page.setViewportSize({ width: 1280, height: 900 });

    phase('starting without touching the picker');
    let dialog = await openNewChat(page, integration.garcon.baseUrl);
    await expect(dialog.locator('[data-slot="model-selector-trigger"]'))
      .toHaveAttribute('title', /Direct \(Chat Completions\).*Integration Echo/);
    await expectPickerSelection(page, dialog, 'Use executor settings');
    const cursor = client.markEvents();
    const plain = await startFromNewChat(page, dialog, 'Synthetic inherited New Chat', integration.dirs.project);
    expect(plain.body).not.toHaveProperty('chatScriptPermissions');
    await client.waitForTurnTerminal(plain.chatId, plain.turnId, { afterIndex: cursor });

    phase('choosing Read-only and resizing the open picker to a phone');
    dialog = await openNewChat(page, integration.garcon.baseUrl);
    await openPicker(page, dialog);
    await expect(page.locator('[data-slot="chat-script-picker-popover"]')).toBeVisible();
    await page.setViewportSize({ width: 390, height: 844 });
    await settleLayout(page);
    const compact = page.locator('[data-slot="chat-script-picker-dialog"]');
    await expect(compact).toBeVisible();
    await expect(page.locator('[data-slot="chat-script-picker-popover"]')).toHaveCount(0);
    await expect(compact.locator('[data-script-permission-choice]')).toHaveCount(6);
    await scriptChoice(page, 'read-only').focus();
    await page.keyboard.press('Enter');
    await expect(compact).toHaveCount(0);
    expect(await composerOf(dialog).evaluate((node) => node.contains(document.activeElement))).toBe(true);
    await page.setViewportSize({ width: 1280, height: 900 });
    await expectPickerSelection(page, dialog, 'Read-only');

    phase('starting with the Read-only choice');
    const prompt = 'Synthetic first-turn Script choice';
    const held = openAi.holdNext({ lastUserText: prompt });
    const limited = await startFromNewChat(page, dialog, prompt, integration.dirs.project);
    const readOnly = 'read-only';
    expect(limited.body.chatScriptPermissions).toEqual(readOnly);
    await withTimeout(held.received, 15_000, () => 'The first turn never reached the synthetic model.');
    const result = await completeScript(integration, limited.chatId, limited.turnId, held,
      'return create_schedule(after="60m", body="Synthetic limited prompt")');
    expect(result).toMatchObject({ status: 'error', effects: [], error: { code: 'PERMISSION_DENIED' } });
    const saved = await client.get<ChatScriptPolicySnapshot>(`${chatPolicyPath}?${new URLSearchParams({ chatId: limited.chatId })}`);
    expect(saved.chatScriptPermissions).toEqual(readOnly);
    expect((await client.getScheduledPrompts()).prompts).toEqual([]);
    await expect(page).toHaveURL(new RegExp(`/chat/${limited.chatId}$`));
    const chatComposerTrigger = page.getByRole('button', { name: 'Script permissions: Read-only', exact: true });
    await expect(chatComposerTrigger).toBeEnabled();
    await expect(chatComposerTrigger).toHaveAttribute('aria-label', 'Script permissions: Read-only');
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 120_000);

for (const executionBackend of backendsForTrace(['remote-controller-dials', 'remote-executor-dials'])) {
  test(`New Chat keeps the current executor limits after a rapid executor switch (${executionBackend})`, async () => {
    await withChromiumFixture(`new-chat-script-executor-switch-${executionBackend}`, async ({ page, integration, assertNoBrowserErrors }, phase) => {
      const { client } = integration;
      await setExecutorScriptRules(integration, { run_child_chats: 'deny' });
      const { executors } = await client.get<{ executors: unknown }>('/api/v1/executors');
      const snapshot = parseExecutors(executors);
      if (!snapshot) throw new Error('Invalid executor snapshot');
      const labelOf = (id: string) => {
        const label = snapshot.find((executor) => executor.id === id)?.label;
        if (!label) throw new Error(`Missing executor label for ${id}`);
        return label;
      };
      await page.setViewportSize({ width: 1280, height: 900 });
      const held = Promise.withResolvers<void>();
      const release = Promise.withResolvers<void>();
      await page.route((url) => url.pathname === workspacePolicyPath, async (route) => {
        held.resolve();
        await release.promise;
        await route.continue().catch(() => undefined);
      });
      let dialog!: Locator;
      try {
        dialog = await openNewChat(page, integration.garcon.baseUrl);
        await chooseNewChatExecutor(page, dialog, labelOf('local'));
        await withTimeout(held.promise, 20_000, () => 'The controller limits request never started.');

        phase('switching executors while the earlier limits reply is held');
        const workerLimits = page.waitForResponse((response) =>
          response.url().includes(`/api/v1/script-permissions/executors/${client.executorId}`));
        await chooseNewChatExecutor(page, dialog, labelOf(client.executorId));
        expect((await workerLimits).ok()).toBe(true);
      } finally {
        release.resolve();
      }

      phase('reading the worker limits in the Custom editor');
      await openPicker(page, dialog);
      await scriptChoice(page, 'custom').click();
      const editor = page.getByRole('dialog', { name: 'Custom Script permissions', exact: true });
      await expect(editor).toBeVisible();
      await expect(editor.locator('[data-script-limit="run_child_chats"]')).toHaveText('Limit: Deny');
      await expect(editor.locator('[data-script-limit="read_chats"]')).toHaveText('Limit: Allow');
      await expect(editor.getByRole('combobox', { name: 'Read and search chats', exact: true })).toHaveValue('allow');
      await page.keyboard.press('Escape');
      await expect(editor).toHaveCount(0);
      await page.unrouteAll({ behavior: 'wait' });
      assertNoBrowserErrors();
    }, undefined, { executionBackend });
  }, 120_000);
}

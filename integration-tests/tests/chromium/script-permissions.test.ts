import { test } from 'bun:test';
import { expect } from 'playwright/test';
import { withChromiumFixture } from '../../support/chromium-fixture.js';
import type { ChatScriptPolicySnapshot, WorkspaceScriptPolicySnapshot } from '../../../contract/script-permissions.js';

test('script permissions preview without saving and persist only on their owning chat', async () => {
  await withChromiumFixture('script-permissions', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const policyPath = '/api/v1/script-permissions/workspace';
    const { masterEnabled, scriptPolicyConfigured, ...policy } = await integration.client.get<WorkspaceScriptPolicySnapshot>(policyPath);
    expect(masterEnabled).toBe(true);
    expect(scriptPolicyConfigured).toBe(false);
    expect(policy.scriptsEnabled).toBe(false);
    const ids = [integration.newChatId(), integration.newChatId()];
    for (const chatId of ids) {
      const turn = await integration.client.startDirectChat({
        chatId,
        content: 'Synthetic permission settings conversation',
        projectPath: integration.executionDirs.project,
        agent: integration.directAgents.openAi,
      });
      await integration.client.waitForTurnTerminal(chatId, turn.turnId);
    }

    await page.setViewportSize({ width: 1680, height: 900 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${ids[0]}`);
    const toolbar = page.locator('[data-composer-toolbar]:visible');
    const script = toolbar.locator('button[data-composer-control="script-permission"]');
    const more = toolbar.locator('[data-composer-overflow="settings"]');
    const dialog = page.getByRole('dialog', { name: 'Script permissions', exact: true });
    const mode = dialog.getByRole('combobox', { name: 'Mode', exact: true });
    const save = dialog.getByRole('button', { name: 'Save', exact: true });

    await expect(toolbar.getByRole('button', { name: 'Send message', exact: true })).toBeVisible();
    await expect(script).toHaveCount(0);
    await integration.client.put(policyPath, { ...policy, scriptsEnabled: true });

    phase('previewing presets with keyboard dismissal');
    await expect(script).toHaveAccessibleName('Script permissions: Global');
    await script.press('Enter');
    await expect(mode).toHaveValue('global');
    await expect(dialog.getByRole('combobox')).toHaveCount(1);
    await mode.selectOption('custom');
    await expect.poll(() => dialog.getByRole('combobox').count()).toBeGreaterThan(1);
    await mode.selectOption('off');
    await expect(dialog.getByRole('combobox')).toHaveCount(1);
    await dialog.getByRole('button', { name: 'Cancel', exact: true }).press('Escape');
    await expect(dialog).toHaveCount(0);
    await expect(script).toBeFocused();
    await expect(script).toHaveAccessibleName('Script permissions: Global');

    phase('saving only the owning chat');
    await script.click();
    await mode.selectOption('off');
    await page.route('**/api/v1/chats/script-permissions', async (route) => {
      if (route.request().method() !== 'PUT') return route.fallback();
      await route.fulfill({
        status: 503,
        json: { success: false, error: 'Synthetic save failure', errorCode: 'SAVE_FAILED', retryable: true },
      });
    }, { times: 1 });
    await save.click();
    await expect(dialog.getByRole('alert')).toContainText('Synthetic save failure');
    await expect(mode).toHaveValue('off');
    await expect(script).toHaveAccessibleName('Script permissions: Global');
    await save.click();
    await expect(dialog).toHaveCount(0);
    await expect(script).toHaveAccessibleName('Script permissions: Off');
    const editor = page.getByPlaceholder('Reply...', { exact: true });
    const originalEditor = await editor.elementHandle();
    await editor.fill('Synthetic unsent draft');
    const toolbarTop = (await toolbar.boundingBox())!.y;
    await page.locator(`[data-sidebar-virtual-row="${ids[1]}"] button`).first().click();
    await page.waitForURL(`**/chat/${ids[1]}`);
    await expect(script).toHaveAccessibleName('Script permissions: Global');
    await script.click();
    await mode.selectOption('custom');
    await page.goBack();
    await expect(dialog).toHaveCount(0);
    await expect(script).toHaveAccessibleName('Script permissions: Off');
    for (const id of [ids[1], ids[0], ids[1], ids[0]]) {
      await page.locator(`[data-sidebar-virtual-row="${id}"] button`).first().click();
      await page.waitForURL(`**/chat/${id}`);
      await expect(editor).toHaveValue(id === ids[0] ? 'Synthetic unsent draft' : '');
      expect(await editor.evaluate((element, original) => element === original, originalEditor)).toBe(true);
      expect((await toolbar.boundingBox())!.y).toBeCloseTo(toolbarTop, 0);
    }

    phase('reloading at narrow width');
    await page.setViewportSize({ width: 390, height: 740 });
    await page.reload();
    await expect.poll(async () => (await script.isVisible()) || (await more.isVisible())).toBe(true);
    if (await script.isVisible()) {
      await script.click();
    } else {
      await more.click();
      await page.getByRole('menuitem', { name: 'Script permissions: Off', exact: true }).click();
    }
    await expect(mode).toHaveValue('off');
    await expect.poll(() => dialog.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
    await expect.poll(() => toolbar.evaluate((node) => node.scrollWidth <= node.clientWidth)).toBe(true);
    assertNoBrowserErrors();
  });
}, 120_000);

test('migrating the default rules keeps legacy approvals reachable with Lua off', async () => {
  await withChromiumFixture('legacy-approval', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { client, directAgents, executionDirs, fakeProviders } = integration;
    const chatId = integration.newChatId();
    const started = await client.startDirectChat({
      chatId, content: 'Synthetic command migration', projectPath: executionDirs.project, agent: directAgents.openAi,
    });
    await client.waitForTurnTerminal(chatId, started.turnId);
    await page.setViewportSize({ width: 1680, height: 900 });
    await page.goto(`${integration.garcon.baseUrl}/chat/${chatId}`);
    await page.getByRole('button', { name: 'More actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
    const settings = page.getByRole('dialog', { name: 'Settings', exact: true });
    await settings.getByRole('button', { name: 'General', exact: true }).click();
    phase('applying unchanged rules without enabling Lua');
    await expect(settings.locator('#schedule-enabled')).toBeVisible();
    const summary = settings.getByText('Script defaults', { exact: true });
    await summary.click();
    await expect(settings.getByRole('switch', { name: 'Enable scripts' })).not.toBeChecked();
    const apply = settings.getByRole('button', { name: 'Apply command rules' });
    await apply.click();
    await expect(apply).toHaveCount(0);
    await summary.click();
    await expect(settings.locator('#schedule-enabled')).toHaveCount(0);
    const policy = await client.get<WorkspaceScriptPolicySnapshot>('/api/v1/script-permissions/workspace');
    expect(policy.scriptPolicyConfigured).toBe(true);
    expect(policy.scriptsEnabled).toBe(false);
    await page.keyboard.press('Escape');
    await expect(settings).toHaveCount(0);
    await expect(page.locator('[data-composer-control="script-permission"]:visible')).toBeVisible();

    phase('denying a legacy schedule from the chat feed');
    const prompt = 'Synthetic legacy request';
    const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const turn = await client.runDirectChat({ chatId, content: prompt, agent: directAgents.openAi });
    if (!turn.turnId) throw new Error('Expected the legacy request turn');
    await held.received;
    expect(held.releaseText('<garcon-schedule in="60m">Synthetic future prompt.</garcon-schedule>')).toBe(true);
    await client.waitForTurnTerminal(chatId, turn.turnId);
    const deny = page.locator('[data-chat-feed-content]').getByRole('button', { name: 'Deny', exact: true });
    await deny.click();
    await expect(deny).toHaveCount(0);
    await expect.poll(async () => (await client.get<ChatScriptPolicySnapshot>(
      `/api/v1/chats/script-permissions?chatId=${chatId}`,
    )).approval).toBeNull();
    expect((await client.getScheduledPrompts()).prompts).toHaveLength(0);
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 120_000);

test('a live script approval remains in its chat feed and denial renders a typed outcome', async () => {
  await withChromiumFixture('script-approval-feed', async ({ page, integration, assertNoBrowserErrors }, phase) => {
    const { client, directAgents, executionDirs, fakeProviders } = integration;
    const policyPath = '/api/v1/script-permissions/workspace';
    const { masterEnabled, scriptPolicyConfigured, ...policy } = await client.get<WorkspaceScriptPolicySnapshot>(policyPath);
    expect(masterEnabled).toBe(true);
    expect(scriptPolicyConfigured).toBe(false);
    await client.put(policyPath, {
      ...policy,
      scriptsEnabled: true,
      scriptDefaults: { ...policy.scriptDefaults, read_chat: 'ask' },
      localScriptLimits: { allowWorkspaceReads: true },
    });

    const prompt = 'Synthetic approval probe';
    const source = integration.newChatId();
    const target = integration.newChatId();
    for (const chatId of [source, target]) {
      const turn = await client.startDirectChat({
        chatId, content: 'Synthetic approval context', projectPath: executionDirs.project, agent: directAgents.openAi,
      });
      await client.waitForTurnTerminal(chatId, turn.turnId);
    }
    await page.goto(`${integration.garcon.baseUrl}/chat/${source}`);
    const request = page.locator('[data-chat-feed-content]').getByText('Script approval required', { exact: true });
    const decisions = page.locator('[data-chat-feed-content]').getByRole('button', { name: 'Deny', exact: true });
    const chatPolicyUrl = `/api/v1/chats/script-permissions?chatId=${source}`;
    await expect(page.locator('[data-conversation-panel-chat-id]').first()).toBeVisible();
    const held = fakeProviders.openAi.holdNext({ lastUserText: prompt });
    const turn = await client.runDirectChat({ chatId: source, content: prompt, agent: directAgents.openAi });
    if (!turn.turnId) throw new Error('Expected originating turn');
    await held.received;
    expect(held.releaseText(`<garcon-script>return read_chat("${target}")</garcon-script>`)).toBe(true);

    phase('observing the real invalidation and returning to the pending operation');
    await expect(request).toBeVisible();
    const pending = (await client.get<ChatScriptPolicySnapshot>(chatPolicyUrl)).approval;
    expect(pending).not.toBeNull();
    await page.locator(`[data-sidebar-virtual-row="${target}"] button`).first().click();
    await expect(request).toHaveCount(0);
    await page.locator(`[data-sidebar-virtual-row="${source}"] button`).first().click();
    await expect(request).toBeVisible();

    phase('denying only the current request');
    await decisions.click();
    await expect(request).toHaveCount(0);
    const outcome = page.locator('[data-script-outcome="error"]');
    await expect(outcome).toContainText('USER_DENIED');
    await expect.poll(async () => (await client.get<ChatScriptPolicySnapshot>(chatPolicyUrl)).approval).toBeNull();
    await client.waitForTurnTerminal(source, turn.turnId);
    assertNoBrowserErrors();
  }, undefined, { executionBackend: 'local' });
}, 120_000);
